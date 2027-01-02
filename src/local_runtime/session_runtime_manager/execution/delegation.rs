mod identities;

use super::{
    EndpointAuthority, ExecutionRoute, LocalExecutionEndpoint, SessionExecutionScope, SessionId,
};
use crate::runtime::subagent::ipc::descriptor;
use crate::runtime::subagent::{ResolvedSubagentSpec, ResolvedSubagentTool};
use base64::Engine as _;
use rustx_declarations::capabilities::selection::{
    RouteStatus, SourceDemand, SourceExposure, SourcePolicyDocument,
};
use rustx_execution_protocol::mcp::{
    Launch as McpLaunch, Reply as McpReply, Request as McpRequest,
};
use rustx_execution_protocol::process::{OperationId, ProcessOperationKey};
use rustx_execution_protocol::save::{ConversationId as SaveConversation, SaveRequest};
use rustx_execution_protocol::transport::{PAGE_REQUEST_TIMEOUT, encode_record};
use rustx_execution_protocol::{
    Admission, Capability, ClientReply, ClientRequest, ConnectionId, ControlReply, ControlRequest,
    DecimalU64, MAX_DATA_RECORDS_PER_CONNECTION,
};
use rustx_execution_server::LocalConnection;
use rustx_execution_server::delegation::{ControlReceipt, DataReply, DataRequest, Refusal};
use rustx_execution_transport::{ChannelShutdown, RecordChannel};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChildExecutionGrant {
    mcp_workspace: Option<(String, rustx_execution_protocol::machine::DirectoryIdentity)>,
    admission: Admission,
    connection: ConnectionId,
    user_root: std::path::PathBuf,
    capabilities: BTreeSet<Capability>,
}

impl ChildExecutionGrant {
    pub(crate) async fn open(
        self,
        session: &SessionId,
        workspace: &Path,
        startup: &tokio::net::UnixStream,
    ) -> io::Result<SessionExecutionScope> {
        if self.admission.session.as_str() != session.as_str()
            || self.admission.workspace != workspace
            || self.admission.version != rustx_execution_protocol::PROTOCOL_VERSION
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let [data, control] = descriptor::receive(startup).await?;
        let shutdown = RecordChannel::unix(data.try_clone()?).shutdown_handle()?;
        let stdio_mcp = self.capabilities.contains(&Capability::StdioMcp);
        let managed_output = self.capabilities.contains(&Capability::ManagedOutput);
        let connection = LocalConnection::delegated(
            self.admission.clone(),
            self.connection,
            self.capabilities,
            self.user_root.clone(),
            data,
            control,
        )?;
        let control = connection.control().expect("delegated control lane");
        let work = connection
            .delegated_work()
            .expect("delegated dispatch witness");
        let endpoint = LocalExecutionEndpoint {
            authority: EndpointAuthority::Delegated {
                mcp_workspace: self.mcp_workspace,
                control,
                shutdown,
                work,
            },
            lifetime: rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            connection: Mutex::new(Some(connection)),
            data_slots: Arc::new(Semaphore::new(MAX_DATA_RECORDS_PER_CONNECTION)),
            connection_released: Arc::default(),
            accept_stop: tokio_util::sync::CancellationToken::new(),
            settlement: Mutex::default(),
            settlement_changed: std::sync::Condvar::new(),
            #[cfg(test)]
            settlement_joined: tokio::sync::Notify::new(),
            #[cfg(test)]
            test_hooks: Mutex::default(),
            #[cfg(feature = "test-support")]
            save_abort_gate: Mutex::default(),
            agent_writer: Arc::new(Semaphore::new(1)),
            admission: std::sync::OnceLock::from(self.admission),
            user_root: std::sync::OnceLock::from(self.user_root),
            managed_output: std::sync::OnceLock::from(managed_output),
            stdio_mcp: std::sync::OnceLock::from(stdio_mcp),
            user_skill_flights: super::skill_sync::SyncFlights::default(),
            plugins: Mutex::default(),
            pair_revision: Mutex::new(uuid::Uuid::new_v4()),
            bash_outputs: Mutex::default(),
            #[cfg(test)]
            plugin_io: super::package_sync::PluginIo::default(),
            recovery_fence: None,
            workspace: workspace.to_path_buf(),
        };
        Ok(SessionExecutionScope {
            session: session.clone(),
            route: ExecutionRoute::Fixed(Arc::new(endpoint)),
        })
    }
}

pub(crate) struct ChildExecutionRelay {
    grant: ChildExecutionGrant,
    child_data: UnixStream,
    child_control: UnixStream,
    parent_data: UnixStream,
    parent_control: UnixStream,
    owner: Arc<LocalExecutionEndpoint>,
    authority: Arc<Authority>,
}

pub(crate) struct ChildExecutionSettlement {
    stop: rustx_process_supervisor::signal::ProcessSignal,
    data: Arc<ChannelShutdown>,
    control: Arc<ChannelShutdown>,
    receipt: tokio::sync::oneshot::Receiver<io::Result<()>>,
}

impl std::fmt::Debug for ChildExecutionSettlement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChildExecutionSettlement")
            .finish_non_exhaustive()
    }
}

impl ChildExecutionSettlement {
    pub(crate) async fn after_child_reaped(self) -> io::Result<()> {
        self.stop.cancel();
        self.data.shutdown();
        self.control.shutdown();
        self.receipt.await.map_err(io::Error::other)?
    }
}

struct Authority {
    conversation: String,
    tools: BTreeSet<String>,
    identities: Mutex<identities::Identities>,
    tickets: Mutex<BTreeMap<DecimalU64, Option<u64>>>,
    mcp_sources: Vec<ChildMcpSource>,
    _plugin_packages: Vec<Arc<super::package_sync::RetainedPlugin>>,
    stop: rustx_process_supervisor::signal::ProcessSignal,
}

struct ChildMcpSource {
    id: String,
    launch: McpLaunch,
    tools: BTreeSet<String>,
    pending: Option<SourcePolicyDocument>,
    resources: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ChildMcpOperation {
    key: ProcessOperationKey,
    physical: ProcessOperationKey,
    source: usize,
    retained: bool,
}

impl ChildExecutionRelay {
    #[cfg(test)]
    pub(crate) async fn reader_for_test(
        scope: &SessionExecutionScope,
        workspace: &Path,
        conversation: &crate::runtime::identity::ConversationId,
    ) -> (SessionExecutionScope, ChildExecutionSettlement) {
        let mut relay = Self::create(scope, workspace, conversation, &[], None).unwrap();
        Arc::get_mut(&mut relay.authority).unwrap().tools.extend([
            "read".to_owned(),
            "grep".to_owned(),
            "present".to_owned(),
        ]);
        let (parent, child) = tokio::net::UnixStream::pair().unwrap();
        relay.transfer(&parent).await.unwrap();
        let child = relay
            .grant()
            .open(&scope.session, workspace, &child)
            .await
            .unwrap();
        (child, relay.start().unwrap())
    }

    pub(crate) fn create(
        scope: &SessionExecutionScope,
        workspace: &Path,
        conversation: &crate::runtime::identity::ConversationId,
        tools: &[ResolvedSubagentTool],
        resolved: Option<&ResolvedSubagentSpec>,
    ) -> io::Result<Self> {
        let owner = scope.endpoint()?;
        if workspace != owner.workspace() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let (parent_data, child_data) = UnixStream::pair()?;
        let (parent_control, child_control) = UnixStream::pair()?;
        let grant = owner.with_connection(true, |connection| {
            Ok(ChildExecutionGrant {
                mcp_workspace: owner.mcp_workspace_identity(),
                admission: connection
                    .admission()
                    .ok_or(io::ErrorKind::NotConnected)?
                    .clone(),
                connection: connection.connection_id().clone(),
                capabilities: connection.capabilities().clone(),
                user_root: connection.user_root().to_owned(),
            })
        })?;
        let authority = Arc::new(Authority {
            conversation: conversation.as_str().to_owned(),
            tools: tools
                .iter()
                .filter_map(|tool| match tool {
                    ResolvedSubagentTool::Builtin { .. } => Some(tool.definition().name.clone()),
                    ResolvedSubagentTool::Source { .. } => None,
                })
                .collect(),
            identities: Mutex::new(identities::Identities::new()?),
            tickets: Mutex::default(),
            mcp_sources: resolved
                .map_or_else(Vec::new, |resolved| Self::mcp_sources(resolved, workspace)),
            _plugin_packages: resolved
                .into_iter()
                .flat_map(|resolved| resolved.materialization.sources.values())
                .filter_map(|binding| binding.plugin.as_ref()?.retained.clone())
                .collect(),
            stop: rustx_process_supervisor::signal::ProcessSignal::new(),
        });
        Ok(Self {
            grant,
            child_data,
            child_control,
            parent_data,
            parent_control,
            owner,
            authority,
        })
    }

    fn mcp_sources(resolved: &ResolvedSubagentSpec, workspace: &Path) -> Vec<ChildMcpSource> {
        resolved
            .materialization
            .sources
            .iter()
            .filter_map(|(id, binding)| {
                let server = crate::tools::mcp::source_server_id(id);
                let launch = crate::tools::mcp::stdio_launch_spec(binding, &server, workspace)
                    .ok()
                    .flatten()?;
                let tools = resolved
                    .tools
                    .iter()
                    .filter_map(|tool| match tool {
                        ResolvedSubagentTool::Source {
                            source_id, name, ..
                        } if source_id == id => Some(name.clone()),
                        _ => None,
                    })
                    .collect();
                let pending = resolved
                    .selection
                    .routes
                    .sources
                    .get(id)
                    .filter(|route| {
                        route.demand == SourceDemand::Lazy && route.script == RouteStatus::Pending
                    })
                    .and_then(|_| resolved.selection.tools.sources.get(id))
                    .cloned();
                Some(ChildMcpSource {
                    id: id.to_string(),
                    launch,
                    tools,
                    pending,
                    resources: resolved.resource_sources.contains(id),
                })
            })
            .collect()
    }

    pub(crate) fn grant(&self) -> ChildExecutionGrant {
        self.grant.clone()
    }

    pub(crate) async fn transfer(&self, startup: &tokio::net::UnixStream) -> io::Result<()> {
        descriptor::send(startup, [&self.child_data, &self.child_control]).await
    }

    pub(crate) fn start(self) -> io::Result<ChildExecutionSettlement> {
        let Self {
            parent_data,
            parent_control,
            owner,
            authority,
            ..
        } = self;
        let parent_data = RecordChannel::unix(parent_data);
        let parent_control = RecordChannel::unix(parent_control);
        let data_stop = Arc::new(parent_data.shutdown_handle()?);
        let control_stop = Arc::new(parent_control.shutdown_handle()?);
        let control_to_data = Arc::clone(&data_stop);
        let data_to_control = Arc::clone(&control_stop);
        let stop = authority.stop.clone();
        let control_owner = Arc::clone(&owner);
        let control_authority = Arc::clone(&authority);
        let control_worker = std::thread::Builder::new()
            .name("child-execution-control-relay".into())
            .spawn(move || {
                run_control(
                    parent_control,
                    &control_owner,
                    &control_authority,
                    &control_to_data,
                );
            })?;
        let (finished, settlement) = tokio::sync::oneshot::channel();
        let runtime = tokio::runtime::Handle::current();
        std::thread::Builder::new()
            .name("child-execution-data-relay".into())
            .spawn(move || {
                let _runtime = runtime.enter();
                let unconfirmed = run_data(parent_data, &owner, &authority);
                authority.stop.cancel();
                data_to_control.shutdown();
                let result = authority.release(&owner, unconfirmed);
                let control_result = control_worker
                    .join()
                    .map_err(|_| io::Error::other("child control relay stopped without proof"));
                let _ = finished.send(result.and(control_result));
            })?;
        Ok(ChildExecutionSettlement {
            stop,
            data: data_stop,
            control: control_stop,
            receipt: settlement,
        })
    }
}

impl Authority {
    fn permits(&self, endpoint: &LocalExecutionEndpoint, request: &ClientRequest) -> bool {
        let tool = |name| self.tools.contains(name);
        match request {
            ClientRequest::ReadLines { .. }
            | ClientRequest::ReadDocument { .. }
            | ClientRequest::ReadRange { .. } => tool("read"),
            ClientRequest::ReadDeliveryRange { source, .. } => {
                tool("present")
                    && match source {
                        rustx_execution_protocol::DeliverySource::File(_) => true,
                        rustx_execution_protocol::DeliverySource::Bash { conversation, .. } => {
                            *conversation == self.conversation
                        }
                    }
            }
            ClientRequest::GetMetadata { relative_path }
                if relative_path.as_os_str().is_empty() && tool("present") =>
            {
                true
            }
            ClientRequest::Search { spec, .. } => {
                rustx_execution_protocol::save::ConversationId::parse(&self.conversation).as_ref()
                    == Some(spec.conversation())
                    && match spec {
                        rustx_execution_protocol::SearchSpec::Find { .. } => tool("find"),
                        rustx_execution_protocol::SearchSpec::Ls { .. } => tool("ls"),
                        rustx_execution_protocol::SearchSpec::Grep { .. } => tool("grep"),
                    }
            }
            ClientRequest::GetMetadata { .. } | ClientRequest::ReadDirectory { .. } => {
                tool("read")
                    || tool("find")
                    || tool("ls")
                    || tool("grep")
                    || tool("write")
                    || tool("edit")
            }
            ClientRequest::PrepareWrite { .. } | ClientRequest::BeginWrite { .. } => tool("write"),
            ClientRequest::PrepareEdit { .. } | ClientRequest::BeginEdit { .. } => tool("edit"),
            ClientRequest::FinishEdit { ticket, .. } => tool("edit") && self.owns_ticket(*ticket),
            ClientRequest::WriteChunk { ticket, .. }
            | ClientRequest::CommitWrite { ticket }
            | ClientRequest::AbortWrite { ticket } => self.owns_ticket(*ticket),
            ClientRequest::Mcp(request) => self.permits_mcp(endpoint, request),
            ClientRequest::Save(request) => {
                let owner = match request {
                    SaveRequest::Begin { owner, .. } => owner,
                    SaveRequest::Chunk { key, .. }
                    | SaveRequest::Seal { key, .. }
                    | SaveRequest::Publish { key, .. }
                    | SaveRequest::Probe { key }
                    | SaveRequest::Abort { key } => &key.owner,
                };
                endpoint.managed_output.get() == Some(&true)
                    && SaveConversation::parse(&self.conversation).as_ref()
                        == Some(&owner.conversation)
                    && endpoint.admission().is_some_and(|grant| {
                        owner.incarnation == grant.server_incarnation
                            && owner.session == grant.session
                            && owner.instance == grant.instance
                            && owner.generation == grant.generation
                    })
            }
            ClientRequest::ReadSavedOutput { conversation, .. }
            | ClientRequest::ReadSavedOutputRange { conversation, .. } => {
                tool("read")
                    && SaveConversation::parse(&self.conversation).as_ref() == Some(conversation)
            }
            ClientRequest::SearchSavedOutput {
                conversation,
                spec: rustx_execution_protocol::SearchSpec::Grep { .. },
                ..
            } => {
                tool("grep")
                    && SaveConversation::parse(&self.conversation).as_ref() == Some(conversation)
            }
            ClientRequest::ReadBashOutput { conversation, .. } => {
                tool("read") && *conversation == self.conversation
            }
            ClientRequest::SearchBashOutput {
                conversation, spec, ..
            } => {
                tool("grep")
                    && *conversation == self.conversation
                    && rustx_execution_protocol::save::ConversationId::parse(conversation).as_ref()
                        == Some(spec.conversation())
            }
            // This includes Process. Only the Session Job owner controls Bash processes.
            _ => false,
        }
    }

    fn permits_mcp(&self, endpoint: &LocalExecutionEndpoint, request: &McpRequest) -> bool {
        let key = request.key();
        let Ok(existing) = self
            .identities
            .lock()
            .expect("child identities")
            .mcp(key.operation)
        else {
            return false;
        };
        if let McpRequest::Open {
            source_id, launch, ..
        } = request
        {
            return endpoint
                .process_key(key.operation)
                .is_ok_and(|current| current == *key)
                && self.mcp_source(source_id, launch).is_some_and(|source| {
                    existing.is_none_or(|op| op.key == *key && op.source == source)
                });
        }
        let Some(operation) = existing.filter(|operation| operation.key == *key) else {
            return false;
        };
        if let McpRequest::Send { data_base64, .. } = request {
            return self.permits_mcp_message(operation.source, data_base64);
        }
        true
    }

    fn mcp_source(&self, id: &str, launch: &McpLaunch) -> Option<usize> {
        self.mcp_sources
            .iter()
            .position(|source| source.id == id && source.launch == *launch)
    }

    fn mcp_physical_request(&self, request: &McpRequest) -> io::Result<(McpRequest, bool)> {
        let key = request.key();
        let identities = self.identities.lock().expect("child identities");
        let existing = identities.mcp(key.operation)?;
        let (physical, inserted) = if let McpRequest::Open {
            source_id, launch, ..
        } = request
        {
            let source = self
                .mcp_source(source_id, launch)
                .ok_or(io::ErrorKind::PermissionDenied)?;
            if let Some(operation) = existing {
                if operation.key != *key || operation.source != source {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                (operation.physical, false)
            } else {
                let mut physical = key.clone();
                physical.operation = OperationId::new();
                identities.save_mcp(&ChildMcpOperation {
                    key: key.clone(),
                    physical: physical.clone(),
                    source,
                    retained: false,
                })?;
                (physical, true)
            }
        } else {
            (
                existing
                    .filter(|operation| operation.key == *key)
                    .ok_or(io::ErrorKind::PermissionDenied)?
                    .physical,
                false,
            )
        };
        Ok((request.clone().with_key(physical), inserted))
    }

    fn permits_mcp_message(&self, source: usize, encoded: &str) -> bool {
        use rmcp::model::{ClientJsonRpcMessage, ClientRequest};
        if encoded.len() > rustx_execution_protocol::mcp::MAX_SEND_BYTES.div_ceil(3) * 4 {
            return false;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
            return false;
        };
        if bytes.len() > rustx_execution_protocol::mcp::MAX_SEND_BYTES {
            return false;
        }
        let Ok(message) = serde_json::from_slice::<ClientJsonRpcMessage>(&bytes) else {
            return false;
        };
        let ClientJsonRpcMessage::Request(message) = message else {
            return true;
        };
        match message.request {
            ClientRequest::CallToolRequest(call) => {
                let grant = &self.mcp_sources[source];
                let raw_name = call.params.name.as_ref();
                grant.tools.contains(raw_name)
                    || grant.pending.as_ref().is_some_and(|policy| {
                        policy.exposure_for(raw_name) == SourceExposure::CodeMode
                    })
            }
            ClientRequest::ListResourcesRequest(_)
            | ClientRequest::ListResourceTemplatesRequest(_)
            | ClientRequest::ReadResourceRequest(_) => self.mcp_sources[source].resources,
            ClientRequest::DiscoverRequest(_)
            | ClientRequest::InitializeRequest(_)
            | ClientRequest::ListToolsRequest(_)
            | ClientRequest::SubscriptionsListenRequest(_)
            | ClientRequest::PingRequest(_) => true,
            ClientRequest::GetTaskRequest(_)
            | ClientRequest::UpdateTaskRequest(_)
            | ClientRequest::CancelTaskRequest(_) => {
                let grant = &self.mcp_sources[source];
                !grant.tools.is_empty()
                    || grant
                        .pending
                        .as_ref()
                        .is_some_and(|policy| policy.demands(SourceExposure::CodeMode))
            }
            _ => false,
        }
    }

    fn owns_ticket(&self, ticket: DecimalU64) -> bool {
        self.tickets
            .lock()
            .expect("child mutation tickets")
            .contains_key(&ticket)
    }

    fn commit_size(&self, request: &ClientRequest) -> Option<u64> {
        let ClientRequest::CommitWrite { ticket } = request else {
            return None;
        };
        self.tickets
            .lock()
            .expect("child mutation tickets")
            .get(ticket)
            .copied()
            .flatten()
    }

    fn retain_reply(&self, request: &ClientRequest, reply: &ClientReply) -> io::Result<()> {
        match (request, reply) {
            (ClientRequest::Mcp(request), ClientReply::Mcp(response)) => {
                self.retain_mcp_reply(request, &response.reply)?;
            }
            (
                ClientRequest::PrepareWrite { data_base64, .. },
                ClientReply::WritePrepared { ticket, .. },
            ) => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data_base64)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                return self.retain_ticket(*ticket, Some(bytes.len() as u64));
            }
            (ClientRequest::BeginEdit { .. }, ClientReply::WritePrepared { ticket, .. }) => {
                return self.retain_ticket(*ticket, None);
            }
            (
                ClientRequest::FinishEdit { ticket, .. },
                ClientReply::EditPrepared {
                    ticket: echoed,
                    published_size,
                    ..
                },
            ) => {
                let mut tickets = self.tickets.lock().expect("child mutation tickets");
                let size = tickets.get_mut(ticket).ok_or(io::ErrorKind::InvalidData)?;
                if ticket != echoed || size.is_some() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                *size = Some(published_size.get());
            }
            (
                ClientRequest::BeginWrite { total: size, .. },
                ClientReply::WritePrepared { ticket, .. },
            )
            | (
                ClientRequest::PrepareEdit { .. },
                ClientReply::EditPrepared {
                    ticket,
                    published_size: size,
                    ..
                },
            ) => {
                return self.retain_ticket(*ticket, Some(size.get()));
            }
            (
                ClientRequest::CommitWrite { ticket },
                ClientReply::Written { ticket: echoed, .. }
                | ClientReply::WriteCancelled { ticket: echoed },
            )
            | (
                ClientRequest::AbortWrite { ticket },
                ClientReply::WriteAborted { ticket: echoed },
            ) if ticket == echoed => {
                self.tickets
                    .lock()
                    .expect("child mutation tickets")
                    .remove(ticket);
            }
            _ => {}
        }
        Ok(())
    }

    fn retain_mcp_reply(&self, request: &McpRequest, reply: &McpReply) -> io::Result<()> {
        let retained = match (request, reply) {
            (McpRequest::Open { .. }, McpReply::Opening | McpReply::Ready) => true,
            (McpRequest::Close { .. }, reply) if reply.proves_close() => false,
            _ => return Ok(()),
        };
        let identities = self.identities.lock().expect("child identities");
        let mut operation = identities
            .mcp(request.key().operation)?
            .ok_or(io::ErrorKind::InvalidData)?;
        operation.retained = retained;
        identities.save_mcp(&operation)
    }

    fn retain_ticket(&self, ticket: DecimalU64, size: Option<u64>) -> io::Result<()> {
        let mut tickets = self.tickets.lock().expect("child mutation tickets");
        let std::collections::btree_map::Entry::Vacant(entry) = tickets.entry(ticket) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "duplicate delegated mutation ticket",
            ));
        };
        entry.insert(size);
        Ok(())
    }

    fn release(&self, owner: &LocalExecutionEndpoint, unconfirmed: bool) -> io::Result<()> {
        let deadline =
            Instant::now() + rustx_execution_protocol::transport::CONTROL_COMMAND_TIMEOUT;
        if unconfirmed {
            return owner.finish_child_cleanup(deadline);
        }
        let tickets = std::mem::take(&mut *self.tickets.lock().expect("child mutation tickets"));
        for ticket in tickets.into_keys() {
            let reply = owner.with_bounded_data_connection(deadline, |connection| {
                connection.forward_delegated(
                    &ClientRequest::AbortWrite { ticket },
                    deadline,
                    None,
                    || Ok(()),
                )
            });
            if !matches!(reply, Ok(ClientReply::WriteAborted { ticket: echoed }) if ticket == echoed)
            {
                return owner.finish_child_cleanup(deadline);
            }
        }
        let cleanup = self
            .identities
            .lock()
            .expect("child identities")
            .release(|operation| Self::release_mcp(owner, &operation.physical, deadline));
        if cleanup.is_err() {
            return owner.finish_child_cleanup(deadline);
        }
        Ok(())
    }

    fn release_mcp(
        owner: &LocalExecutionEndpoint,
        key: &ProcessOperationKey,
        deadline: Instant,
    ) -> io::Result<()> {
        loop {
            let reply = owner.with_bounded_data_connection(deadline, |connection| {
                connection.mcp_by(
                    McpRequest::Close {
                        key: key.clone(),
                        capture_stderr: false,
                    },
                    deadline,
                    || Ok(()),
                )
            })?;
            match reply {
                reply if reply.proves_close() => return Ok(()),
                McpReply::Closing if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    return Err(io::Error::other(
                        "child stdio session did not prove settlement",
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) struct OpenCut {
    source: String,
    received: tokio::sync::oneshot::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
    refused: tokio::sync::oneshot::Sender<bool>,
}

fn run_data(
    mut channel: RecordChannel,
    owner: &LocalExecutionEndpoint,
    authority: &Authority,
) -> bool {
    let mut unconfirmed = false;
    while let Ok(Some(message)) = channel.receive_optional(None) {
        let (request, remaining_seconds) = match message {
            DataRequest::Client {
                request,
                remaining_seconds,
            } => (*request, remaining_seconds),
            DataRequest::BashOutput(path) => {
                let reply = owner.delegated_log(&path, &authority.conversation);
                if encode_record(&reply)
                    .and_then(|encoded| {
                        channel.send(&encoded, Some(Instant::now() + PAGE_REQUEST_TIMEOUT))
                    })
                    .is_err()
                {
                    break;
                }
                continue;
            }
        };
        let budget = remaining_seconds.duration().min(PAGE_REQUEST_TIMEOUT);
        let deadline = Instant::now() + budget;
        #[cfg(test)]
        let open_cut = if let ClientRequest::Mcp(McpRequest::Open { source_id, .. }) = &request {
            let cut = owner
                .test_hooks
                .lock()
                .unwrap()
                .delegated_open
                .take_if(|cut| &cut.source == source_id);
            cut.map(|cut| {
                cut.received.send(()).unwrap();
                cut.release.recv().unwrap();
                cut.refused
            })
        } else {
            None
        };
        let (reply, request_unconfirmed) = if authority.permits(owner, &request) {
            forward_data_request(owner, authority, &request, deadline)
        } else {
            (DataReply::Rejected(Refusal::Denied), false)
        };
        #[cfg(test)]
        if let Some(refused) = open_cut {
            refused
                .send(
                    matches!(&reply, DataReply::Rejected(Refusal::Timeout)) && !request_unconfirmed,
                )
                .unwrap();
        }
        unconfirmed |= request_unconfirmed;
        if encode_record(&reply)
            .and_then(|encoded| {
                channel.send(
                    &encoded,
                    Some(deadline + rustx_execution_server::delegation::DATA_REPLY_BUDGET),
                )
            })
            .is_err()
        {
            break;
        }
    }
    unconfirmed
}

fn forward_data_request(
    owner: &LocalExecutionEndpoint,
    authority: &Authority,
    request: &ClientRequest,
    deadline: Instant,
) -> (DataReply, bool) {
    let needs_receipt = matches!(
        request,
        ClientRequest::Mcp(McpRequest::Open { .. })
            | ClientRequest::PrepareWrite { .. }
            | ClientRequest::BeginWrite { .. }
            | ClientRequest::BeginEdit { .. }
            | ClientRequest::PrepareEdit { .. }
            | ClientRequest::CommitWrite { .. }
    );
    let crossed = Cell::new(false);
    let result = owner
        .with_bounded_data_connection(deadline, |connection| {
            Ok((|| {
                let mut inserted_mcp = None;
                let physical;
                let dispatched = if let ClientRequest::Mcp(command) = request {
                    let (mapped, inserted) = authority.mcp_physical_request(command)?;
                    if inserted {
                        inserted_mcp = Some(command.key().operation);
                    }
                    physical = ClientRequest::Mcp(mapped);
                    &physical
                } else {
                    request
                };
                let forward = connection.forward_delegated(
                    dispatched,
                    deadline,
                    authority.commit_size(request),
                    || {
                        if Instant::now() >= deadline {
                            return Err(io::ErrorKind::TimedOut.into());
                        }
                        authority
                            .stop
                            .with_active(|| crossed.set(true))
                            .ok_or(io::ErrorKind::Interrupted.into())
                    },
                );
                let mut reply = match forward {
                    Ok(reply) => reply,
                    Err(error) => {
                        if !crossed.get()
                            && let Some(operation) = inserted_mcp
                        {
                            authority
                                .identities
                                .lock()
                                .expect("child identities")
                                .forget_unsent_mcp(operation)?;
                        }
                        return Err(error);
                    }
                };
                if let (ClientRequest::Mcp(logical), ClientReply::Mcp(response)) =
                    (request, &mut reply)
                {
                    response.key = logical.key().clone();
                }
                if let Err(error) = authority.retain_reply(request, &reply) {
                    connection.disconnect();
                    return Err(error);
                }
                Ok(reply)
            })())
        })
        .and_then(std::convert::identity);
    match result {
        Ok(reply) => {
            let unconfirmed = needs_receipt
                && crossed.get()
                && matches!(reply, ClientReply::CommitUnknown { .. });
            (DataReply::Client(Box::new(reply)), unconfirmed)
        }
        Err(error) => {
            let unconfirmed = needs_receipt && crossed.get();
            let reply = if crossed.get() {
                DataReply::Unknown(error.into())
            } else {
                DataReply::Rejected(error.into())
            };
            (reply, unconfirmed)
        }
    }
}

fn run_control(
    mut channel: RecordChannel,
    owner: &LocalExecutionEndpoint,
    authority: &Authority,
    data_stop: &ChannelShutdown,
) {
    while let Ok(Some(request)) = channel.receive_optional::<ControlRequest>(None) {
        let result = owner
            .control()
            .ok_or(io::ErrorKind::NotConnected.into())
            .and_then(|control| match request {
                ControlRequest::Health { nonce } => {
                    control.health().map(|()| ControlReply::Healthy { nonce })
                }
                ControlRequest::CancelMutation { context, ticket }
                    if owner.admission().is_some_and(|admission| {
                        context == rustx_execution_protocol::machine::ContextId::from(admission)
                    }) && authority.owns_ticket(ticket) =>
                {
                    control.cancel_mutation(ticket).map(|disposition| {
                        ControlReply::MutationCancelled {
                            ticket,
                            disposition,
                        }
                    })
                }
                _ => Err(io::ErrorKind::PermissionDenied.into()),
            });
        let reply = match result {
            Ok(reply) => ControlReceipt::Client(reply),
            Err(error) => ControlReceipt::Rejected(error.into()),
        };
        let deadline = Instant::now() + rustx_execution_protocol::transport::CONTROL_FRAME_TIMEOUT;
        if encode_record(&reply)
            .and_then(|encoded| channel.send(&encoded, Some(deadline)))
            .is_err()
        {
            break;
        }
    }
    authority.stop.cancel();
    data_stop.shutdown();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_execution_protocol::process::ServerIncarnation;
    use rustx_execution_protocol::transport::LOCAL_HANDSHAKE_TIMEOUT;
    use rustx_execution_protocol::{ClientInstanceId, Generation};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn child_publishes_only_for_its_conversation_without_granting_model_write_or_read() {
        use crate::tools::managed_import::{Import, locator_at};
        use {
            rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation},
            rustx_transcript::runtime::types::CancellationReason,
        };

        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        let execution = crate::session_execution_support::ExecutionFixture::new(&root);
        let owner = crate::runtime::identity::ConversationId::new(
            "conv_0410af39-84e2-7896-a1f1-06c4c338553d",
        );
        let relay =
            ChildExecutionRelay::create(&execution.scope, &root, &owner, &[], None).unwrap();
        let (parent, child) = tokio::net::UnixStream::pair().unwrap();
        relay.transfer(&parent).await.unwrap();
        let child = relay
            .grant()
            .open(&execution.scope.session, &root, &child)
            .await
            .unwrap();
        let cleanup = relay.start().unwrap();
        let cancellation = ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::UserRequested,
        );
        let text =
            "x".repeat(rustx_transcript::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES + 1);
        let mut import = Import::new(child.clone(), owner.clone(), cancellation.clone());
        import.push(&text);
        let path = import.publish().await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let locator = locator_at(&path).unwrap();
        let conversation = SaveConversation::parse(owner.as_str()).unwrap();
        assert!(
            child
                .read_saved_output(locator, conversation, 1, None, &cancellation)
                .await
                .is_err()
        );
        let other = crate::runtime::identity::ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        );
        let mut denied = Import::new(child, other, cancellation);
        denied.push(&text);
        assert!(denied.publish().await.is_none());
        cleanup.after_child_reaped().await.unwrap();
        assert!(path.exists());
        execution.settle().await;
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn reaping_retires_both_relays_even_when_their_peers_are_open() {
        let (data, data_peer) = UnixStream::pair().unwrap();
        let (control, control_peer) = UnixStream::pair().unwrap();
        let mut data = RecordChannel::unix(data);
        let mut control = RecordChannel::unix(control);
        let data_stop = Arc::new(data.shutdown_handle().unwrap());
        let control_stop = Arc::new(control.shutdown_handle().unwrap());
        let stop = rustx_process_supervisor::signal::ProcessSignal::new();
        let witness = stop.clone();
        let (settled, receipt) = tokio::sync::oneshot::channel();
        let worker = std::thread::spawn(move || {
            assert!(
                data.receive_optional::<DataRequest>(None)
                    .unwrap()
                    .is_none()
            );
            assert!(
                control
                    .receive_optional::<ControlRequest>(None)
                    .unwrap()
                    .is_none()
            );
            assert!(witness.is_cancelled());
            settled.send(Ok(())).unwrap();
        });
        tokio::time::timeout(LOCAL_HANDSHAKE_TIMEOUT, async {
            ChildExecutionSettlement {
                stop,
                data: data_stop,
                control: control_stop,
                receipt,
            }
            .after_child_reaped()
            .await
            .unwrap();
        })
        .await
        .unwrap();
        worker.join().unwrap();
        drop((data_peer, control_peer));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn child_stdio_uses_parent_identity_and_keeps_unconfirmed_cleanup() {
        let key = ProcessOperationKey {
            incarnation: ServerIncarnation::generate(),
            session: rustx_execution_protocol::SessionId::new("session"),
            instance: ClientInstanceId::new("client"),
            generation: Generation::new(std::num::NonZeroU64::MIN),
            operation: OperationId::new(),
        };
        let launch = McpLaunch {
            program: "/bin/cat".into(),
            args: Vec::new(),
            cwd: std::path::PathBuf::new(),
            environment: BTreeMap::new(),
            root: rustx_execution_protocol::mcp::McpLaunchRoot::Workspace,
        };
        let authority = Authority {
            conversation: "child".into(),
            tools: BTreeSet::new(),
            identities: Mutex::new(identities::Identities::new().unwrap()),
            tickets: Mutex::default(),
            mcp_sources: vec![
                ChildMcpSource {
                    id: "a".into(),
                    launch: launch.clone(),
                    tools: BTreeSet::from(["inspect".into()]),
                    pending: None,
                    resources: false,
                },
                ChildMcpSource {
                    id: "b".into(),
                    launch: launch.clone(),
                    tools: BTreeSet::new(),
                    pending: Some(SourcePolicyDocument {
                        exposure: SourceExposure::CodeMode,
                        selection:
                            rustx_declarations::capabilities::selection::SourceToolSelection::exact(
                                vec!["mutate".into()],
                            )
                            .unwrap(),
                        ..SourcePolicyDocument::DIRECT_ALL
                    }),
                    resources: true,
                },
            ],
            _plugin_packages: Vec::new(),
            stop: rustx_process_supervisor::signal::ProcessSignal::new(),
        };
        let open = McpRequest::Open {
            key: key.clone(),
            source_id: "a".into(),
            launch: launch.clone(),
        };
        let (physical, inserted) = authority.mcp_physical_request(&open).unwrap();
        assert!(inserted);
        assert_ne!(physical.key().operation, key.operation);
        assert_eq!(
            authority.mcp_physical_request(&open).unwrap(),
            (physical.clone(), false)
        );
        let mut changed = launch.clone();
        changed.args.push("different".into());
        let conflicting = McpRequest::Open {
            key: key.clone(),
            source_id: "a".into(),
            launch: changed,
        };
        assert_eq!(
            authority
                .mcp_physical_request(&conflicting)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );

        let close = McpRequest::Close {
            key: key.clone(),
            capture_stderr: false,
        };
        assert_eq!(
            authority.mcp_physical_request(&close).unwrap().0.key(),
            physical.key()
        );
        let retained = || {
            authority
                .identities
                .lock()
                .unwrap()
                .mcp(key.operation)
                .unwrap()
                .unwrap()
                .retained
        };
        authority
            .retain_mcp_reply(&open, &McpReply::Opening)
            .unwrap();
        authority
            .retain_mcp_reply(
                &close,
                &McpReply::Failed(rustx_execution_protocol::mcp::Failure::SettlementUnconfirmed),
            )
            .unwrap();
        assert!(retained());
        authority
            .retain_mcp_reply(&close, &McpReply::Closed { stderr: None })
            .unwrap();
        assert!(!retained());
        for _ in 0..4097 {
            let mut next = key.clone();
            next.operation = OperationId::new();
            assert!(
                authority
                    .mcp_physical_request(&open.clone().with_key(next))
                    .unwrap()
                    .1
            );
        }
        assert_eq!(
            authority.mcp_physical_request(&open).unwrap(),
            (physical.clone(), false)
        );

        let message = |name: &str| {
            base64::engine::general_purpose::STANDARD.encode(
            serde_json::to_vec(&serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": name}})).unwrap()
        )
        };
        let open_other = McpRequest::Open {
            key: key.clone(),
            source_id: "b".into(),
            launch,
        };
        assert_eq!(
            authority
                .mcp_physical_request(&open_other)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        let mut other_key = key.clone();
        other_key.operation = OperationId::new();
        let (other, inserted_other) = authority
            .mcp_physical_request(&open_other.with_key(other_key.clone()))
            .unwrap();
        assert!(inserted_other);
        assert_ne!(physical.key(), other.key());
        let resources = base64::engine::general_purpose::STANDARD
            .encode(br#"{"jsonrpc":"2.0","id":3,"method":"resources/list"}"#);
        let operations = authority.identities.lock().unwrap();
        let a = operations.mcp(key.operation).unwrap().unwrap().source;
        let b = operations.mcp(other_key.operation).unwrap().unwrap().source;
        assert!(authority.permits_mcp_message(a, &message("inspect")));
        assert!(!authority.permits_mcp_message(a, &message("mutate")));
        assert!(!authority.permits_mcp_message(a, &resources));
        assert!(!authority.permits_mcp_message(b, &message("inspect")));
        assert!(authority.permits_mcp_message(b, &message("mutate")));
        assert!(authority.permits_mcp_message(b, &resources));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::too_many_lines)]
    async fn child_relay_reaps_its_running_stdio_session_on_the_original_client() {
        use crate::tools::mcp::{
            McpError, McpInvalidationState, McpServerBinding, McpServerRuntime, McpTransportConfig,
            OwnedConnect,
        };
        use tokio::io::AsyncReadExt;

        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        let execution = crate::session_execution_support::ExecutionFixture::new(&root);
        let observer_socket = root.join("started.sock");
        let observer = tokio::net::UnixListener::bind(&observer_socket).unwrap();
        let server_code = r"
import json, socket, sys
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as proof:
    proof.connect(sys.argv[1])
    proof.sendall(b'started')
    for line in sys.stdin:
        message = json.loads(line)
        if message.get('method') == 'server/discover':
            result = {
                'resultType': 'complete', 'supportedVersions': ['2026-07-28'],
                'capabilities': {}, 'ttlMs': 0, 'cacheScope': 'private',
                '_meta': {'io.modelcontextprotocol/serverInfo': {'name': 'delegated', 'version': '1'}}
            }
        elif message.get('method') == 'ping':
            proof.sendall(b'ping')
            result = {}
        else:
            continue
        print(json.dumps({'jsonrpc': '2.0', 'id': message['id'], 'result': result}), flush=True)
";
        let source = crate::runtime::identity::McpServerId::new("delegated-stdio");
        let authored = McpServerBinding {
            credentials: crate::credentials::SourceCredentials::default(),
            transport: McpTransportConfig::Stdio {
                program: "/usr/bin/env".into(),
                args: vec![
                    "python3".into(),
                    "-c".into(),
                    server_code.into(),
                    observer_socket.to_string_lossy().into_owned(),
                ],
                cwd: None,
                environment: BTreeMap::from([(
                    "PATH".into(),
                    "/usr/local/bin:/usr/bin:/bin:/opt/homebrew/bin".into(),
                )]),
            },
            policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            selection: None,
            resources: true,
            paused: false,
            tool_permissions: BTreeMap::new(),
            plugin: None,
        };
        let launch = crate::tools::mcp::stdio_launch_spec(&authored, &source, &root)
            .unwrap()
            .unwrap();
        let conversation = crate::runtime::identity::ConversationId::new(
            "conv_0410af39-84e2-7896-a1f1-06c4c338553d",
        );
        let mut relay =
            ChildExecutionRelay::create(&execution.scope, &root, &conversation, &[], None).unwrap();
        Arc::get_mut(&mut relay.authority)
            .unwrap()
            .mcp_sources
            .push(ChildMcpSource {
                id: source.to_string(),
                launch: launch.clone(),
                tools: BTreeSet::from(["inspect".into()]),
                pending: None,
                resources: false,
            });
        let (parent, child) = tokio::net::UnixStream::pair().unwrap();
        relay.transfer(&parent).await.unwrap();
        let child = relay
            .grant()
            .open(&execution.scope.session, &root, &child)
            .await
            .unwrap();
        let cleanup = relay.start().unwrap();
        let child_workspace =
            crate::tools::workspace::Workspace::for_session(&root, child.clone()).unwrap();
        let writer = child
            .endpoint()
            .unwrap()
            .agent_writer
            .clone()
            .acquire_owned()
            .await
            .unwrap();
        let opening_signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
        let mut opening = Box::pin(McpServerRuntime::connect_owned(OwnedConnect::new(
            &source,
            &authored,
            &child_workspace,
            Arc::new(McpInvalidationState::new()),
            opening_signal.clone(),
        )));
        assert!(futures_util::poll!(&mut opening).is_pending());
        opening_signal.cancel();
        drop(writer);
        assert!(matches!(opening.await, Err(McpError::Discovery(_))));
        let mut accepted_socket = Box::pin(observer.accept());
        assert!(
            futures_util::poll!(&mut accepted_socket).is_pending(),
            "queued Open started no process"
        );
        drop(accepted_socket);

        let binding = child.bind_stdio_mcp(&root).unwrap();
        let cancellation = rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
            rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            rustx_transcript::runtime::types::CancellationReason::UserRequested,
        );
        let reply = binding
            .exchange(
                McpRequest::Open {
                    key: binding.key.clone(),
                    source_id: source.to_string(),
                    launch,
                },
                Instant::now() + LOCAL_HANDSHAKE_TIMEOUT,
                &cancellation,
            )
            .await
            .unwrap();
        assert!(matches!(reply, McpReply::Opening));
        let (mut started, _) = tokio::time::timeout(LOCAL_HANDSHAKE_TIMEOUT, observer.accept())
            .await
            .unwrap()
            .unwrap();
        let mut marker = [0; 7];
        started.read_exact(&mut marker).await.unwrap();
        assert_eq!(&marker, b"started");

        let deadline = Instant::now() + LOCAL_HANDSHAKE_TIMEOUT;
        loop {
            let state = binding
                .exchange(
                    McpRequest::State {
                        key: binding.key.clone(),
                    },
                    deadline,
                    &cancellation,
                )
                .await
                .unwrap();
            match state {
                McpReply::Opening => tokio::task::yield_now().await,
                McpReply::Ready => break,
                other => panic!("the real stdio process did not become Ready: {other:?}"),
            }
        }
        let ping = base64::engine::general_purpose::STANDARD
            .encode(br#"{"jsonrpc":"2.0","id":41,"method":"ping"}"#);
        assert_eq!(
            binding
                .exchange(
                    McpRequest::Send {
                        key: binding.key.clone(),
                        data_base64: ping,
                    },
                    deadline,
                    &cancellation
                )
                .await
                .unwrap(),
            McpReply::Queued
        );
        let mut echo = [0; 4];
        started.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"ping");

        let writer = child
            .endpoint()
            .unwrap()
            .agent_writer
            .clone()
            .acquire_owned()
            .await
            .unwrap();
        assert!(matches!(
            binding.receive(1, 0, Instant::now(), &cancellation).await,
            super::super::ReceiveExchange::Deferred
        ));
        drop(writer);
        let parent = execution.scope.endpoint().unwrap();
        let (held, holding) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let parking = tokio::task::spawn_blocking(move || {
            parent
                .hold_data_exchange_for_test(|| {
                    held.send(()).unwrap();
                    resume.recv().unwrap();
                })
                .unwrap();
        });
        holding.await.unwrap();
        let reply = binding
            .receive(
                1,
                0,
                Instant::now() + std::time::Duration::from_millis(150),
                &cancellation,
            )
            .await;
        assert!(matches!(reply, super::super::ReceiveExchange::Deferred));
        release.send(()).unwrap();
        parking.await.unwrap();
        let deadline = Instant::now() + LOCAL_HANDSHAKE_TIMEOUT;
        loop {
            match binding.receive(1, 0, deadline, &cancellation).await {
                super::super::ReceiveExchange::Reply(McpReply::Page {
                    sequence,
                    offset,
                    data_base64,
                    last,
                }) => {
                    assert_eq!((sequence.get(), offset.get(), last), (1, 0, true));
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data_base64)
                        .unwrap();
                    let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(
                        response,
                        serde_json::json!({"jsonrpc":"2.0","id":41,"result":{}})
                    );
                    break;
                }
                super::super::ReceiveExchange::Reply(McpReply::Pending) => {
                    tokio::task::yield_now().await;
                }
                _ => panic!("the original stdio cursor was lost"),
            }
        }
        assert!(matches!(
            binding.receive(2, 0, deadline, &cancellation).await,
            super::super::ReceiveExchange::Reply(McpReply::Pending),
        ));
        cleanup.after_child_reaped().await.unwrap();
        let mut ended = [0; 1];
        assert_eq!(
            tokio::time::timeout(LOCAL_HANDSHAKE_TIMEOUT, started.read(&mut ended))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        std::fs::write(root.join("receipt"), b"parent still bound").unwrap();
        let endpoint = execution.scope.endpoint().unwrap();
        let read = tokio::task::spawn_blocking(move || {
            endpoint.read_range(&root.join("receipt"), 0, 128, None)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(read.bytes, b"parent still bound");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::too_many_lines)]
    async fn parent_held_initial_open_keeps_child_relay_and_ready_mcp_intact() {
        use crate::credentials::CredentialSnapshot;
        use crate::local_runtime::composition::LocalRuntimeDependencies;
        use crate::local_runtime::configuration::{
            SessionConfigInput, UserConfigManager, UserConfigSources,
        };
        use crate::local_runtime::session::SessionPersistentState;
        use crate::local_runtime::session_controller::SessionController;
        use crate::local_runtime::session_runtime_manager::{
            RuntimeResidencyPolicy, SessionRuntimeManager,
        };
        use crate::tools::mcp::{
            McpError, McpInvalidationState, McpServerBinding, McpServerRuntime, McpTransportConfig,
            OwnedConnect,
        };
        use rustx_execution_protocol::{
            Bootstrap, BootstrapEndpoint, ControlHelloReply, DataHelloReply, PeerHello,
            transport::{read_record, write_record},
        };
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::AsyncReadExt;

        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let runtime_root = temporary.path().join("runtime");
        let home = temporary.path().join("home");
        std::fs::create_dir_all(&runtime_root).unwrap();
        std::fs::create_dir_all(home.join("rustx")).unwrap();
        let controller = SessionController::open(&runtime_root).unwrap();
        let session = controller
            .create_session(SessionPersistentState::from_input(
                &SessionConfigInput::new(root.clone()),
            ))
            .await
            .unwrap()
            .session
            .id;
        let user_config = UserConfigManager::new(UserConfigSources {
            home_directory: home.clone(),
            config_path: home.join("rustx").join("rustx.toml"),
            runtime_root,
        })
        .unwrap();
        let manager = SessionRuntimeManager::new(
            controller,
            user_config,
            CredentialSnapshot::default(),
            LocalRuntimeDependencies::default(),
            RuntimeResidencyPolicy {
                max_resident_runtimes: Some(8),
                idle_grace: std::time::Duration::from_secs(300),
            },
        )
        .unwrap();
        let parent_machine = manager.reserve_unix_workspace_machine().await.unwrap();
        manager
            .use_remote_workspace_machine(parent_machine.clone())
            .unwrap();

        let scratch = tempfile::tempdir().unwrap();
        std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let proxy_path = scratch.path().canonicalize().unwrap().join("proxy.sock");
        let proxy = std::os::unix::net::UnixListener::bind(&proxy_path).unwrap();
        let mut bootstrap: Bootstrap =
            read_record(&mut std::fs::File::open(parent_machine.bootstrap_path()).unwrap())
                .unwrap();
        let BootstrapEndpoint::Unix {
            socket_path: server_socket,
        } = bootstrap.endpoint
        else {
            panic!("local execution endpoint");
        };
        bootstrap.endpoint = BootstrapEndpoint::Unix {
            socket_path: proxy_path,
        };
        let bundle = scratch.path().join("binding");
        let mut bundle_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&bundle)
            .unwrap();
        write_record(&mut bundle_file, &bootstrap).unwrap();
        drop(bundle_file);

        let client_bin = std::env::current_exe()
            .unwrap()
            .with_file_name("rustx-execution-client");
        let mut client_proc = tokio::process::Command::new(client_bin)
            .arg("--binding-file")
            .arg(bundle.canonicalize().unwrap())
            .env_clear()
            .env("TMPDIR", scratch.path())
            .kill_on_drop(true)
            .spawn()
            .unwrap();

        let super::super::ExecutionListener::Unix(server_listener) = parent_machine.listener()
        else {
            panic!("Unix listener");
        };
        let server_listener = server_listener.try_clone().unwrap();
        let open_count = Arc::new(AtomicUsize::new(0));
        let open_count_wire = open_count.clone();
        let endpoint_ref = parent_machine.clone();
        let (live_tx, live_rx) = tokio::sync::oneshot::channel();
        let proxy_join = std::thread::spawn(move || {
            use rustx_execution_protocol::machine::MachineRequest;

            let (mut data_peer, _) = proxy.accept().unwrap();
            let mut data_server = UnixStream::connect(&server_socket).unwrap();
            let (server_data_accepted, _) = server_listener.accept().unwrap();
            let endpoint_data = endpoint_ref.clone();
            let admit_data =
                std::thread::spawn(move || endpoint_data.admit_local_stream(server_data_accepted));
            let hello: PeerHello = read_record(&mut data_peer).unwrap();
            write_record(&mut data_server, &hello).unwrap();
            let reply: DataHelloReply = read_record(&mut data_server).unwrap();
            write_record(&mut data_peer, &reply).unwrap();
            assert!(matches!(
                admit_data.join().unwrap().unwrap(),
                super::super::EndpointAdmission::Pending
            ));

            let (mut ctrl_peer, _) = proxy.accept().unwrap();
            let mut ctrl_server = UnixStream::connect(&server_socket).unwrap();
            let (server_ctrl_accepted, _) = server_listener.accept().unwrap();
            let endpoint_ctrl = endpoint_ref.clone();
            let admit_ctrl =
                std::thread::spawn(move || endpoint_ctrl.admit_local_stream(server_ctrl_accepted));
            let hello: PeerHello = read_record(&mut ctrl_peer).unwrap();
            write_record(&mut ctrl_server, &hello).unwrap();
            let reply: ControlHelloReply = read_record(&mut ctrl_server).unwrap();
            write_record(&mut ctrl_peer, &reply).unwrap();
            assert!(matches!(
                admit_ctrl.join().unwrap().unwrap(),
                super::super::EndpointAdmission::Live
            ));
            let _ = live_tx.send(());

            let mut data_peer_rx = data_peer.try_clone().unwrap();
            let mut data_server_tx = data_server.try_clone().unwrap();
            let request_fwd = std::thread::spawn(move || {
                while let Ok(wire) = read_record::<MachineRequest>(&mut data_server) {
                    let req = match &wire {
                        MachineRequest::Session { request, .. } => Some(request),
                        _ => None,
                    };
                    if matches!(req, Some(ClientRequest::Mcp(McpRequest::Open { .. }))) {
                        open_count_wire.fetch_add(1, Ordering::SeqCst);
                    }
                    if write_record(&mut data_peer, &wire).is_err() {
                        break;
                    }
                }
            });
            let reply_fwd = std::thread::spawn(move || {
                while let Ok(rep) = read_record::<ClientReply>(&mut data_peer_rx) {
                    if write_record(&mut data_server_tx, &rep).is_err() {
                        break;
                    }
                }
            });
            let mut ctrl_peer_rx = ctrl_peer.try_clone().unwrap();
            let mut ctrl_server_tx = ctrl_server.try_clone().unwrap();
            let ctrl_s2c = std::thread::spawn(move || {
                let _ = std::io::copy(&mut ctrl_server, &mut ctrl_peer);
            });
            let ctrl_c2s = std::thread::spawn(move || {
                let _ = std::io::copy(&mut ctrl_peer_rx, &mut ctrl_server_tx);
            });
            let _ = request_fwd.join();
            let _ = reply_fwd.join();
            let _ = ctrl_s2c.join();
            let _ = ctrl_c2s.join();
        });

        let observer_socket = root.join("started.sock");
        let observer = tokio::net::UnixListener::bind(&observer_socket).unwrap();
        let server_code = r"
import json, socket, sys
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as proof:
    proof.connect(sys.argv[1])
    proof.sendall(b'started')
    for line in sys.stdin:
        message = json.loads(line)
        if message.get('method') == 'server/discover':
            result = {
                'resultType': 'complete', 'supportedVersions': ['2026-07-28'],
                'capabilities': {'tools': {}}, 'ttlMs': 0, 'cacheScope': 'private',
                '_meta': {'io.modelcontextprotocol/serverInfo': {'name': 'delegated', 'version': '1'}}
            }
        elif message.get('method') == 'tools/list':
            result = {
                'tools': [{'name': 'inspect', 'description': 'inspect', 'inputSchema': {'type': 'object'}}]
            }
        else:
            continue
        print(json.dumps({'jsonrpc': '2.0', 'id': message['id'], 'result': result}), flush=True)
";
        let ready_source = crate::runtime::identity::McpServerId::new("ready-stdio");
        let queued_source = crate::runtime::identity::McpServerId::new("queued-stdio");
        let authored = McpServerBinding {
            credentials: crate::credentials::SourceCredentials::default(),
            transport: McpTransportConfig::Stdio {
                program: "/usr/bin/env".into(),
                args: vec![
                    "python3".into(),
                    "-c".into(),
                    server_code.into(),
                    observer_socket.to_string_lossy().into_owned(),
                ],
                cwd: None,
                environment: BTreeMap::from([(
                    "PATH".into(),
                    "/usr/local/bin:/usr/bin:/bin:/opt/homebrew/bin".into(),
                )]),
            },
            policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            selection: None,
            resources: true,
            paused: false,
            tool_permissions: BTreeMap::new(),
            plugin: None,
        };
        let ready_launch = crate::tools::mcp::stdio_launch_spec(&authored, &ready_source, &root)
            .unwrap()
            .unwrap();
        let queued_launch = crate::tools::mcp::stdio_launch_spec(&authored, &queued_source, &root)
            .unwrap()
            .unwrap();
        let conversation = crate::runtime::identity::ConversationId::new(
            "conv_0410af39-84e2-7896-a1f1-06c4c338553d",
        );
        let parent_scope = manager.execution_scope(&session);
        tokio::time::timeout(LOCAL_HANDSHAKE_TIMEOUT, live_rx)
            .await
            .unwrap()
            .unwrap();
        let parent_endpoint = manager
            .bind_existing_session_workspace(&session)
            .await
            .unwrap();
        let mut relay =
            ChildExecutionRelay::create(&parent_scope, &root, &conversation, &[], None).unwrap();
        let authority = Arc::get_mut(&mut relay.authority).unwrap();
        authority.tools.insert("read".into());
        authority.mcp_sources.extend([
            ChildMcpSource {
                id: ready_source.to_string(),
                launch: ready_launch,
                tools: BTreeSet::from(["inspect".into()]),
                pending: None,
                resources: false,
            },
            ChildMcpSource {
                id: queued_source.to_string(),
                launch: queued_launch,
                tools: BTreeSet::from(["inspect".into()]),
                pending: None,
                resources: false,
            },
        ]);
        let (parent, child) = tokio::net::UnixStream::pair().unwrap();
        relay.transfer(&parent).await.unwrap();
        let child = relay.grant().open(&session, &root, &child).await.unwrap();
        let cleanup = relay.start().unwrap();
        let child_workspace =
            crate::tools::workspace::Workspace::for_session(&root, child.clone()).unwrap();

        let ready_runtime = tokio::time::timeout(
            LOCAL_HANDSHAKE_TIMEOUT,
            McpServerRuntime::connect_owned(OwnedConnect::new(
                &ready_source,
                &authored,
                &child_workspace,
                Arc::new(McpInvalidationState::new()),
                rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            )),
        )
        .await
        .unwrap()
        .unwrap();
        let (mut first_started, _) =
            tokio::time::timeout(LOCAL_HANDSHAKE_TIMEOUT, observer.accept())
                .await
                .unwrap()
                .unwrap();
        let mut marker = [0; 7];
        first_started.read_exact(&mut marker).await.unwrap();
        assert_eq!(&marker, b"started");
        assert_eq!(open_count.load(Ordering::SeqCst), 1);
        assert_eq!(ready_runtime.list_tools().await.unwrap().len(), 1);

        let (received, at_relay) = tokio::sync::oneshot::channel();
        let (forward, release_open) = std::sync::mpsc::channel();
        let (refused, refusal) = tokio::sync::oneshot::channel();
        parent_endpoint.test_hooks.lock().unwrap().delegated_open = Some(OpenCut {
            source: queued_source.to_string(),
            received,
            release: release_open,
            refused,
        });
        let opening = McpServerRuntime::connect_owned(OwnedConnect::new(
            &queued_source,
            &authored,
            &child_workspace,
            Arc::new(McpInvalidationState::new()),
            rustx_transcript::runtime::cancellation::CancellationSignal::new(),
        ));
        tokio::pin!(opening);
        tokio::select! {
            seen = at_relay => seen.unwrap(),
            result = &mut opening => panic!("Open ended before reaching the parent relay: {result:?}"),
        }
        let (held, holding) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let parent_for_hold = parent_endpoint.clone();
        let parking = tokio::task::spawn_blocking(move || {
            parent_for_hold
                .hold_data_exchange_for_test(|| {
                    held.send(()).unwrap();
                    resume.recv().unwrap();
                })
                .unwrap();
        });
        holding.await.unwrap();
        forward.send(()).unwrap();
        let refused = tokio::time::timeout(Duration::from_secs(15), opening)
            .await
            .unwrap();
        assert!(
            refusal.await.unwrap(),
            "the parent replied with a proved pre-forward refusal"
        );
        assert!(
            matches!(refused, Err(McpError::Discovery(_))),
            "parent-held pre-dispatch refusal must not escalate to physical settlement failure: {refused:?}"
        );
        assert_eq!(
            open_count.load(Ordering::SeqCst),
            1,
            "the Execution Client must receive zero Open requests for the parent-held attempt"
        );
        let mut unexpected_process = Box::pin(observer.accept());
        assert!(
            futures_util::poll!(&mut unexpected_process).is_pending(),
            "zero MCP processes may start when parent held the data lane"
        );
        drop(unexpected_process);

        release.send(()).unwrap();
        parking.await.unwrap();

        std::fs::write(root.join("child-receipt"), b"child still alive").unwrap();
        let read = loop {
            match child
                .endpoint()
                .unwrap()
                .read_range(&root.join("child-receipt"), 0, 128, None)
            {
                Ok(read) => break read,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    tokio::task::yield_now().await;
                }
                Err(error) => panic!("child read_range failed after barrier release: {error}"),
            }
        };
        assert_eq!(read.bytes, b"child still alive");
        assert_eq!(ready_runtime.list_tools().await.unwrap().len(), 1);
        assert_eq!(open_count.load(Ordering::SeqCst), 1);

        let recovered_runtime = tokio::time::timeout(
            LOCAL_HANDSHAKE_TIMEOUT,
            McpServerRuntime::connect_owned(OwnedConnect::new(
                &queued_source,
                &authored,
                &child_workspace,
                Arc::new(McpInvalidationState::new()),
                rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            )),
        )
        .await
        .unwrap()
        .unwrap();
        let (mut second_started, _) =
            tokio::time::timeout(LOCAL_HANDSHAKE_TIMEOUT, observer.accept())
                .await
                .unwrap()
                .unwrap();
        second_started.read_exact(&mut marker).await.unwrap();
        assert_eq!(&marker, b"started");
        assert_eq!(open_count.load(Ordering::SeqCst), 2);
        assert_eq!(recovered_runtime.list_tools().await.unwrap().len(), 1);

        ready_runtime.close().await.unwrap();
        recovered_runtime.close().await.unwrap();
        cleanup.after_child_reaped().await.unwrap();
        tokio::task::spawn_blocking(move || {
            parent_machine.fence_connection_by(Instant::now() + LOCAL_HANDSHAKE_TIMEOUT)
        })
        .await
        .unwrap()
        .unwrap();
        let _ = client_proc.wait().await;
        let _ = proxy_join.join();
    }

    #[test]
    fn delegated_edit_has_no_commit_size_until_the_client_validates_it() {
        let authority = Authority {
            conversation: "child".into(),
            tools: BTreeSet::from(["edit".into()]),
            identities: Mutex::new(identities::Identities::new().unwrap()),
            tickets: Mutex::default(),
            mcp_sources: Vec::new(),
            _plugin_packages: Vec::new(),
            stop: rustx_process_supervisor::signal::ProcessSignal::new(),
        };
        let ticket = DecimalU64::new(7);
        let original = rustx_execution_protocol::FileStamp {
            size: DecimalU64::new(4),
            revision: "a".repeat(64),
            identity: "1:1".into(),
            modified_at_ms: None,
        };
        let commit = ClientRequest::CommitWrite { ticket };
        authority
            .retain_reply(
                &ClientRequest::BeginEdit {
                    relative_path: "file".into(),
                    expectation: rustx_execution_protocol::WriteExpectation::Current,
                },
                &ClientReply::WritePrepared {
                    ticket,
                    original: Some(original.clone()),
                },
            )
            .unwrap();
        assert!(authority.owns_ticket(ticket));
        assert_eq!(authority.commit_size(&commit), None);
        authority
            .retain_reply(
                &ClientRequest::FinishEdit {
                    ticket,
                    total: DecimalU64::new(100),
                },
                &ClientReply::EditPrepared {
                    ticket,
                    original,
                    published_size: DecimalU64::new(9),
                },
            )
            .unwrap();
        assert_eq!(authority.commit_size(&commit), Some(9));
        authority
            .retain_reply(
                &ClientRequest::AbortWrite { ticket },
                &ClientReply::WriteAborted { ticket },
            )
            .unwrap();
        assert!(!authority.owns_ticket(ticket));
    }
}

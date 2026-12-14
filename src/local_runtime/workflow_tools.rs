//! Management projection of the shared MCP tool catalog. Enumerating sources
//! never connects. A continuation reads only the snapshot named by its cursor.
use super::configuration::{
    UserConfigManager,
    settings::{SettingsError, SourceTarget},
};
use super::mcp_probe::{CancelOnDrop, McpProbeOutcome, ToolCatalogMode, ToolCatalogRead};
use super::probes::{ProbeState, await_owned};
use super::session_runtime_manager::{
    SessionExecutionScope, SessionRuntimeManager, SourceCatalogExecution,
};
use crate::runtime::resources::SourceScope;
use crate::runtime::workflow::WorkflowToolChoice;
use crate::runtime::{CancellationSignal, identity::McpServerId};
use crate::tools::mcp::catalog::McpServerDisplay;
use crate::tools::mcp::catalog_store::{self, CatalogKey};
use crate::tools::mcp::{McpNegotiatedCapabilities, McpServerBinding, McpTransportConfig};
use crate::tools::workspace::Workspace;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowToolSourceKind {
    Mcp,
    Python,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowToolSourceState {
    Pending,
    Listed,
    Unsupported,
    Invalid,
    PreparationFailed,
    ExecutionUnavailable,
    ConnectionFailed,
    ListFailed,
    TimedOut,
    Cancelled,
    SettlementFailed,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowToolSource {
    pub source_id: String,
    pub kind: WorkflowToolSourceKind,
    pub scope: SourceScope,
    pub state: WorkflowToolSourceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<McpServerDisplay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<McpNegotiatedCapabilities>,
    pub tools: Vec<WorkflowToolChoice>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowToolCatalog {
    pub sources: Vec<WorkflowToolSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<WorkflowToolCatalogCursor>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowToolCatalogCursor {
    pub offset: u32,
    pub version: u64,
    pub domain: String,
}

const MAX_CATALOG_PAGE_BYTES: usize = crate::tools::mcp::catalog::TOOL_PAGE_BYTES;
// Leave room for the JSON-RPC result tag, correlation and framing.
const MAX_CATALOG_ITEM_ENVELOPE: usize = crate::app_server::transport::MAX_MESSAGE_BYTES - 1024;

fn single(source: WorkflowToolSource) -> WorkflowToolCatalog {
    WorkflowToolCatalog {
        sources: vec![source],
        next: None,
    }
}

fn page(
    mut source: WorkflowToolSource,
    discovery: catalog_store::ToolWindow,
    domain: Option<String>,
    cursor: Option<&WorkflowToolCatalogCursor>,
) -> Result<WorkflowToolCatalog, SettingsError> {
    if cursor.is_some_and(|cursor| {
        domain.as_ref() != Some(&cursor.domain)
            || cursor.version != discovery.version
            || cursor.offset as usize != discovery.offset
            || discovery.offset == 0
            || discovery.offset >= discovery.total
    }) {
        return Err(SettingsError::CatalogExpired);
    }
    source.server = Some(discovery.server);
    source.capabilities = Some(discovery.capabilities);
    source.state = if discovery.capabilities.tools {
        WorkflowToolSourceState::Listed
    } else {
        WorkflowToolSourceState::Unsupported
    };
    let mut result = single(source);
    result.next = domain.map(|domain| WorkflowToolCatalogCursor {
        offset: u32::MAX,
        version: discovery.version,
        domain,
    });
    let mut bytes = serde_json::to_vec(&result)
        .expect("catalog envelope encodes")
        .len();
    let page_limit = if result.next.is_some() {
        MAX_CATALOG_PAGE_BYTES
    } else {
        MAX_CATALOG_ITEM_ENVELOPE
    };
    for tool in discovery.tools {
        let tools = &mut result.sources[0].tools;
        let entry = WorkflowToolChoice {
            name: tool.name,
            description: tool.description,
            title: tool.title,
            icons: tool.icons,
            input_schema: Arc::new(tool.input_schema),
            result: crate::runtime::workflow::tool::tool_result_declared(
                tool.output_schema.as_ref(),
            ),
        };
        let size = serde_json::to_vec(&entry)
            .expect("catalog entry encodes")
            .len()
            + usize::from(!tools.is_empty());
        if !tools.is_empty() && bytes + size > page_limit {
            break;
        }
        bytes += size;
        tools.push(entry);
    }
    let end = discovery.offset + result.sources[0].tools.len();
    if end == discovery.total {
        result.next = None;
    } else {
        let next = result
            .next
            .as_mut()
            .ok_or(SettingsError::CatalogItemTooLarge)?;
        next.offset = u32::try_from(end).map_err(|_| SettingsError::CatalogItemTooLarge)?;
    }
    if !rustx_bounded_file::json_fits(&result, MAX_CATALOG_ITEM_ENVELOPE) {
        return Err(SettingsError::CatalogItemTooLarge);
    }
    Ok(result)
}

enum Connect {
    Mcp(Box<McpServerBinding>),
    Plugin,
    Python(Box<crate::tools::python::PythonToolPackage>),
    Invalid,
}

struct Plan {
    source_id: String,
    kind: WorkflowToolSourceKind,
    scope: SourceScope,
    revision: String,
    connect: Connect,
}

impl Plan {
    fn source(&self, state: WorkflowToolSourceState) -> WorkflowToolSource {
        WorkflowToolSource {
            source_id: self.source_id.clone(),
            kind: self.kind,
            scope: self.scope,
            state,
            tools: Vec::new(),
            server: None,
            capabilities: None,
        }
    }
}

impl SessionRuntimeManager {
    /// Resolve the reading authority and list metadata on its independently
    /// settled observation owner. A dropped RPC cancels only its own work.
    pub(crate) async fn workflow_tool_catalog(
        &self,
        target: SourceTarget,
        execution: SourceCatalogExecution,
        query: ToolCatalogQuery,
        request_owner: impl Send + 'static,
    ) -> Result<WorkflowToolCatalog, SettingsError> {
        if query.source.is_none()
            && (query.expected_scope.is_some() || query.cursor.is_some() || query.refresh)
            || query.cursor.is_some() && query.refresh
        {
            return Err(SettingsError::Invalid);
        }
        let manager = self.clone();
        let cancellation = self.configuration.resource_io.child();
        let _cancel = CancelOnDrop(cancellation.clone());
        tokio::spawn(async move {
            let _request_owner = request_owner;
            let deadline =
                tokio::time::Instant::now() + crate::tools::deadline::DEFAULT_TOOL_HARD_DEADLINE;
            let capture_manager = manager.clone();
            let capture_target = target.clone();
            let (plans, workspace) = tokio::task::spawn_blocking(move || {
                let scope = execution
                    .scope(&capture_manager, capture_target.workspace())
                    .map_err(|_| SettingsError::ExecutionUnavailable)?;
                capture(&capture_manager.configuration, &capture_target, scope)
            })
            .await
            .map_err(join_error)??;
            let Some(source) = &query.source else {
                return Ok(WorkflowToolCatalog {
                    sources: plans
                        .iter()
                        .map(|plan| {
                            plan.source(if matches!(plan.connect, Connect::Invalid) {
                                WorkflowToolSourceState::Invalid
                            } else {
                                WorkflowToolSourceState::Pending
                            })
                        })
                        .collect(),
                    next: None,
                });
            };
            let plan = plans
                .into_iter()
                .find(|plan| plan.source_id == *source)
                .filter(|plan| query.expected_scope.is_none_or(|scope| plan.scope == scope))
                .ok_or(if query.cursor.is_some() {
                    SettingsError::CatalogExpired
                } else {
                    SettingsError::Invalid
                })?;
            manager
                .read_source_catalog(target, &query, plan, workspace, &cancellation, deadline)
                .await
        })
        .await
        .map_err(join_error)?
    }

    async fn read_source_catalog(
        &self,
        target: SourceTarget,
        query: &ToolCatalogQuery,
        plan: Plan,
        workspace: Workspace,
        cancellation: &CancellationSignal,
        deadline: tokio::time::Instant,
    ) -> Result<WorkflowToolCatalog, SettingsError> {
        let owner = &self.configuration;
        let id = McpServerId::new(&plan.source_id);
        let mut state = plan.source(WorkflowToolSourceState::Pending);
        let Plan {
            source_id,
            revision,
            connect,
            ..
        } = plan;
        let CatalogBinding {
            mut binding,
            workspace,
            python,
        } = match resolve_binding(owner, &target, &id, &revision, connect, workspace).await? {
            Ok(binding) => binding,
            Err(unavailable_state) => {
                state.state = unavailable_state;
                return unavailable(state, query.cursor.as_ref());
            }
        };
        if !matches!(binding.transport, McpTransportConfig::StreamableHttp { .. })
            && workspace.execution_scope().is_none()
        {
            state.state = WorkflowToolSourceState::ExecutionUnavailable;
            return unavailable(state, query.cursor.as_ref());
        }
        if let Some(scope) = workspace.execution_scope() {
            crate::tools::mcp::hydrate_client_credentials_with_scope_until(
                &id,
                &mut binding,
                scope,
                deadline.into_std(),
                cancellation,
            )
            .await;
        }
        let key = CatalogKey::for_source(owner.runtime_root(), &id, &binding, &workspace);
        let reading_scope =
            serde_json::to_vec(&(&target, state.scope, &revision)).expect("catalog scope encodes");
        let domain = key.map(|key| key.cursor_domain(&reading_scope));
        if let Some(cursor) = query.cursor.as_ref() {
            if domain.as_ref() != Some(&cursor.domain) {
                return Err(SettingsError::CatalogExpired);
            }
            let key = key.ok_or(SettingsError::CatalogExpired)?;
            let window = catalog_store::continuation(key, cursor.version, cursor.offset as usize)
                .await
                .map_err(SettingsError::Io)?
                .ok_or(SettingsError::CatalogExpired)?;
            return page(state, window, domain, Some(cursor));
        }
        let scope = workspace.execution_scope().cloned();
        let verify_scope = state.scope;
        let verify = || async move {
            let owner = owner.clone();
            tokio::task::spawn_blocking(move || {
                let (plans, _) = capture(&owner, &target, scope)?;
                if plans.iter().any(|current| {
                    current.source_id == source_id
                        && current.scope == verify_scope
                        && current.revision == revision
                        && !matches!(current.connect, Connect::Invalid)
                }) {
                    Ok(())
                } else {
                    Err(SettingsError::CatalogExpired)
                }
            })
            .await
            .map_err(join_error)?
        };
        let prepare = prepare_python(python, cancellation, deadline);
        let read = ToolCatalogRead {
            id: &id,
            binding: &binding,
            workspace: &workspace,
            key,
            mode: ToolCatalogMode::listing(query.refresh),
            cancellation,
            deadline,
            #[cfg(test)]
            close: None,
        };
        match self.mcp_probes.tool_catalog(read, prepare, verify).await? {
            Ok(window) => {
                let retained = key.is_some_and(|key| catalog_store::retained(key, window.version));
                page(state, window, domain.filter(|_| retained), None)
            }
            Err(outcome) => {
                state.state = probe_failure_state(&outcome);
                Ok(single(state))
            }
        }
    }
}

fn probe_failure_state(outcome: &McpProbeOutcome) -> WorkflowToolSourceState {
    use WorkflowToolSourceState as State;
    match outcome {
        McpProbeOutcome::ListFailed => State::ListFailed,
        McpProbeOutcome::TimedOut => State::TimedOut,
        McpProbeOutcome::Cancelled => State::Cancelled,
        McpProbeOutcome::SettlementFailed => State::SettlementFailed,
        McpProbeOutcome::PreparationFailed => State::PreparationFailed,
        _ => State::ConnectionFailed,
    }
}

struct CatalogBinding {
    binding: McpServerBinding,
    workspace: Workspace,
    python: Option<Box<crate::tools::python::PythonToolPackage>>,
}

async fn resolve_binding(
    owner: &UserConfigManager,
    target: &SourceTarget,
    id: &McpServerId,
    revision: &str,
    connect: Connect,
    workspace: Workspace,
) -> Result<Result<CatalogBinding, WorkflowToolSourceState>, SettingsError> {
    use WorkflowToolSourceState as State;
    let (binding, workspace, python) = match connect {
        Connect::Invalid => return Ok(Err(State::Invalid)),
        Connect::Mcp(binding) => (*binding, workspace, None),
        Connect::Python(package) => {
            let Some(binding) = package.client_binding() else {
                return Ok(Err(State::ExecutionUnavailable));
            };
            (binding, workspace, Some(package))
        }
        Connect::Plugin => {
            let owner = owner.clone();
            let target = target.clone();
            let id = id.clone();
            let revision = revision.to_owned();
            let execution = workspace.execution_scope().cloned();
            let plugin = tokio::task::spawn_blocking(move || {
                let bound = execution.clone().filter(|_| target.workspace().is_some());
                super::mcp_probe::capture_plugin(
                    &owner,
                    &target,
                    &id,
                    &revision,
                    execution.as_ref(),
                    bound,
                )
            })
            .await
            .map_err(join_error)?;
            match plugin {
                Ok((binding, workspace)) => (binding, workspace, None),
                Err(SettingsError::ExecutionUnavailable) => {
                    return Ok(Err(State::ExecutionUnavailable));
                }
                Err(error) => return Err(error),
            }
        }
    };
    Ok(Ok(CatalogBinding {
        binding,
        workspace,
        python,
    }))
}

async fn prepare_python(
    python: Option<Box<crate::tools::python::PythonToolPackage>>,
    cancellation: &CancellationSignal,
    deadline: tokio::time::Instant,
) -> Result<(), McpProbeOutcome> {
    if let Some(python) = python {
        let (status, result) = Box::pin(await_owned(
            async {
                python
                    .prepare_on_client(cancellation)
                    .await
                    .unwrap_or_else(|| Err("Client source is unavailable".into()))
            },
            cancellation,
            tokio::time::sleep_until(deadline),
        ))
        .await;
        if result.is_err() {
            return Err(match status {
                ProbeState::Cancelled => McpProbeOutcome::Cancelled,
                ProbeState::TimedOut => McpProbeOutcome::TimedOut,
                _ => McpProbeOutcome::PreparationFailed,
            });
        }
    }
    Ok(())
}

pub(crate) struct ToolCatalogQuery {
    pub source: Option<String>,
    pub cursor: Option<WorkflowToolCatalogCursor>,
    pub expected_scope: Option<SourceScope>,
    pub refresh: bool,
}

fn join_error(error: tokio::task::JoinError) -> SettingsError {
    SettingsError::Io(std::io::Error::other(error))
}

fn unavailable(
    source: WorkflowToolSource,
    cursor: Option<&WorkflowToolCatalogCursor>,
) -> Result<WorkflowToolCatalog, SettingsError> {
    if cursor.is_some() {
        Err(SettingsError::CatalogExpired)
    } else {
        Ok(single(source))
    }
}

/// Resolve the effective definition before any lookup, in source identity order.
fn capture(
    owner: &UserConfigManager,
    target: &SourceTarget,
    scope: Option<SessionExecutionScope>,
) -> Result<(Vec<Plan>, Workspace), SettingsError> {
    let endpoint = scope
        .as_ref()
        .map(SessionExecutionScope::endpoint)
        .transpose()
        .map_err(|error| SettingsError::Io(std::io::Error::other(error)))?;
    let user_root = owner.resource_root(&SourceTarget::User);
    let directory = target.workspace();
    if let Some(endpoint) = &endpoint {
        if directory
            .is_some_and(|directory| directory.as_os_str() != endpoint.workspace().as_os_str())
        {
            return Err(SettingsError::Invalid);
        }
    } else {
        target.validate()?;
    }
    let mcp = match &endpoint {
        Some(endpoint) => {
            let document = match directory {
                Some(_) => super::configuration::capture::read_bound_mcp(endpoint)
                    .map_err(|_| SettingsError::ExecutionUnavailable)?,
                None => None,
            };
            super::mcp_resources::load_with_workspace(Some(&user_root), directory, |_| Ok(document))
        }
        None => super::mcp_resources::load(&user_root, directory),
    };
    let mut plans = mcp_plans(&mcp);
    let (_, plugins) = owner.configured_plugin_components(target, endpoint.as_deref())?;
    for plugin in plugins.enabled() {
        let scope = match plugin.provenance.reference.source.scope {
            rustx_types::plugins::PluginSourceScope::User => SourceScope::User,
            rustx_types::plugins::PluginSourceScope::Workspace => SourceScope::Workspace,
        };
        for server in &plugin.descriptor.servers {
            let source = crate::tools::mcp::plugin_registration(
                &plugin.provenance.reference.name,
                &server.raw_server,
            );
            plans.push(Plan {
                source_id: source.to_string(),
                kind: WorkflowToolSourceKind::Mcp,
                scope,
                revision: super::plugin_management::plugin_probe_revision(
                    &plugin.provenance,
                    &server.raw_server,
                ),
                connect: Connect::Plugin,
            });
        }
    }
    let python = match &endpoint {
        Some(endpoint) => super::managed_python_resources::discover_bound_for(
            endpoint,
            directory.is_some(),
            &owner.resource_io,
        ),
        None => super::managed_python_resources::discover_controlled(
            directory,
            &user_root,
            &owner.resource_io,
        ),
    }
    .map_err(|error| SettingsError::Io(std::io::Error::other(error)))?;
    for (source, package) in python.packages() {
        plans.push(Plan {
            source_id: source.to_string(),
            kind: WorkflowToolSourceKind::Python,
            scope: python
                .locations
                .get(source)
                .map_or(SourceScope::User, |location| location.scope),
            revision: package.as_ref().map_or_else(
                |_| String::new(),
                |package| package.source_digest().to_owned(),
            ),
            connect: package.as_ref().map_or(Connect::Invalid, |package| {
                Connect::Python(Box::new(package.clone()))
            }),
        });
    }
    plans.sort_by(|left, right| left.source_id.cmp(&right.source_id));
    let workspace = match (endpoint, scope) {
        (Some(endpoint), Some(scope)) => Workspace::for_session(endpoint.workspace(), scope),
        _ => Workspace::new(directory.unwrap_or(&owner.sources.home_directory)),
    }
    .map_err(|_| SettingsError::Invalid)?;
    Ok((plans, workspace))
}

fn mcp_plans(mcp: &super::mcp_resources::McpCatalog) -> Vec<Plan> {
    let credentials = crate::credentials::CredentialSnapshot::capture();
    mcp.definitions
        .iter()
        .map(|(id, definition)| {
            let location = mcp.locations.get(id);
            let scope = location.map_or(SourceScope::User, |location| location.scope);
            let binding = definition
                .as_ref()
                .ok()
                .and_then(|definition| mcp_binding(id, definition, scope, &credentials));
            Plan {
                source_id: id.to_string(),
                kind: WorkflowToolSourceKind::Mcp,
                scope,
                revision: location
                    .and_then(|location| mcp.revisions.get(&location.path))
                    .cloned()
                    .unwrap_or_default(),
                connect: binding
                    .map_or(Connect::Invalid, |binding| Connect::Mcp(Box::new(binding))),
            }
        })
        .collect()
}

fn mcp_binding(
    id: &McpServerId,
    definition: &super::authoring::McpAuthoring,
    scope: SourceScope,
    host_credentials: &crate::credentials::CredentialSnapshot,
) -> Option<McpServerBinding> {
    let mut definition = definition.clone().resolve();
    if scope == SourceScope::Workspace {
        definition.client_owned = true;
        definition.workspace_source = true;
    }
    let mut binding =
        super::config::resolve_mcp_bindings(&BTreeMap::from([(id.clone(), definition)]))
            .ok()?
            .remove(id)?;
    if !binding.credentials.client_owned {
        binding.credentials.capture(host_credentials.clone());
    }
    Some(binding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::mcp::catalog_store::McpCatalogSnapshot;
    use crate::tools::mcp::{CanonicalMcpTool, McpDiscoveryOutcome};

    fn large_catalog() -> Arc<McpCatalogSnapshot> {
        let discovery = McpDiscoveryOutcome {
            instructions: None,
            capabilities: McpNegotiatedCapabilities {
                tools: true,
                resources: false,
            },
            server: McpServerDisplay {
                name: "fixture".into(),
                ..Default::default()
            },
            tools: (0..48)
                .map(|index| CanonicalMcpTool {
                    name: format!("tool_{index:03}"),
                    description: "Quoted \"description\" and Unicode 界\n".repeat(300),
                    title: Some(format!("Tool {index}")),
                    icons: Vec::new(),
                    input_schema: serde_json::json!({"type": "object"}),
                    output_schema: None,
                })
                .collect(),
        };
        McpCatalogSnapshot::new(Arc::new(discovery))
    }

    fn source() -> WorkflowToolSource {
        WorkflowToolSource {
            source_id: "fixture".into(),
            kind: WorkflowToolSourceKind::Mcp,
            scope: SourceScope::User,
            state: WorkflowToolSourceState::Pending,
            server: None,
            capabilities: None,
            tools: Vec::new(),
        }
    }

    #[test]
    fn catalog_continuation_reads_one_byte_bounded_snapshot() {
        let snapshot = large_catalog();
        let mut cursor: Option<WorkflowToolCatalogCursor> = None;
        let mut names = Vec::new();
        let mut pages = 0;
        loop {
            let offset = cursor.as_ref().map_or(0, |cursor| cursor.offset as usize);
            let catalog = page(
                source(),
                snapshot.window(offset, MAX_CATALOG_PAGE_BYTES),
                Some("scope".into()),
                cursor.as_ref(),
            )
            .unwrap();
            assert!(serde_json::to_vec(&catalog).unwrap().len() <= MAX_CATALOG_PAGE_BYTES);
            assert_eq!(catalog.sources[0].server.as_ref().unwrap().name, "fixture");
            names.extend(
                catalog
                    .sources
                    .into_iter()
                    .flat_map(|source| source.tools)
                    .map(|tool| tool.name),
            );
            pages += 1;
            cursor = catalog.next;
            if cursor.is_none() {
                break;
            }
        }
        assert!(pages > 1);
        assert_eq!(
            names,
            snapshot
                .discovery
                .tools
                .iter()
                .map(|tool| tool.name.clone())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn catalog_continuation_refuses_different_scope_version_and_offset() {
        let snapshot = large_catalog();
        let replacement = large_catalog();
        let cursor = page(
            source(),
            snapshot.window(0, MAX_CATALOG_PAGE_BYTES),
            Some("scope".into()),
            None,
        )
        .unwrap()
        .next
        .unwrap();
        for (snapshot, domain, offset) in [
            (&replacement, "scope", cursor.offset),
            (&snapshot, "different", cursor.offset),
            (&snapshot, "scope", 0),
            (&snapshot, "scope", u32::MAX),
        ] {
            let cursor = WorkflowToolCatalogCursor {
                offset,
                ..cursor.clone()
            };
            assert!(matches!(
                page(
                    source(),
                    snapshot.window(
                        (offset as usize).min(snapshot.discovery.tools.len()),
                        MAX_CATALOG_PAGE_BYTES
                    ),
                    Some(domain.into()),
                    Some(&cursor)
                ),
                Err(SettingsError::CatalogExpired)
            ));
        }
        let one_off = page(
            source(),
            snapshot.window(0, MAX_CATALOG_ITEM_ENVELOPE),
            None,
            None,
        )
        .unwrap();
        assert!(one_off.next.is_none());
        assert_eq!(
            one_off.sources[0].tools.len(),
            snapshot.discovery.tools.len()
        );
    }
}

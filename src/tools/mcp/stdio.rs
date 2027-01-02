use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rmcp::{
    model::{ClientJsonRpcMessage, ServerJsonRpcMessage},
    service::RoleClient,
    transport::{Transport, async_rw::JsonRpcMessageCodec},
};
use rustx_execution_protocol::{
    MAX_RAW_CHUNK_BYTES,
    mcp::{Failure, Launch, MAX_RECORD_BYTES, MAX_SEND_BYTES, Reply, Request, StartupStderr},
};
use tokio::sync::mpsc;
use tokio_util::{bytes::BytesMut, codec::Decoder as _};

use {
    crate::local_runtime::session_runtime_manager::{SessionExecutionScope, StdioMcpBinding},
    rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation},
    rustx_transcript::runtime::types::CancellationReason,
};

use super::framing::ProtocolViolationRecorder;
use super::{McpError, McpServerBinding, McpTransportConfig};

const POLL: Duration = Duration::from_millis(25);
const MAX_IDLE_POLL: Duration = Duration::from_millis(250);
const EXCHANGE: Duration = Duration::from_secs(5);
const STARTUP: Duration = Duration::from_secs(22);
const SHUTDOWN: Duration = Duration::from_secs(5);

pub(super) struct Session {
    binding: StdioMcpBinding,
    closed: AtomicBool,
    violation: Arc<ProtocolViolationRecorder>,
}

pub(super) struct PeerTransport {
    owner: Arc<Session>,
    stop: CancellationSignal,
    receive: mpsc::Receiver<ServerJsonRpcMessage>,
    pump: Option<tokio::task::JoinHandle<()>>,
}

fn python_launch(root: rustx_execution_protocol::mcp::McpLaunchRoot) -> Launch {
    Launch {
        program: PathBuf::new(),
        args: Vec::new(),
        cwd: PathBuf::new(),
        environment: BTreeMap::new(),
        root,
    }
}

pub(crate) fn launch_spec(
    binding: &McpServerBinding,
    server: &crate::runtime::identity::McpServerId,
    workspace: &Path,
) -> Result<Option<Launch>, McpError> {
    if let McpTransportConfig::ManagedPython { source } = &binding.transport {
        if !server
            .as_str()
            .starts_with(crate::tools::python::MANAGED_MCP_NAMESPACE)
        {
            return Err(McpError::Configuration(
                "managed stdio must have an admitted Python source".into(),
            ));
        }
        return Ok(Some(python_launch(
            rustx_execution_protocol::mcp::McpLaunchRoot::ManagedPython(Box::new(
                source.key.clone(),
            )),
        )));
    }
    if matches!(binding.transport, McpTransportConfig::PluginPython) {
        let origin = binding
            .plugin
            .as_ref()
            .ok_or_else(|| McpError::Configuration("Missing Python plugin origin".into()))?;
        if server
            != &super::plugin_registration(&origin.provenance.reference.name, &origin.raw_server)
            || rustx_declarations::tools::python::validate_identifier(&origin.raw_server).is_err()
        {
            return Err(McpError::Configuration(
                "Invalid Python plugin registration".into(),
            ));
        }
        let plugin = origin.reference.clone().ok_or_else(|| {
            McpError::Configuration(
                "Python plugin requires a retained package on the Execution Client".into(),
            )
        })?;
        return Ok(Some(python_launch(
            rustx_execution_protocol::mcp::McpLaunchRoot::PluginPython {
                plugin: Box::new(plugin),
                name: origin.raw_server.clone(),
            },
        )));
    }
    let McpTransportConfig::Stdio {
        program,
        args,
        cwd,
        environment,
    } = &binding.transport
    else {
        return Ok(None);
    };
    if program.trim().is_empty() {
        return Err(McpError::Configuration(
            "stdio program must be non-empty".into(),
        ));
    }
    if !binding.credentials.client_owned && !binding.credentials.environment.is_empty() {
        return Err(McpError::Configuration(
            "Host credentials cannot be sent to a Client stdio MCP process".into(),
        ));
    }
    let root = match &binding.plugin {
        Some(plugin) => rustx_execution_protocol::mcp::McpLaunchRoot::Plugin(Box::new(
            plugin.reference.clone().ok_or_else(|| {
                McpError::Configuration(
                    "Plugin stdio requires a retained package on the Execution Client".into(),
                )
            })?,
        )),
        None => rustx_execution_protocol::mcp::McpLaunchRoot::Workspace,
    };
    let cwd = if binding.plugin.is_some() {
        cwd.clone().unwrap_or_default()
    } else {
        client_relative_cwd(workspace, cwd.as_deref())?
    };
    let credentials = binding
        .credentials
        .resolve()
        .map_err(McpError::Configuration)?;
    let mut explicit_environment = std::collections::BTreeMap::from([(
        "PATH".to_owned(),
        "/usr/local/bin:/usr/bin:/bin".to_owned(),
    )]);
    explicit_environment.extend(environment.clone());
    explicit_environment.extend(
        credentials
            .environment
            .iter()
            .map(|(key, value)| (key.clone(), value.expose().to_owned())),
    );
    Ok(Some(Launch {
        program: program.into(),
        args: args.clone(),
        cwd,
        environment: explicit_environment,
        root,
    }))
}

fn client_relative_cwd(
    workspace: &Path,
    cwd: Option<&Path>,
) -> Result<std::path::PathBuf, McpError> {
    let cwd = cwd.unwrap_or(Path::new(""));
    if cwd == workspace || cwd == Path::new(".") {
        return Ok(std::path::PathBuf::new());
    }
    let relative = if cwd.is_absolute() {
        cwd.strip_prefix(workspace).map_err(|_| {
            McpError::Configuration("stdio cwd must be in the authorized Client Workspace".into())
        })?
    } else {
        cwd
    };
    if relative
        .components()
        .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(McpError::Configuration(
            "stdio cwd is not a normalized Client path".into(),
        ));
    }
    Ok(relative.to_path_buf())
}

impl Session {
    pub(super) async fn open(
        scope: &SessionExecutionScope,
        workspace: &Path,
        source_id: &str,
        launch: Launch,
        cancellation: &CancellationSignal,
        violation: Arc<ProtocolViolationRecorder>,
        credentials: &crate::credentials::SourceCredentials,
    ) -> Result<(Arc<Self>, PeerTransport), McpError> {
        let binding = scope
            .bind_stdio_mcp(workspace)
            .map_err(|error| McpError::Discovery(error.to_string()))?;
        let owner = Arc::new(Self {
            binding,
            closed: AtomicBool::new(false),
            violation,
        });
        let admitted = owner
            .await_admission(source_id, launch, cancellation, credentials)
            .await;
        match admitted {
            Ok(()) => {
                let transport = PeerTransport::new(owner.clone());
                Ok((owner, transport))
            }
            Err(error) => match owner.close().await {
                Ok(()) => Err(error),
                Err(settlement) => Err(McpError::PhysicalSettlement(format!(
                    "{error}; {settlement}"
                ))),
            },
        }
    }

    async fn await_admission(
        &self,
        source_id: &str,
        launch: Launch,
        signal: &CancellationSignal,
        credentials: &crate::credentials::SourceCredentials,
    ) -> Result<(), McpError> {
        let cancellation = cancellation(signal.clone());
        let deadline = Instant::now()
            + if matches!(
                launch.root,
                rustx_execution_protocol::mcp::McpLaunchRoot::PluginPython { .. }
            ) {
                Duration::from_mins(22)
            } else {
                STARTUP
            };
        let command = credentials.redact(&launch.program.to_string_lossy());
        let plugin = matches!(
            launch.root,
            rustx_execution_protocol::mcp::McpLaunchRoot::Plugin(_)
                | rustx_execution_protocol::mcp::McpLaunchRoot::PluginPython { .. }
        );
        let mut request = Request::Open {
            key: self.binding.key.clone(),
            source_id: source_id.to_owned(),
            launch,
        };
        loop {
            let reply = self
                .binding
                .exchange(
                    request,
                    deadline.min(Instant::now() + EXCHANGE),
                    &cancellation,
                )
                .await
                .map_err(|error| McpError::Discovery(error.to_string()))?;
            match reply {
                Reply::Ready => return Ok(()),
                Reply::Opening => (),
                Reply::StartupFailed { failure, stderr } => {
                    let error = self.admission_error(failure, &command, plugin);
                    return Err(append_startup_stderr(error, &stderr, credentials));
                }
                Reply::Failed(failure) => {
                    return Err(self.admission_error(failure, &command, plugin));
                }
                _ => {
                    return Err(McpError::Discovery(
                        "Client stdio MCP closed during admission".into(),
                    ));
                }
            }
            if !pause(signal, deadline, POLL).await {
                return Err(McpError::Discovery(
                    "Client stdio MCP did not admit before cancellation or deadline".into(),
                ));
            }
            request = Request::State {
                key: self.binding.key.clone(),
            };
        }
    }

    fn admission_error(&self, failure: Failure, command: &str, plugin: bool) -> McpError {
        match failure {
            Failure::Spawn if !command.is_empty() => {
                let mut message = format!(
                    "The Execution Client could not start {command:?}. Ensure the command and its interpreter are installed and executable on the Execution Client."
                );
                if plugin {
                    message.push_str(" Package-relative commands must resolve inside the plugin.");
                }
                McpError::Discovery(message)
            }
            Failure::InvalidRecord => {
                self.violation.record_client_rejection();
                McpError::ProtocolViolation(
                    "Client stdio MCP rejected a malformed or oversized record".into(),
                )
            }
            _ => McpError::Discovery(format!("Client stdio MCP admission failed ({failure:?})")),
        }
    }

    pub(super) async fn close_for_startup_failure(
        &self,
        command: &str,
        plugin: bool,
        credentials: &crate::credentials::SourceCredentials,
        error: McpError,
    ) -> McpError {
        match self.close_reply(true).await {
            Ok(Some(Reply::StartupFailed { failure, stderr })) => {
                let base = match failure {
                    Failure::Spawn | Failure::InvalidRecord => {
                        self.admission_error(failure, command, plugin)
                    }
                    _ => error,
                };
                append_startup_stderr(base, &stderr, credentials)
            }
            Ok(Some(Reply::Closed {
                stderr: Some(stderr),
            })) => append_startup_stderr(error, &stderr, credentials),
            Ok(Some(Reply::Failed(failure @ (Failure::Spawn | Failure::InvalidRecord)))) => {
                self.admission_error(failure, command, plugin)
            }
            Ok(_) => error,
            Err(settlement) => McpError::PhysicalSettlement(format!("{error}; {settlement}")),
        }
    }

    pub(super) async fn close(&self) -> Result<(), McpError> {
        self.close_reply(false).await.map(|_| ())
    }

    async fn close_reply(&self, capture_stderr: bool) -> Result<Option<Reply>, McpError> {
        if self.closed.load(Ordering::Acquire) {
            return Ok(None);
        }
        if self.binding.seal_unused() {
            self.closed.store(true, Ordering::Release);
            return Ok(None);
        }
        let signal = CancellationSignal::new();
        let cancellation = cancellation(signal.clone());
        let deadline = Instant::now() + SHUTDOWN;
        let result = loop {
            let reply = self
                .binding
                .exchange(
                    Request::Close {
                        key: self.binding.key.clone(),
                        capture_stderr,
                    },
                    deadline,
                    &cancellation,
                )
                .await;
            match reply {
                Ok(reply) if reply.proves_close() => break Ok(Some(reply)),
                Ok(Reply::Closing) if pause(&signal, deadline, POLL).await => (),
                _ => break self.binding.settle_binding().await.map(|()| None),
            }
        };
        let reply = result.map_err(|error| McpError::PhysicalSettlement(error.to_string()))?;
        self.closed.store(true, Ordering::Release);
        Ok(reply)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.closed.load(Ordering::Acquire) && !self.binding.seal_unused() {
            self.binding.abandon();
        }
    }
}

impl PeerTransport {
    fn new(owner: Arc<Session>) -> Self {
        let stop = CancellationSignal::new();
        let reader = owner.clone();
        let signal = stop.clone();
        let (deliver, receive) = mpsc::channel(1);
        let pump = tokio::spawn(async move {
            reader.read_messages(deliver, signal).await;
        });
        Self {
            owner,
            stop,
            receive,
            pump: Some(pump),
        }
    }
}

impl Drop for PeerTransport {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Transport<RoleClient> for PeerTransport {
    type Error = io::Error;

    fn send(
        &mut self,
        message: ClientJsonRpcMessage,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let owner = self.owner.clone();
        let stop = self.stop.clone();
        async move {
            let bytes = serde_json::to_vec(&message).map_err(io::Error::other)?;
            if bytes.len() > MAX_SEND_BYTES {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            let request = Request::Send {
                key: owner.binding.key.clone(),
                data_base64: STANDARD.encode(bytes),
            };
            let reply = owner
                .binding
                .exchange(request, Instant::now() + EXCHANGE, &cancellation(stop))
                .await?;
            match reply {
                Reply::Queued => Ok(()),
                Reply::Failed(Failure::Capacity) => Err(io::ErrorKind::WouldBlock.into()),
                _ => Err(io::ErrorKind::NotConnected.into()),
            }
        }
    }

    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        self.receive.recv().await
    }

    async fn close(&mut self) -> io::Result<()> {
        self.stop.cancel();
        if let Some(pump) = self.pump.take() {
            pump.await.map_err(io::Error::other)?;
        }
        Ok(())
    }
}

impl Session {
    async fn read_messages(
        &self,
        deliver: mpsc::Sender<ServerJsonRpcMessage>,
        stop: CancellationSignal,
    ) {
        let cancellation = cancellation(stop.clone());
        let mut sequence = 1_u64;
        let mut data = Vec::new();
        let mut idle = POLL;
        loop {
            use crate::local_runtime::session_runtime_manager::ReceiveExchange;
            let reply = self
                .binding
                .receive(
                    sequence,
                    data.len() as u64,
                    Instant::now() + EXCHANGE,
                    &cancellation,
                )
                .await;
            match reply {
                ReceiveExchange::Reply(Reply::Page {
                    data_base64, last, ..
                }) => {
                    let Ok(bytes) = decode(&data_base64, MAX_RAW_CHUNK_BYTES) else {
                        self.violation.record_client_rejection();
                        return;
                    };
                    if bytes.is_empty() || data.len() + bytes.len() > MAX_RECORD_BYTES {
                        self.violation.record_client_rejection();
                        return;
                    }
                    data.extend(bytes);
                    idle = POLL;
                    if last {
                        let mut codec = JsonRpcMessageCodec::<ServerJsonRpcMessage>::new();
                        let mut frame = BytesMut::from(data.as_slice());
                        frame.extend_from_slice(b"\n");
                        data.clear();
                        let message = match codec.decode(&mut frame) {
                            Ok(Some(message)) => message,
                            Ok(None) => {
                                let Some(next) = sequence.checked_add(1) else {
                                    return;
                                };
                                sequence = next;
                                continue;
                            }
                            Err(_) => {
                                self.violation.record_client_rejection();
                                return;
                            }
                        };
                        let sent = tokio::select! {
                            biased;
                            () = stop.cancelled() => return,
                            sent = deliver.send(message) => sent,
                        };
                        if sent.is_err() {
                            return;
                        }
                        let Some(next) = sequence.checked_add(1) else {
                            return;
                        };
                        sequence = next;
                    }
                }
                ReceiveExchange::Reply(Reply::Pending) | ReceiveExchange::Deferred => {
                    tokio::select! {
                        biased;
                        () = stop.cancelled() => return,
                        () = tokio::time::sleep(idle) => (),
                    }
                    idle = idle.saturating_mul(2).min(MAX_IDLE_POLL);
                }
                ReceiveExchange::Reply(Reply::Failed(Failure::InvalidRecord)) => {
                    self.violation.record_client_rejection();
                    return;
                }
                ReceiveExchange::Failed(error) => {
                    tracing::debug!(%error, "stdio MCP receive ended");
                    return;
                }
                ReceiveExchange::Reply(_) => return,
            }
        }
    }
}

async fn pause(signal: &CancellationSignal, deadline: Instant, interval: Duration) -> bool {
    tokio::select! {
        biased;
        () = signal.cancelled() => false,
        () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline.min(Instant::now() + interval))) => Instant::now() < deadline,
    }
}

fn decode(encoded: &str, limit: usize) -> io::Result<Vec<u8>> {
    if encoded.len() > limit.div_ceil(3) * 4 {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let bytes = STANDARD.decode(encoded).map_err(io::Error::other)?;
    if bytes.len() > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

fn append_startup_stderr(
    error: McpError,
    stderr: &StartupStderr,
    credentials: &crate::credentials::SourceCredentials,
) -> McpError {
    let preview = match stderr {
        StartupStderr::Complete { text } => credentials.redact(text),
        StartupStderr::Incomplete => "<incomplete stderr capture omitted>".into(),
    };
    super::connect::append_server_stderr(error, preview.trim())
}

fn cancellation(signal: CancellationSignal) -> ExecutionCancellation {
    ExecutionCancellation::detached(signal, CancellationReason::UserRequested)
}

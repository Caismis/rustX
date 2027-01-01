//! Construction of one MCP transport generation.
//!
//! [`OwnedConnect`] carries the connection owner's cancellation signal;
//! `connect_admitted` builds the stdio or Streamable HTTP transport, runs
//! the revision-negotiating handshake through the single construction seam
//! ([`start_client_service`]), validates the negotiated revision and
//! capabilities, and installs exactly one revision-appropriate invalidation
//! mechanism. Every failure after physical process ownership began awaits
//! the same settlement proof drain uses ([`settle_connect_failure`]).

#[cfg(any(test, feature = "test-support"))]
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rmcp::ClientServiceExt;
use rmcp::model::ProtocolVersion;
use rmcp::service::{RoleClient, RunningService};

use crate::mcp_oauth::McpAuth;
use crate::runtime::identity::McpServerId;
use crate::tools::workspace::Workspace;
#[cfg(any(test, feature = "test-support"))]
use rustx_process_supervisor::interactive_process::InteractiveProcessSpec;
use rustx_process_supervisor::interactive_process::SupervisedInteractiveProcess;
use rustx_transcript::runtime::cancellation::CancellationSignal;

use super::handler::McpClientHandler;
use super::invalidation::McpInvalidationState;
use super::runtime::{McpServerRuntime, protocol_violation_error};
#[cfg(test)]
use super::test_sync;
use super::{
    McpError, McpServerBinding, McpTransportConfig, bound_error, dispatch, framing,
    handshake_lifecycle, streamable_http, supported_protocol_versions, uses_inline_lifecycle,
};

/// One conversation-owned MCP connection request (Issue #12, M9c).
///
/// It carries the **ownership** cancellation signal of the connection, which
/// is deliberately separate from the lifetime of whichever future awaits the
/// result: waiter lifetime is not ownership lifetime.
pub(crate) struct OwnedConnect<'a> {
    server_id: &'a McpServerId,
    binding: &'a McpServerBinding,
    workspace: &'a Workspace,
    invalidation: Arc<McpInvalidationState>,
    catalog_publication: Option<super::catalog_store::CatalogPublication>,
    cancellation: CancellationSignal,
    #[cfg(any(test, feature = "test-support"))]
    fixture_stdio: bool,
    #[cfg(test)]
    ownership_pause: Option<Arc<test_sync::ConnectOwnershipPause>>,
}

impl<'a> OwnedConnect<'a> {
    pub(crate) fn with_catalog_publication(
        mut self,
        publication: Option<super::catalog_store::CatalogPublication>,
    ) -> Self {
        self.catalog_publication = publication;
        self
    }
    pub(crate) fn new(
        server_id: &'a McpServerId,
        binding: &'a McpServerBinding,
        workspace: &'a Workspace,
        invalidation: Arc<McpInvalidationState>,
        cancellation: CancellationSignal,
    ) -> Self {
        Self {
            server_id,
            binding,
            workspace,
            invalidation,
            catalog_publication: None,
            cancellation,
            #[cfg(any(test, feature = "test-support"))]
            fixture_stdio: cfg!(test),
            #[cfg(test)]
            ownership_pause: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_ownership_pause(
        mut self,
        pause: Option<Arc<test_sync::ConnectOwnershipPause>>,
    ) -> Self {
        self.ownership_pause = pause;
        self
    }
}

/// Hydrates Session-bound Client environment grants only when a service is actually
/// prepared or connected. Unselected Workspace HTTP services never contact the Client.
///
/// Returns `false` if `cancellation` fired before or while waiting for the Client reply.
pub(crate) async fn hydrate_client_credentials(
    server_id: &McpServerId,
    binding: &mut McpServerBinding,
    workspace: &Workspace,
    cancellation: &CancellationSignal,
) -> bool {
    let Some(scope) = workspace.execution_scope() else {
        return !cancellation.is_cancelled();
    };
    let deadline = Instant::now()
        + crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint::MCP_ENVIRONMENT_BUDGET;
    hydrate_client_credentials_with_scope_until(server_id, binding, scope, deadline, cancellation)
        .await
}

/// Hydrates Session-bound Client environment grants using an explicit
/// [`SessionExecutionScope`] under a shared `deadline` and `cancellation` signal.
///
/// Returns `false` if `cancellation` fired before or during the RPC.
/// A dispatched exchange still consumes its reply if the caller stops waiting.
pub(crate) async fn hydrate_client_credentials_with_scope_until(
    server_id: &McpServerId,
    binding: &mut McpServerBinding,
    scope: &crate::local_runtime::session_runtime_manager::SessionExecutionScope,
    deadline: Instant,
    cancellation: &CancellationSignal,
) -> bool {
    if cancellation.is_cancelled() {
        return false;
    }
    if binding.plugin.is_some() || !binding.credentials.needs_client_hydration() {
        return true;
    }
    let McpTransportConfig::StreamableHttp { endpoint: url, .. } = &binding.transport else {
        return true;
    };
    let Ok(endpoint) = scope.endpoint() else {
        return true;
    };
    let Ok(parsed) = url::Url::parse(url) else {
        return true;
    };
    let request = rustx_execution_protocol::mcp_environment::Request {
        service: server_id.to_string(),
        origin: parsed.origin().ascii_serialization(),
        names: binding.credentials.client_environment_names(),
    };
    if request.names.is_empty() {
        return true;
    }
    if Instant::now() >= deadline {
        binding.credentials.mark_client_hydrated();
        return true;
    }
    let worker_cancel = cancellation.clone();
    let mut task = tokio::task::spawn_blocking(move || {
        endpoint.mcp_environment_by(&request, deadline, &worker_cancel)
    });
    let hydration = tokio::select! {
        biased;
        () = cancellation.cancelled() => {
            task.abort();
            return false;
        }
        () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
            task.abort();
            binding.credentials.mark_client_hydrated();
            return true;
        }
        result = &mut task => result,
    };
    binding.credentials.mark_client_hydrated();
    if let Ok(Ok(values)) = hydration {
        binding
            .credentials
            .capture(crate::credentials::CredentialSnapshot::new(values));
    }
    true
}

impl McpServerRuntime {
    /// Connects a protocol fixture without constructing a Session binding.
    ///
    /// `server_id` is the authoritative identity of the binding; the binding
    /// itself carries none.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProtocolCompatibility`] when no revision is shared
    /// with the peer, and another variant when transport construction,
    /// discovery, capability validation, or subscription setup fails.
    ///
    /// # Panics
    ///
    /// Panics only if the connection's invalidation sink is installed twice,
    /// which the single-install control flow below makes impossible.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub async fn connect_fixture(
        server_id: &McpServerId,
        binding: &McpServerBinding,
        workspace: &Workspace,
        invalidation: Arc<McpInvalidationState>,
    ) -> Result<Arc<Self>, McpError> {
        let request = OwnedConnect::new(
            server_id,
            binding,
            workspace,
            invalidation,
            CancellationSignal::new(),
        );
        Self::connect_owned(OwnedConnect {
            fixture_stdio: true,
            ..request
        })
        .await
    }

    /// Connects one configured server under an explicit **ownership**
    /// cancellation signal (Issue #12, M9c).
    ///
    /// The signal cancels the connection *owner*, not merely the caller's
    /// future: once a stdio process has been spawned, cancellation drives
    /// that process to its physical settlement proof before this returns.
    /// Dropping the returned future is therefore never how a conversation
    /// stops an MCP connection — the owning capability coordinator cancels
    /// it and awaits the owner instead.
    ///
    /// # Errors
    ///
    /// Returns an admission, transport, or physical-settlement failure.
    #[allow(clippy::too_many_lines)]
    pub(crate) async fn connect_owned(request: OwnedConnect<'_>) -> Result<Arc<Self>, McpError> {
        #[cfg(test)]
        rustx_transcript::static_effects::observe(
            rustx_transcript::static_effects::Effect::Connect,
        );
        if request.binding.paused {
            return Err(McpError::Configuration("MCP service paused".into()));
        }
        let mut binding = request.binding.clone();
        if !hydrate_client_credentials(
            request.server_id,
            &mut binding,
            request.workspace,
            &request.cancellation,
        )
        .await
        {
            return Err(cancelled_before_ownership());
        }
        let binding = binding.with_connection_redactions(request.server_id);
        let request = OwnedConnect {
            binding: &binding,
            ..request
        };
        Self::connect_admitted(request).await
    }

    #[allow(clippy::too_many_lines)]
    async fn connect_admitted(request: OwnedConnect<'_>) -> Result<Arc<Self>, McpError> {
        let OwnedConnect {
            server_id,
            binding,
            workspace,
            invalidation,
            catalog_publication,
            cancellation,
            #[cfg(any(test, feature = "test-support"))]
            fixture_stdio,
            #[cfg(test)]
            ownership_pause,
        } = request;
        if cancellation.is_cancelled() {
            return Err(cancelled_before_ownership());
        }
        if binding.policy.execution
            != rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly
        {
            return Err(McpError::Configuration(format!(
                "source {server_id}: MCP requires foreground execution; remove the obsolete background policy"
            )));
        }
        let credentials = binding
            .credentials
            .resolve()
            .map_err(|reason| McpError::Configuration(format!("source {server_id}: {reason}")))?;
        if server_id.as_str().is_empty() {
            return Err(McpError::Configuration(
                "server_id must be non-empty".to_owned(),
            ));
        }
        let closed = Arc::new(AtomicBool::new(false));
        let call_gate = Arc::new(tokio::sync::RwLock::new(()));
        let handler = McpClientHandler::new();
        // The generic protocol-corruption observation seam. Only the stdio
        // transport installs the tee (it is the byte stream the seam
        // observes); the recorder exists for every transport so the
        // violation check is uniform. Streamable HTTP surfaces corruption
        // through its own worker transport and is unchanged by this seam.
        let protocol_violation = framing::ProtocolViolationRecorder::new(
            #[cfg(any(test, feature = "test-support"))]
            binding.credentials.clone(),
        );
        // Set by the Streamable HTTP arm only: stdio owns no per-request
        // local HTTP state.
        let mut request_ownership: Option<Arc<streamable_http::McpHttpRequestOwnership>> = None;
        let mut remote_stdio = None;
        let (service, process) = match &binding.transport {
            McpTransportConfig::Stdio { .. }
            | McpTransportConfig::PluginPython
            | McpTransportConfig::ManagedPython { .. }
                if workspace.execution_scope().is_some() =>
            {
                let scope = workspace
                    .execution_scope()
                    .expect("checked execution scope");
                let launch = super::stdio::launch_spec(binding, server_id, workspace.root())?
                    .expect("matched stdio transport");
                let command = binding
                    .credentials
                    .redact(&launch.program.to_string_lossy());
                let plugin = matches!(
                    launch.root,
                    rustx_execution_protocol::mcp::McpLaunchRoot::Plugin(_)
                        | rustx_execution_protocol::mcp::McpLaunchRoot::PluginPython { .. }
                );
                let (owner, transport) = super::stdio::Session::open(
                    scope,
                    workspace.root(),
                    server_id.as_str(),
                    launch,
                    &cancellation,
                    protocol_violation.clone(),
                    &binding.credentials,
                )
                .await?;
                let transport = dispatch::ObservingTransport::new(
                    transport,
                    Arc::new(dispatch::McpDispatchSeam::new(
                        Arc::clone(&handler.progress),
                        None,
                    )),
                );
                let started = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => Err(McpError::Discovery(
                        "MCP connection cancelled during the handshake".to_owned(),
                    )),
                    started = tokio::time::timeout(
                        std::time::Duration::from_secs(20),
                        start_client_service(
                            handler.clone(),
                            transport,
                            handshake_lifecycle(server_id),
                            &binding.credentials,
                        ),
                    ) => match started {
                        Ok(result) => result,
                        Err(_) => Err(McpError::Discovery(
                            "MCP stdio handshake timed out".to_owned(),
                        )),
                    },
                };
                let service = match started {
                    Ok(service) => {
                        if let Some(violation) = protocol_violation.violation() {
                            drop(service);
                            return Err(owner
                                .close_for_startup_failure(
                                    &command,
                                    plugin,
                                    &binding.credentials,
                                    protocol_violation_error(server_id, &violation),
                                )
                                .await);
                        }
                        service
                    }
                    Err(error) => {
                        let error = match protocol_violation.violation() {
                            Some(violation) => protocol_violation_error(server_id, &violation),
                            None => error,
                        };
                        return Err(owner
                            .close_for_startup_failure(
                                &command,
                                plugin,
                                &binding.credentials,
                                error,
                            )
                            .await);
                    }
                };
                remote_stdio = Some(owner);
                (service, None)
            }
            McpTransportConfig::PluginPython | McpTransportConfig::ManagedPython { .. } => {
                return Err(stdio_requires_binding());
            }
            #[cfg(any(test, feature = "test-support"))]
            McpTransportConfig::Stdio {
                program,
                args,
                cwd,
                environment,
            } => {
                if program.trim().is_empty() {
                    return Err(McpError::Configuration(
                        "stdio program must be non-empty".to_owned(),
                    ));
                }
                if binding.plugin.is_some() || !fixture_stdio {
                    return Err(stdio_requires_binding());
                }
                let mut explicit_environment =
                    vec![("PATH".to_owned(), "/usr/local/bin:/usr/bin:/bin".to_owned())];
                explicit_environment.extend(
                    environment
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone())),
                );
                explicit_environment.extend(
                    credentials
                        .environment
                        .iter()
                        .map(|(key, value)| (key.clone(), value.expose().to_owned())),
                );
                let cwd = resolve_workspace_cwd(workspace, cwd.as_deref())?;
                let process = SupervisedInteractiveProcess::spawn(InteractiveProcessSpec {
                    program: PathBuf::from(program),
                    args: args.clone(),
                    cwd,
                    environment: explicit_environment,
                })
                .map_err(McpError::Discovery)?;
                let process = Arc::new(tokio::sync::Mutex::new(process));
                #[cfg(test)]
                if let Some(pause) = &ownership_pause {
                    pause.record_process(process.lock().await.supervisor_child_pid());
                    pause.park().await;
                }
                let stdout = {
                    let mut process_guard = process.lock().await;
                    process_guard.stdout.take()
                };
                let Some(stdout) = stdout else {
                    return Err(settle_connect_failure(
                        &binding.credentials,
                        Some(&process),
                        McpError::Discovery("stdio stdout unavailable".to_owned()),
                    )
                    .await);
                };
                let stdin = {
                    let mut process_guard = process.lock().await;
                    process_guard.stdin.take()
                };
                let Some(stdin) = stdin else {
                    return Err(settle_connect_failure(
                        &binding.credentials,
                        Some(&process),
                        McpError::Discovery("stdio stdin unavailable".to_owned()),
                    )
                    .await);
                };
                let transport = rmcp::transport::async_rw::AsyncRwTransport::new_client(
                    // The observation tee: rmcp remains the one
                    // framing/protocol authority over exactly these
                    // bytes; the tee only records a confirmed
                    // structurally invalid message and then ends the
                    // stream, so the violation becomes a rustX fact.
                    framing::ViolationObservingReader::new(stdout, protocol_violation.clone()),
                    stdin,
                );
                let transport = dispatch::ObservingTransport::new(
                    transport,
                    Arc::new(dispatch::McpDispatchSeam::new(
                        Arc::clone(&handler.progress),
                        None,
                    )),
                );
                let started = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => Err(McpError::Discovery(
                        "MCP connection cancelled during the handshake".to_owned(),
                    )),
                    started = start_client_service(handler.clone(), transport, handshake_lifecycle(server_id), &binding.credentials) => started,
                };
                let service = match started {
                    Ok(service) => {
                        // Fail closed: a structurally invalid peer message
                        // during the handshake fails the connection even if
                        // rmcp's own peer-facing recovery let the handshake
                        // complete — the violation is a rustX fact, never
                        // peer-only traffic.
                        if let Some(violation) = protocol_violation.violation() {
                            return Err(settle_connect_failure(
                                &binding.credentials,
                                Some(&process),
                                protocol_violation_error(server_id, &violation),
                            )
                            .await);
                        }
                        service
                    }
                    Err(error) => {
                        let error = match protocol_violation.violation() {
                            Some(violation) => protocol_violation_error(server_id, &violation),
                            None => error,
                        };
                        return Err(settle_connect_failure(
                            &binding.credentials,
                            Some(&process),
                            error,
                        )
                        .await);
                    }
                };
                (service, Some(process))
            }
            #[cfg(not(any(test, feature = "test-support")))]
            McpTransportConfig::Stdio { .. } => return Err(stdio_requires_binding()),
            McpTransportConfig::StreamableHttp { endpoint, headers } => {
                if endpoint.trim().is_empty() {
                    return Err(McpError::Configuration(
                        "HTTP endpoint must be non-empty".to_owned(),
                    ));
                }
                let literal = binding.plugin.is_some();
                let endpoint = if !literal && binding.credentials.client_owned {
                    let resolved = binding
                        .credentials
                        .interpolate(endpoint)
                        .map_err(McpError::Configuration)?;
                    let before = url::Url::parse(endpoint).map_err(|_| {
                        McpError::Configuration("invalid Workspace MCP endpoint".into())
                    })?;
                    let after = url::Url::parse(&resolved).map_err(|_| {
                        McpError::Configuration("invalid Workspace MCP endpoint".into())
                    })?;
                    if before.origin() != after.origin() {
                        return Err(McpError::Configuration("Workspace MCP environment references cannot change the destination origin".into()));
                    }
                    resolved
                } else {
                    endpoint.clone()
                };
                let mut transport_config = rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig::with_uri(endpoint.clone());
                transport_config.custom_headers = headers
                    .iter()
                    .filter(|(name, _)| !literal || plugin_http_header(name))
                    .map(|(name, value)| {
                        let name = http::HeaderName::try_from(name).map_err(|_| {
                            McpError::Configuration("invalid HTTP header name".to_owned())
                        })?;
                        let value = binding.http_header_value(value)?;
                        let mut value = http::HeaderValue::try_from(value).map_err(|_| {
                            McpError::Configuration("invalid HTTP header value".to_owned())
                        })?;
                        if literal || binding.credentials.client_owned {
                            value.set_sensitive(true);
                        }
                        Ok((name, value))
                    })
                    .collect::<Result<_, McpError>>()?;
                for (name, value) in &credentials.headers {
                    let name = http::HeaderName::try_from(name).map_err(|_| {
                        McpError::Configuration("invalid sensitive HTTP header name".into())
                    })?;
                    let encoded;
                    let secret = if name == http::header::AUTHORIZATION
                        && matches!(
                            binding.credentials.auth,
                            Some(crate::mcp_oauth::McpAuth::Bearer { .. })
                        ) {
                        encoded = format!("Bearer {}", value.expose());
                        encoded.as_str()
                    } else {
                        value.expose()
                    };
                    let mut value = http::HeaderValue::try_from(secret).map_err(|_| {
                        McpError::Configuration("invalid sensitive HTTP header value".into())
                    })?;
                    value.set_sensitive(true);
                    transport_config.custom_headers.insert(name, value);
                }
                if binding.credentials.client_owned
                    && transport_config
                        .custom_headers
                        .contains_key(&http::header::HOST)
                {
                    return Err(McpError::Configuration(
                        "Workspace MCP requests must use the HTTP authority of their configured origin".into(),
                    ));
                }
                transport_config.reinit_on_expired_session = false;
                transport_config.allow_stateless = true;
                // rustX supplies the HTTP client rather than taking rmcp's
                // default one, because the in-flight HTTP request of a
                // dispatched `tools/call` is local ownership a cancelled
                // call has to terminate and prove released. The registry
                // returned here is that authority; it belongs to exactly
                // this connection generation.
                let workspace_plugin = binding.plugin.as_ref().is_some_and(|plugin| {
                    plugin.provenance.reference.source.scope
                        == rustx_declarations::plugins::PluginSourceScope::Workspace
                });
                let (mut client, ownership) = if workspace_plugin {
                    streamable_http::McpHttpClient::for_workspace_plugin(&endpoint)?
                } else if literal {
                    streamable_http::McpHttpClient::new()?
                } else if binding.credentials.client_owned {
                    let no_configured_credentials = binding.credentials.auth.is_none()
                        && headers.is_empty()
                        && binding.credentials.headers.is_empty()
                        && binding.credentials.templates.is_empty()
                        && url::Url::parse(&endpoint).is_ok_and(|url| url.query().is_none());
                    streamable_http::McpHttpClient::for_workspace(
                        &endpoint,
                        no_configured_credentials,
                    )?
                } else {
                    streamable_http::McpHttpClient::new()?
                };
                if let Some(auth @ (McpAuth::Oauth { grant } | McpAuth::StoredBearer { grant })) =
                    &binding.credentials.auth
                {
                    let unavailable =
                        || McpError::Configuration("MCP OAuth owner unavailable".into());
                    let owner = if binding.credentials.client_owned {
                        if !binding.credentials.workspace_source {
                            return Err(unavailable());
                        }
                        Some(
                            workspace
                                .execution_scope()
                                .ok_or_else(unavailable)?
                                .endpoint()
                                .map_err(|_| unavailable())?,
                        )
                    } else {
                        None
                    };
                    let account = crate::mcp_oauth::Grant::new(
                        binding
                            .credentials
                            .oauth_home
                            .as_deref()
                            .ok_or_else(unavailable)?,
                        server_id.as_str(),
                        &endpoint,
                        grant,
                        owner.as_deref(),
                    )
                    .map_err(|_| unavailable())?
                    .for_transport(Arc::clone(&binding.credentials.oauth_revision));
                    client.oauth = Some((
                        if matches!(auth, McpAuth::StoredBearer { .. }) {
                            account.stored_bearer()
                        } else {
                            account
                        },
                        binding.credentials.oauth_redactions.clone(),
                    ));
                }
                request_ownership = Some(Arc::clone(&ownership));
                let transport = rmcp::transport::StreamableHttpClientTransport::with_client(
                    client,
                    transport_config,
                );
                // The outbound ownership seam. Over Streamable HTTP it
                // carries both halves: a request's progress token becomes
                // known before the request can reach the server, and its
                // lifecycle entry takes dispatch ownership before the
                // message is handed to rmcp's transport worker.
                let transport = dispatch::ObservingTransport::new(
                    transport,
                    Arc::new(dispatch::McpDispatchSeam::new(
                        Arc::clone(&handler.progress),
                        Some(Arc::clone(&ownership)),
                    )),
                );
                let service = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => Err(McpError::Discovery(
                        "MCP connection cancelled during the handshake".to_owned(),
                    )),
                    started = start_client_service(handler.clone(), transport, handshake_lifecycle(server_id), &binding.credentials) => started,
                };
                let service = match service {
                    Ok(service) => service,
                    Err(error) => {
                        // The handshake future (and its outbound seam) has
                        // ended, but rmcp's HTTP worker may still own a POST.
                        // Terminate and await that local ownership explicitly.
                        ownership.settle_failed_handshake().await;
                        if literal {
                            return Err(McpError::Discovery(format!(
                                "Server Streamable HTTP plugin MCP connection failed: {error}"
                            )));
                        }
                        return Err(error);
                    }
                };
                (service, None)
            }
        };
        let peer = service.peer().clone();
        let info = match peer
            .peer_info()
            .ok_or_else(|| McpError::Discovery("MCP handshake returned no peer info".to_owned()))
        {
            Ok(info) => info,
            Err(error) => {
                return Err(settle_admitted_failure(
                    &binding.credentials,
                    process.as_ref(),
                    remote_stdio.as_deref(),
                    error,
                )
                .await);
            }
        };
        // rmcp's discover lifecycle already rejects a peer with no shared
        // revision, but the legacy `initialize` handshake lets a server echo
        // whichever revision it likes. This is the one authority on what
        // rustX actually agreed to speak.
        let supported = supported_protocol_versions();
        if !supported.contains(&info.protocol_version) {
            return Err(
                settle_admitted_failure(&binding.credentials,
                    process.as_ref(),
                    remote_stdio.as_deref(),
                    McpError::ProtocolCompatibility(bound_error(&format!(
                        "rustX speaks {}; server negotiated MCP revision {}, which rustX does not speak",
                        joined_versions(&supported),
                        binding.credentials.redact(&info.protocol_version.to_string())
                    ))),
                )
                .await,
            );
        }
        let runtime = Arc::new(Self {
            revoked: Arc::default(),
            credentials: binding.credentials.clone(),
            server_id: server_id.clone(),
            protocol_version: info.protocol_version.clone(),
            capabilities: super::McpNegotiatedCapabilities {
                tools: info.capabilities.tools.is_some(),
                resources: info.capabilities.resources.is_some(),
            },
            instructions: info
                .instructions
                .as_deref()
                .filter(|text| !text.trim().is_empty())
                .map(|text| Arc::from(binding.credentials.redact(text))),
            server_display: info
                .server_info
                .as_ref()
                .map_or_else(Default::default, |info| {
                    super::catalog::McpServerDisplay::from_peer(info, &binding.credentials)
                }),
            server_tasks: info.capabilities.supports_tasks(),
            peer,
            service: Arc::new(tokio::sync::Mutex::new(Some(service))),
            handler,
            process,
            remote_stdio,
            closed,
            call_gate,
            subscription: tokio::sync::Mutex::new(None),
            invalidation,
            catalog_publication,
            change_notify: Arc::new(tokio::sync::Notify::new()),
            protocol_violation,
            request_ownership,
            transport_failure: Mutex::new(None),
            #[cfg(test)]
            close_probe: std::sync::OnceLock::new(),
        });
        if !runtime.capabilities.tools && !runtime.capabilities.resources {
            let error =
                McpError::Unsupported("MCP server advertises neither tools nor resources".into());
            return Err(match runtime.close().await {
                Ok(()) => error,
                Err(settlement) => McpError::PhysicalSettlement(format!("{error}; {settlement}")),
            });
        }
        if info
            .capabilities
            .tools
            .as_ref()
            .is_some_and(|tools| tools.list_changed == Some(true))
        {
            if uses_inline_lifecycle(&info.protocol_version) {
                let subscribed = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => Err(McpError::Discovery(
                        "MCP connection cancelled during subscription registration".to_owned(),
                    )),
                    result = runtime.subscribe_tool_list_changed() => result,
                };
                if let Err(error) = subscribed {
                    let error = match runtime.protocol_violation.violation() {
                        Some(violation) => protocol_violation_error(server_id, &violation),
                        None => error,
                    };
                    return Err(match runtime.close().await {
                        Ok(()) => error,
                        Err(settlement) => McpError::PhysicalSettlement(format!(
                            "MCP subscription setup failed: {error}; {settlement}"
                        )),
                    });
                }
            } else {
                runtime
                    .handler
                    .install_tool_list_changed_sink(runtime.tool_list_changed_sink());
            }
        }
        if cancellation.is_cancelled() {
            let error = McpError::Discovery("MCP connection cancelled before registration".into());
            return Err(match runtime.close().await {
                Ok(()) => error,
                Err(settlement) => McpError::PhysicalSettlement(format!("{error}; {settlement}")),
            });
        }
        Ok(runtime)
    }
}

/// Establishes one MCP client service: the **single connection-construction
/// seam** of the adapter.
///
/// Every rustX MCP connection generation is born here — the initial stdio
/// connection, the initial Streamable HTTP connection, and every
/// replacement generation a bounded reconnect establishes — because
/// `connect_owned` is the only path that builds a transport and
/// `McpConnection::acquire` reaches it again for a replacement. Anything
/// that must hold for *every* generation therefore belongs here, and only
/// here.
///
/// The one such policy is the SDK response cache: it is disabled on the
/// running peer the instant the peer exists and before rustX issues any
/// semantic request over it. See [`disable_sdk_response_cache`].
async fn start_client_service<T, E, A>(
    handler: McpClientHandler,
    transport: T,
    lifecycle: rmcp::ClientLifecycleMode,
    credentials: &crate::credentials::SourceCredentials,
) -> Result<RunningService<RoleClient, McpClientHandler>, McpError>
where
    T: rmcp::transport::IntoTransport<RoleClient, E, A>,
    E: std::error::Error + Send + Sync + 'static,
{
    let service = Box::pin(handler.serve_with_lifecycle(transport, lifecycle))
        .await
        .map_err(|error| {
            let detail = super::diagnostics::initialize_error(&error, credentials);
            if matches!(
                error,
                rmcp::service::ClientInitializeError::NoCompatibleProtocolVersion { .. }
            ) {
                McpError::ProtocolCompatibility(detail)
            } else {
                McpError::Discovery(detail)
            }
        })?;
    disable_sdk_response_cache(service.peer()).await;
    Ok(service)
}

/// Removes the SDK response cache from one freshly established peer.
///
/// # Why the SDK cache is not a rustX cache
///
/// rmcp 3.x caches `tools/list` (and the other list/read results) per peer
/// whenever a server supplies a positive `ttlMs`, and by default also serves
/// an *expired* entry when a re-fetch fails. Both behaviours are semantic:
/// they decide what a `tools/list` refresh returns.
///
/// rustX already owns that decision. Its layering is
///
/// ```text
/// remote MCP peer -> fresh protocol response -> adapter translation
///   -> prepared capability candidate -> invalidation-epoch validation
///   -> capability commit -> canonical rustX tool snapshot
/// ```
///
/// and the committed snapshot is the *only* semantic cache of MCP tool
/// availability. An SDK cache in that chain would be a second, unowned
/// capability store: a positive `ttlMs` could hide a real catalog change
/// from a refresh, and stale-on-error could turn a failed refresh into a
/// fabricated success — exactly the fact the capability coordinator must
/// see in order to keep the last-known-good generation honestly.
///
/// The cache is therefore disabled outright, not merely narrowed by turning
/// stale-on-error off: rustX issues no MCP request whose semantics may come
/// from an SDK cache.
///
/// # Why here
///
/// This runs on the peer of a *running* service, so the lifecycle handshake
/// (`server/discover` or `initialize`) is already complete, and it runs
/// before [`McpServerRuntime::connect_owned`] performs any semantic
/// operation — capability validation, `subscriptions/listen`, `tools/list`,
/// `tools/call`. The lifecycle handshake itself never consults the cache
/// (rmcp reads it only from the list/read request methods), so no rustX
/// request can observe SDK response-cache semantics at any point in a
/// generation's life.
async fn disable_sdk_response_cache(peer: &rmcp::service::Peer<RoleClient>) {
    peer.set_response_cache_config(rmcp::ClientCacheConfig::disabled())
        .await;
}

/// Settles a stdio process whose MCP connection failed before the capability
/// coordinator could retain it as a live runtime. A `Drop` request is only a
/// cancellation signal; preparation must await the existing interactive
/// process settlement proof before it returns, or conversation quiescence
/// could miss this detached physical owner.
async fn settle_connect_failure(
    credentials: &crate::credentials::SourceCredentials,
    process: Option<&Arc<tokio::sync::Mutex<SupervisedInteractiveProcess>>>,
    error: McpError,
) -> McpError {
    let Some(process) = process else {
        return error;
    };
    let settlement = {
        let process = process.lock().await;
        process.request_shutdown();
        process.wait_for_settlement().await
    };
    match settlement {
        Ok(()) => {
            let preview = process.lock().await.complete_stderr_preview();
            let preview = preview.map_or_else(
                || "<incomplete stderr capture omitted>".into(),
                |preview| bound_error(&credentials.redact(&preview)),
            );
            append_server_stderr(error, &preview)
        }
        Err(reason) => McpError::PhysicalSettlement(bound_error(&format!(
            "{error}; physical settlement failed: {reason}"
        ))),
    }
}

async fn settle_admitted_failure(
    credentials: &crate::credentials::SourceCredentials,
    process: Option<&Arc<tokio::sync::Mutex<SupervisedInteractiveProcess>>>,
    remote: Option<&super::stdio::Session>,
    error: McpError,
) -> McpError {
    if let Some(remote) = remote {
        return match remote.close().await {
            Ok(()) => error,
            Err(settlement) => {
                McpError::PhysicalSettlement(bound_error(&format!("{error}; {settlement}")))
            }
        };
    }
    settle_connect_failure(credentials, process, error).await
}

pub(super) fn append_server_stderr(error: McpError, preview: &str) -> McpError {
    if preview.is_empty() {
        return error;
    }
    match error {
        McpError::Discovery(message) => {
            McpError::Discovery(bound_error(&format!("{message}; server stderr: {preview}")))
        }
        McpError::ProtocolCompatibility(message) => McpError::ProtocolCompatibility(bound_error(
            &format!("{message}; server stderr: {preview}"),
        )),
        McpError::ProtocolViolation(message) => McpError::ProtocolViolation(bound_error(&format!(
            "{message}; server stderr: {preview}"
        ))),
        error => error,
    }
}

pub(super) fn joined_versions(versions: &[ProtocolVersion]) -> String {
    versions
        .iter()
        .map(ProtocolVersion::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

fn plugin_http_header(name: &str) -> bool {
    ![
        "accept",
        "connection",
        "content-length",
        "content-type",
        "host",
        "keep-alive",
        "last-event-id",
        "mcp-protocol-version",
        "mcp-session-id",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ]
    .iter()
    .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

fn stdio_requires_binding() -> McpError {
    McpError::Discovery("stdio MCP requires an authenticated Session Execution Client".into())
}

fn cancelled_before_ownership() -> McpError {
    McpError::Discovery("MCP connection cancelled before any process ownership began".to_owned())
}

#[cfg(any(test, feature = "test-support"))]
fn resolve_workspace_cwd(workspace: &Workspace, cwd: Option<&Path>) -> Result<PathBuf, McpError> {
    let Some(cwd) = cwd else {
        return Ok(workspace.root().to_path_buf());
    };
    let resolved = if cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        workspace.root().join(cwd)
    };
    if !resolved.is_dir() {
        return Err(McpError::Configuration(
            "stdio cwd is not a directory".to_owned(),
        ));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_connection_precedes_missing_client_credentials() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(root.path()).unwrap();
        let id = McpServerId::new("cancelled-credentials");
        for admitted in [false, true] {
            let binding = McpServerBinding {
                credentials: serde_json::from_value(serde_json::json!({
                    "clientOwned": true,
                    "templates": {"API_AUTH": "$UNAVAILABLE_API_AUTH"}
                }))
                .unwrap(),
                transport: McpTransportConfig::StreamableHttp {
                    endpoint: "https://fixture.invalid/mcp".into(),
                    headers: [("Authorization".into(), "$API_AUTH".into())].into(),
                },
                policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
                permissions: None,
                selection: None,
                resources: true,
                paused: false,
                tool_permissions: std::collections::BTreeMap::new(),
                plugin: None,
            };
            let cancellation = CancellationSignal::new();
            cancellation.cancel();
            let request =
                OwnedConnect::new(&id, &binding, &workspace, Arc::default(), cancellation);
            let result = if admitted {
                McpServerRuntime::connect_admitted(request).await
            } else {
                McpServerRuntime::connect_owned(request).await
            };
            assert!(matches!(result, Err(McpError::Discovery(reason))
                if reason == "MCP connection cancelled before any process ownership began"));
            assert!(binding.credentials.resolved.get().is_none());
        }
    }

    #[tokio::test]
    async fn obsolete_mcp_background_policy_is_refused_before_the_peer_can_start() {
        use rustx_transcript::tools::types::{ToolExecutionPolicy, ToolInvocationPolicy};

        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(root.path()).unwrap();
        let id = McpServerId::new("foreground-only");
        {
            let policy = ToolExecutionPolicy::BackgroundOnly;
            let binding = McpServerBinding {
                credentials: crate::credentials::SourceCredentials::default(),
                transport: McpTransportConfig::Stdio {
                    program: "/bin/sh".into(),
                    args: vec!["-c".into(), "printf started > peer-started".into()],
                    cwd: None,
                    environment: std::collections::BTreeMap::new(),
                },
                policy: ToolInvocationPolicy::new(policy),
                permissions: None,
                selection: None,
                resources: true,
                paused: false,
                tool_permissions: std::collections::BTreeMap::new(),
                plugin: None,
            };
            let result = McpServerRuntime::connect_fixture(
                &id,
                &binding,
                &workspace,
                Arc::new(McpInvalidationState::default()),
            )
            .await;
            assert!(matches!(result, Err(McpError::Configuration(reason))
                if reason.contains("remove the obsolete background policy")));
            assert!(!root.path().join("peer-started").exists());
        }
    }

    #[test]
    fn sanitized_error_and_complete_stderr_share_one_final_diagnostic_budget() {
        for error in [
            McpError::Discovery(format!("native discovery: {}", "x".repeat(900))),
            McpError::ProtocolCompatibility(format!("native versions: {}", "x".repeat(900))),
            McpError::ProtocolViolation(format!("native protocol: {}", "x".repeat(900))),
        ] {
            let kind = std::mem::discriminant(&error);
            let result = append_server_stderr(error, &"é".repeat(500));
            assert_eq!(std::mem::discriminant(&result), kind);
            let (McpError::Discovery(detail)
            | McpError::ProtocolCompatibility(detail)
            | McpError::ProtocolViolation(detail)) = result
            else {
                panic!("original diagnostic classification")
            };
            assert!(detail.len() <= 1024);
            assert!(detail.starts_with("native "));
            assert!(detail.ends_with('é'));
        }
    }
}

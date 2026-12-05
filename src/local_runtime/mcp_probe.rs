//! Finite, source-scoped diagnostics. No retained settings connection registry.
use super::probes::{PROBE_TIMEOUT, ProbeState, await_owned};
use super::{
    configuration::{
        UserConfigManager,
        settings::{SettingsError, SourceTarget},
    },
    session_runtime_manager::{
        SessionExecutionScope, SessionRuntimeManager, SourceCatalogExecution,
    },
};
use crate::{
    runtime::{CancellationSignal, identity::McpServerId},
    tools::{
        mcp::{McpInvalidationState, McpServerRuntime, McpTransportConfig, OwnedConnect},
        workspace::Workspace,
    },
};
use std::{collections::BTreeMap, sync::Arc};

const PROBE_CAPACITY: usize = 4;

/// Unproven native owners retain their existing finite admission slot. This
/// evidence belongs to the instance, including when no RPC waiter survives.
#[derive(Debug)]
pub(crate) struct McpProbeRegistry {
    capacity: Arc<tokio::sync::Semaphore>,
    unsettled: std::sync::Mutex<Vec<UnsettledProbe>>,
}
impl Default for McpProbeRegistry {
    fn default() -> Self {
        Self {
            capacity: Arc::new(tokio::sync::Semaphore::new(PROBE_CAPACITY)),
            unsettled: std::sync::Mutex::default(),
        }
    }
}
#[derive(Debug)]
struct UnsettledProbe {
    id: String,
    _runtime: Option<Arc<McpServerRuntime>>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}
impl McpProbeRegistry {
    pub(crate) fn failures(&self) -> Vec<String> {
        self.unsettled
            .lock()
            .expect("MCP probe settlement")
            .iter()
            .map(|probe| format!("MCP management {}: physical settlement unproven", probe.id))
            .collect()
    }
    pub(crate) fn is_settled(&self) -> bool {
        self.capacity.available_permits() == PROBE_CAPACITY
            && self
                .unsettled
                .lock()
                .expect("MCP probe settlement")
                .is_empty()
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum McpProbeOutcome {
    Reachable,
    ConnectionFailed,
    ListFailed,
    TimedOut,
    Cancelled,
    SettlementFailed,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct McpProbeResult {
    pub id: McpServerId,
    pub revision: String,
    pub outcome: McpProbeOutcome,
    pub page: Option<crate::tools::mcp::catalog::CatalogPage>,
}

struct CancelOnDrop(CancellationSignal);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl SessionRuntimeManager {
    /// Probe exactly the authored source, without changing Session resources.
    /// The native task owns cleanup even if its RPC waiter is dropped.
    pub(crate) async fn inspect_mcp_source(
        &self,
        target: SourceTarget,
        execution: SourceCatalogExecution,
        id: McpServerId,
        revision: String,
        kind: Option<crate::tools::mcp::catalog::CatalogKind>,
        request_owner: impl Send + 'static,
    ) -> Result<McpProbeResult, SettingsError> {
        let manager = self.clone();
        probe_query(
            self.configuration.clone(),
            target,
            move |target| {
                let workspace = target.workspace();
                if let (None, SourceCatalogExecution::Session(session)) = (workspace, &execution) {
                    return Ok(session.as_ref().map(|id| manager.execution_scope(id)));
                }
                execution
                    .scope(&manager, workspace)
                    .map_err(|_| SettingsError::ExecutionUnavailable)
            },
            id,
            revision,
            kind,
            request_owner,
            self.mcp_probes.clone(),
        )
        .await
    }
}

#[cfg(all(test, feature = "mcp-fixture"))]
async fn probe(
    owner: UserConfigManager,
    target: SourceTarget,
    id: McpServerId,
    revision: String,
) -> Result<McpProbeResult, SettingsError> {
    probe_query(
        owner,
        target,
        |_| Ok(None),
        id,
        revision,
        None,
        (),
        Arc::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)] // one bounded source read and its independently retained probe
async fn probe_query(
    owner: UserConfigManager,
    target: SourceTarget,
    resolve_scope: impl Fn(&SourceTarget) -> Result<Option<SessionExecutionScope>, SettingsError>
    + Send
    + 'static,
    id: McpServerId,
    revision: String,
    query: Option<crate::tools::mcp::catalog::CatalogKind>,
    request_owner: impl Send + 'static,
    registry: Arc<McpProbeRegistry>,
) -> Result<McpProbeResult, SettingsError> {
    // Reject excess work rather than retaining an unbounded native queue.
    let permit = registry
        .capacity
        .clone()
        .try_acquire_owned()
        .map_err(|_| SettingsError::Invalid)?;
    let cancellation = owner.resource_io.child();
    let _cancel = CancelOnDrop(cancellation.clone());
    #[cfg(test)]
    let close = CLOSE_PROBES
        .lock()
        .unwrap()
        .remove(&owner.sources.config_path);
    tokio::spawn(async move {
        let _request_owner = request_owner;
        // Return successful native capacity before publishing host request zero.
        let probe_permit = permit;
        let capture_owner = owner.clone();
        let capture_target = target.clone();
        let capture_id = id.clone();
        let capture_revision = revision.clone();
        let (binding, workspace, resolve_scope) = tokio::task::spawn_blocking(move || {
            let execution = resolve_scope(&capture_target)?;
            let (binding, workspace) = capture(
                &capture_owner,
                &capture_target,
                &capture_id,
                &capture_revision,
                execution.as_ref(),
            )?;
            Ok::<_, SettingsError>((binding, workspace, resolve_scope))
        })
        .await
        .map_err(|error| SettingsError::Io(std::io::Error::other(error)))??;
        let (outcome, page, unsettled) = run_query(
            &id,
            &binding,
            &workspace,
            cancellation,
            query,
            #[cfg(test)]
            close,
        )
        .await;
        if outcome == McpProbeOutcome::SettlementFailed {
            registry
                .unsettled
                .lock()
                .expect("MCP probe settlement")
                .push(UnsettledProbe {
                    id: id.as_str().chars().take(128).collect(),
                    _runtime: unsettled,
                    _permit: probe_permit,
                });
            return Ok(McpProbeResult {
                id,
                revision,
                outcome,
                page: None,
            });
        }
        // A changed definition cannot receive a successful result for old bytes.
        let check_id = id.clone();
        let check_revision = revision.clone();
        let scope = workspace.execution_scope().cloned();
        tokio::task::spawn_blocking(move || {
            if target.workspace().is_some() && scope.is_none() && resolve_scope(&target)?.is_some()
            {
                return Err(SettingsError::ExecutionUnavailable);
            }
            capture(&owner, &target, &check_id, &check_revision, scope.as_ref())
        })
        .await
        .map_err(|error| SettingsError::Io(std::io::Error::other(error)))??;
        Ok(McpProbeResult {
            id,
            revision,
            outcome,
            page,
        })
    })
    .await
    .map_err(|error| SettingsError::Io(std::io::Error::other(error)))?
}

fn capture(
    owner: &UserConfigManager,
    target: &SourceTarget,
    id: &McpServerId,
    expected: &str,
    execution: Option<&SessionExecutionScope>,
) -> Result<(crate::tools::mcp::McpServerBinding, Workspace), SettingsError> {
    let pin = |scope: &SessionExecutionScope| {
        scope.pin().map_err(|_| SettingsError::ExecutionUnavailable)
    };
    let bound_workspace = execution
        .filter(|_| target.workspace().is_some())
        .map(pin)
        .transpose()?;
    // Load only this scope. Inherited/same-name winning definitions are not the
    // configuration row the user requested to check.
    let root = owner.resource_root(target);
    let catalog = if let Some(scope) = &bound_workspace {
        let endpoint = scope
            .endpoint()
            .map_err(|_| SettingsError::ExecutionUnavailable)?;
        if target.workspace().map(std::path::Path::as_os_str)
            != Some(endpoint.workspace().as_os_str())
        {
            return Err(SettingsError::Invalid);
        }
        let document = super::configuration::capture::read_bound_mcp(&endpoint)
            .map_err(|_| SettingsError::ExecutionUnavailable)?;
        super::mcp_resources::load_with_workspace(None, Some(endpoint.workspace()), move |_| {
            Ok(document)
        })
    } else if let Some(workspace) = target.workspace() {
        target.validate()?;
        super::mcp_resources::load_with_workspace(
            None,
            Some(workspace),
            super::settings::read_document,
        )
    } else {
        target.validate()?;
        super::mcp_resources::load(&root, None)
    };
    if !catalog.definitions.contains_key(id)
        && id
            .as_str()
            .starts_with(crate::tools::mcp::names::PLUGIN_MCP_NAMESPACE)
    {
        return capture_plugin(owner, target, id, expected, execution, bound_workspace);
    }
    let actual = catalog
        .revisions
        .get(&root.join("mcp.toml"))
        .ok_or(SettingsError::Invalid)?;
    if actual != expected {
        return Err(SettingsError::Conflict {
            scope: target.scope(),
            expected: expected.into(),
            actual: actual.clone(),
        });
    }
    let definition = catalog
        .definitions
        .get(id)
        .and_then(|value| value.as_ref().ok())
        .ok_or(SettingsError::Invalid)?;
    let mut definition = definition.clone().resolve();
    if target.workspace().is_some() {
        definition.client_owned = true;
        definition.workspace_source = true;
    }
    let mut bindings =
        super::config::resolve_mcp_bindings(&BTreeMap::from([(id.clone(), definition)]))
            .map_err(|_| SettingsError::Invalid)?;
    let mut binding = bindings.remove(id).ok_or(SettingsError::Invalid)?;
    if !binding.credentials.client_owned {
        binding
            .credentials
            .capture(crate::credentials::CredentialSnapshot::capture());
    }
    let scope = if let Some(scope) = bound_workspace {
        Some(scope)
    } else if matches!(binding.transport, McpTransportConfig::Stdio { .. }) {
        let scope = execution.ok_or(SettingsError::ExecutionUnavailable)?;
        Some(pin(scope)?)
    } else {
        None
    };
    let workspace = if let Some(scope) = scope {
        let endpoint = scope
            .endpoint()
            .map_err(|_| SettingsError::ExecutionUnavailable)?;
        Workspace::for_session(endpoint.workspace(), scope)
    } else {
        Workspace::new(target.workspace().unwrap_or(&owner.sources.home_directory))
    }
    .map_err(|_| SettingsError::Invalid)?;
    Ok((binding, workspace))
}

fn capture_plugin(
    owner: &UserConfigManager,
    target: &SourceTarget,
    id: &McpServerId,
    expected: &str,
    execution: Option<&SessionExecutionScope>,
    bound_workspace: Option<SessionExecutionScope>,
) -> Result<(crate::tools::mcp::McpServerBinding, Workspace), SettingsError> {
    let endpoint = bound_workspace
        .as_ref()
        .map(SessionExecutionScope::endpoint)
        .transpose()
        .map_err(|_| SettingsError::ExecutionUnavailable)?;
    let (mut catalogs, mut bindings) =
        owner.configured_plugin_components(target, endpoint.as_deref())?;
    let (key, raw_server, stdio, actual) = bindings
        .enabled()
        .find_map(|plugin| {
            plugin.descriptor.servers.iter().find_map(|server| {
                let registration = crate::tools::mcp::plugin_registration(
                    &plugin.provenance.reference.name,
                    &server.raw_server,
                );
                (&registration == id).then(|| {
                    (
                        plugin.provenance.binding.clone(),
                        server.raw_server.clone(),
                        matches!(
                            server.transport,
                            crate::plugins::PluginMcpTransport::Stdio { .. }
                        ),
                        super::plugin_management::plugin_probe_revision(
                            &plugin.provenance,
                            &server.raw_server,
                        ),
                    )
                })
            })
        })
        .ok_or(SettingsError::Invalid)?;
    if expected != actual {
        return Err(SettingsError::Conflict {
            scope: target.scope(),
            expected: expected.into(),
            actual,
        });
    }
    bindings.bindings.retain(|binding, _| binding == &key);
    let workspace = if stdio {
        let scope = match bound_workspace {
            Some(scope) => scope,
            None => execution
                .ok_or(SettingsError::ExecutionUnavailable)?
                .pin()
                .map_err(|_| SettingsError::ExecutionUnavailable)?,
        };
        let endpoint = scope
            .endpoint()
            .map_err(|_| SettingsError::ExecutionUnavailable)?;
        bindings
            .retain_packages(&mut catalogs, &endpoint, &owner.resource_io)
            .map_err(super::plugin_management::directory::source_io)?;
        Workspace::for_session(endpoint.workspace(), scope)
    } else if let (Some(scope), Some(endpoint)) = (bound_workspace, endpoint.as_ref()) {
        Workspace::for_session(endpoint.workspace(), scope)
    } else {
        Workspace::new(&owner.sources.home_directory)
    }
    .map_err(|_| SettingsError::Invalid)?;
    let (mut registrations, _) =
        super::composition::capture_plugin_mcp_bindings(&bindings, |_| false);
    let binding = registrations.remove(id).ok_or(SettingsError::Invalid)?;
    if binding.plugin.as_ref().is_none_or(|origin| {
        super::plugin_management::plugin_probe_revision(&origin.provenance, &raw_server) != expected
            || (stdio && origin.retained.is_none())
    }) {
        return Err(SettingsError::ExecutionUnavailable);
    }
    Ok((binding, workspace))
}

#[cfg(all(test, feature = "mcp-fixture"))]
async fn run(
    id: &McpServerId,
    binding: &crate::tools::mcp::McpServerBinding,
    workspace: &Workspace,
    cancellation: CancellationSignal,
) -> McpProbeOutcome {
    run_query(id, binding, workspace, cancellation, None, None)
        .await
        .0
}

async fn run_query(
    id: &McpServerId,
    binding: &crate::tools::mcp::McpServerBinding,
    workspace: &Workspace,
    cancellation: CancellationSignal,
    query: Option<crate::tools::mcp::catalog::CatalogKind>,
    #[cfg(test)] close: Option<Arc<crate::tools::mcp::test_sync::CloseProbe>>,
) -> (
    McpProbeOutcome,
    Option<crate::tools::mcp::catalog::CatalogPage>,
    Option<Arc<McpServerRuntime>>,
) {
    use McpProbeOutcome as O;
    let deadline = tokio::time::Instant::now() + PROBE_TIMEOUT;
    let connect = McpServerRuntime::connect_owned(OwnedConnect::new(
        id,
        binding,
        workspace,
        Arc::new(McpInvalidationState::new()),
        cancellation.clone(),
    ));
    let (state, connected) = Box::pin(await_owned(
        connect,
        &cancellation,
        tokio::time::sleep_until(deadline),
    ))
    .await;
    let mut outcome = match state {
        ProbeState::TimedOut => O::TimedOut,
        ProbeState::Cancelled => O::Cancelled,
        _ => O::ConnectionFailed,
    };
    let mut page = None;
    let mut unsettled = None;
    match connected {
        Ok(runtime) => {
            #[cfg(test)]
            if let Some(close) = close {
                runtime.install_close_probe(close);
            }
            (outcome, page) =
                inspect_and_close(&runtime, &cancellation, deadline, outcome, query).await;
            if outcome == O::SettlementFailed {
                unsettled = Some(runtime);
            }
        }
        Err(crate::tools::mcp::McpError::PhysicalSettlement(_)) => outcome = O::SettlementFailed,
        Err(_) => {}
    }
    (outcome, page, unsettled)
}

#[cfg(test)]
static CLOSE_PROBES: std::sync::LazyLock<
    std::sync::Mutex<BTreeMap<std::path::PathBuf, Arc<crate::tools::mcp::test_sync::CloseProbe>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(BTreeMap::new()));
#[cfg(all(test, feature = "mcp-fixture"))]
pub(crate) fn install_close_probe(
    path: std::path::PathBuf,
    close: Arc<crate::tools::mcp::test_sync::CloseProbe>,
) {
    assert!(CLOSE_PROBES.lock().unwrap().insert(path, close).is_none());
}

async fn inspect_and_close(
    runtime: &McpServerRuntime,
    cancellation: &CancellationSignal,
    deadline: tokio::time::Instant,
    mut outcome: McpProbeOutcome,
    query: Option<crate::tools::mcp::catalog::CatalogKind>,
) -> (
    McpProbeOutcome,
    Option<crate::tools::mcp::catalog::CatalogPage>,
) {
    use McpProbeOutcome as O;
    let mut page = None;
    if !cancellation.is_cancelled() {
        outcome = tokio::select! {
            biased;
            () = cancellation.cancelled() => O::Cancelled,
            () = tokio::time::sleep_until(deadline) => O::TimedOut,
            result = async {
                match query {
                    Some(kind) => runtime.catalog_inventory(kind).await.map(Some),
                    None => runtime.list_tools().await.map(|_| None),
                }
            } => match result { Ok(catalog) => { page=catalog; O::Reachable }, Err(_) => O::ListFailed },
        };
    }
    // Never report success before physical cleanup has settled.
    if runtime.close().await.is_err() {
        outcome = O::SettlementFailed;
        page = None;
    }
    (outcome, page)
}

#[cfg(all(test, feature = "mcp-fixture"))]
mod tests {
    use super::*;
    use crate::runtime::identity::SessionId;
    use crate::tools::mcp::fixture::streamable_http::{HttpFixture, HttpFixtureControl};
    use std::time::Duration;

    fn owner(path: &std::path::Path) -> UserConfigManager {
        UserConfigManager::new(super::super::configuration::UserConfigSources {
            home_directory: path.to_path_buf(),
            config_path: path.join("config.toml"),
            runtime_root: path.join("runtime"),
        })
        .unwrap()
    }
    fn write(owner: &UserConfigManager, target: &SourceTarget, text: &str) -> String {
        let root = owner.resource_root(target);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("mcp.toml"), text).unwrap();
        super::super::settings::revision(Some(text.as_bytes()))
    }

    #[tokio::test]
    async fn public_catalog_finishes_remote_pagination_before_closing_one_native_owner() {
        catalog_projection_scenario("", McpProbeOutcome::Reachable).await;
        for cursor in ["cycle", "too-many", "oversized"] {
            catalog_projection_scenario(cursor, McpProbeOutcome::ListFailed).await;
        }
    }

    async fn catalog_projection_scenario(cursor: &str, expected: McpProbeOutcome) {
        use crate::tools::mcp::{catalog::CatalogKind, fixture::FixtureServer};
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };
        use std::sync::atomic::Ordering;
        let fixture = FixtureServer {
            resources_supported: true,
            tools_empty: true,
            resource_state: crate::tools::mcp::fixture::resources::ResourceFixtureState {
                first_cursor: Some(cursor.into()),
                ..Default::default()
            },
            ..FixtureServer::default()
        };
        let state = fixture.resource_state.clone();
        let service = StreamableHttpService::<FixtureServer, LocalSessionManager>::new(
            move || Ok(fixture.clone()),
            Arc::default(),
            StreamableHttpServerConfig::default(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().nest_service("/mcp", service))
                .await
                .unwrap();
        });
        let temporary = tempfile::tempdir().unwrap();
        let owner = owner(temporary.path());
        let revision = write(
            &owner,
            &SourceTarget::User,
            &format!("[mcp_servers.inventory]\nurl = 'http://{address}/mcp'\n"),
        );
        let result = probe_query(
            owner,
            SourceTarget::User,
            |_| Ok(None),
            McpServerId::new("inventory"),
            revision,
            Some(CatalogKind::Resources),
            (),
            Arc::default(),
        )
        .await
        .unwrap();
        assert_eq!(result.outcome, expected);
        if expected == McpProbeOutcome::Reachable {
            assert_eq!(result.page.unwrap().resources.len(), 2);
        } else {
            assert!(result.page.is_none());
        }
        assert_eq!(state.lists.load(Ordering::SeqCst), 2);
        assert_eq!(state.reads.load(Ordering::SeqCst), 0);
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn public_stdio_catalog_keeps_process_bound_cursor_until_physical_close() {
        use crate::local_runtime::session_runtime_manager::StandaloneExecution;
        use crate::tools::mcp::{catalog::CatalogKind, fixture};
        use tokio::io::AsyncReadExt as _;
        let witness_dir = tempfile::tempdir_in("/tmp").unwrap();
        let witness = witness_dir.path().join("catalog");
        let listener = tokio::net::UnixListener::bind(&witness).unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let owner = owner(temporary.path());
        let journal = temporary.path().join("native-catalog.jsonl");
        let workspace = temporary.path().canonicalize().unwrap();
        let execution =
            StandaloneExecution::start(SessionId::generate(), workspace.clone(), workspace.clone())
                .await
                .unwrap();
        let script = r"
import os, socket, sys
witness = socket.socket(socket.AF_UNIX)
witness.connect(sys.argv[1])
witness.set_inheritable(True)
os.execv(sys.argv[2], sys.argv[2:])
";
        let mut arguments = vec![
            "-c".to_owned(),
            script.to_owned(),
            witness.display().to_string(),
            std::env::current_exe().unwrap().display().to_string(),
        ];
        arguments.extend(fixture::fixture_spawn_args(
            "tools::mcp::resources::tests::resource_only_stdio_negotiates_modern_and_legacy_without_tools_list",
        ));
        let environment = BTreeMap::from([
            (fixture::FIXTURE_MODE_ENV, "1".to_string()),
            (fixture::RESOURCES_ENV, "1".to_string()),
            (fixture::TOOLS_DISABLED_ENV, "1".to_string()),
            ("RUSTX_FIXTURE_RESOURCE_CURSOR", "process".to_string()),
            (
                fixture::resources::RESOURCE_OBSERVATION_FILE_ENV,
                journal.display().to_string(),
            ),
        ]);
        let config = format!(
            "[mcp_servers.inventory]\ncommand = {:?}\nargs = {}\nenv = {{{}}}\n",
            "/usr/bin/python3",
            serde_json::to_string(&arguments).unwrap(),
            environment
                .iter()
                .map(|(key, value)| format!("{key} = {value:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let revision = write(&owner, &SourceTarget::User, &config);
        let scope = execution.scope();
        let query = probe_query(
            owner,
            SourceTarget::User,
            move |_| Ok(Some(scope.clone())),
            McpServerId::new("inventory"),
            revision,
            Some(CatalogKind::Resources),
            (),
            Arc::default(),
        );
        tokio::pin!(query);
        let mut peer = tokio::select! {
            accepted = listener.accept() => accepted.unwrap().0,
            result = &mut query => panic!("catalog returned before the Client started: {result:?}"),
        };
        let result = query.await.unwrap();
        assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(result.outcome, McpProbeOutcome::Reachable);
        assert_eq!(result.page.unwrap().resources.len(), 2);
        let records: Vec<serde_json::Value> = std::fs::read_to_string(journal)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.len(), 2);
        assert!(
            records
                .iter()
                .all(|record| record["method"] == "resources/list")
        );
        assert!(records[0]["value"].is_null());
        let cursor = records[1]["value"].as_str().unwrap();
        assert!(
            cursor.starts_with("process-"),
            "the continuation belongs to the actual native process"
        );
        let local_pid = cursor
            .strip_prefix("process-")
            .unwrap()
            .parse::<i32>()
            .unwrap();
        let pid = peer.peer_cred().unwrap().pid().unwrap_or(local_pid);
        assert_eq!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
            Err(nix::errno::Errno::ESRCH),
            "successful discovery waits for physical process close"
        );
        execution.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn passive_source_inspection_never_starts_a_configured_stdio_process() {
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let marker = directory.path().join("native-started");
        let script = format!("printf started > {marker:?}");
        let config =
            format!("[mcp_servers.explicit]\ncommand = '/bin/sh'\nargs = ['-c', {script:?}]\n");
        let revision = write(&owner, &SourceTarget::User, &config);
        let workspace = SourceTarget::Workspace {
            directory: directory.path().canonicalize().unwrap(),
        };
        write(&owner, &workspace, &config);
        for target in [&SourceTarget::User, &workspace, &SourceTarget::User] {
            owner.read_source_settings(target).unwrap();
            owner.read_source_settings(target).unwrap();
            assert!(
                !marker.exists(),
                "passive reads must never start native MCP"
            );
        }
        let id = McpServerId::new("explicit");
        assert!(matches!(
            probe(
                owner.clone(),
                SourceTarget::User,
                id.clone(),
                revision.clone()
            )
            .await,
            Err(SettingsError::ExecutionUnavailable)
        ));
        assert!(!marker.exists());
        let root = directory.path().canonicalize().unwrap();
        let execution = crate::local_runtime::session_runtime_manager::StandaloneExecution::start(
            SessionId::generate(),
            root.clone(),
            root,
        )
        .await
        .unwrap();
        let scope = execution.scope();
        let result = probe_query(
            owner,
            SourceTarget::User,
            move |_| Ok(Some(scope.clone())),
            id,
            revision,
            None,
            (),
            Arc::default(),
        )
        .await
        .unwrap();
        assert_eq!(result.outcome, McpProbeOutcome::ConnectionFailed);
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "started");
        execution.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn probe_is_scope_local_revision_bound_and_never_calls_business_tools() {
        let fixture = HttpFixture::start(HttpFixtureControl::default()).await;
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let id = McpServerId::new("same");
        let workspace = SourceTarget::Workspace {
            directory: directory.path().canonicalize().unwrap(),
        };
        let user_revision = write(
            &owner,
            &SourceTarget::User,
            &format!("[mcp_servers.same]\nurl = {:?}\n", fixture.endpoint),
        );
        let workspace_revision = write(
            &owner,
            &workspace,
            "[mcp_servers.same]\ncommand = '/nonexistent/rustx-mcp-probe'\n",
        );
        let user = probe(
            owner.clone(),
            SourceTarget::User,
            id.clone(),
            user_revision.clone(),
        )
        .await
        .unwrap();
        assert_eq!(user.outcome, McpProbeOutcome::Reachable);
        let root = directory.path().canonicalize().unwrap();
        let execution = crate::local_runtime::session_runtime_manager::StandaloneExecution::start(
            SessionId::generate(),
            root.clone(),
            root,
        )
        .await
        .unwrap();
        let workspace_probe = |revision| {
            let scope = execution.scope();
            probe_query(
                owner.clone(),
                workspace.clone(),
                move |_| Ok(Some(scope.clone())),
                id.clone(),
                revision,
                None,
                (),
                Arc::default(),
            )
        };
        let failed = workspace_probe(workspace_revision.clone()).await.unwrap();
        assert_eq!(failed.outcome, McpProbeOutcome::ConnectionFailed);
        // Scope-local diagnostics do not resolve the user's same-name definition
        // when the Workspace entry disappears.
        let empty_revision = write(&owner, &workspace, "");
        assert!(matches!(
            workspace_probe(workspace_revision).await,
            Err(SettingsError::Conflict { .. })
        ));
        assert!(matches!(
            workspace_probe(empty_revision).await,
            Err(SettingsError::Invalid)
        ));
        assert!(matches!(
            probe(owner, SourceTarget::User, id, "stale".into()).await,
            Err(SettingsError::Conflict { .. })
        ));
        assert_eq!(fixture.control.accepted_calls(), 0);
        fixture.shutdown().await;
        execution.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_waiter_terminates_the_owned_http_handshake() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let revision = write(
            &owner,
            &SourceTarget::User,
            &format!("[mcp_servers.held]\nurl = 'http://{address}/mcp'\n"),
        );
        let task = tokio::spawn(probe(
            owner,
            SourceTarget::User,
            McpServerId::new("held"),
            revision,
        ));
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 8192];
        assert!(stream.read(&mut bytes).await.unwrap() > 0);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        // EOF is transport evidence; dropping the RPC waiter cannot leave the
        // native diagnostic's HTTP handshake alive.
        tokio::time::timeout(Duration::from_secs(5), async {
            while stream.read(&mut bytes).await.unwrap() != 0 {}
        })
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn success_waits_for_close_and_cleanup_failure_is_not_success() {
        use crate::tools::mcp::test_sync::CloseProbe;
        let fixture = HttpFixture::start(HttpFixtureControl::default()).await;
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(directory.path()).unwrap();
        for fail in [false, true] {
            let runtime = McpServerRuntime::connect_owned(OwnedConnect::new(
                &McpServerId::new("close"),
                &fixture.binding(),
                &workspace,
                Arc::new(McpInvalidationState::new()),
                CancellationSignal::new(),
            ))
            .await
            .unwrap();
            let close = Arc::new(if fail {
                CloseProbe::failing("injected physical settlement failure")
            } else {
                CloseProbe::parking()
            });
            runtime.install_close_probe(close.clone());
            let task = tokio::spawn(async move {
                inspect_and_close(
                    &runtime,
                    &CancellationSignal::new(),
                    tokio::time::Instant::now() + PROBE_TIMEOUT,
                    McpProbeOutcome::ConnectionFailed,
                    None,
                )
                .await
                .0
            });
            close.wait_entered().await;
            if !fail {
                assert!(!task.is_finished());
                close.release();
            }
            assert_eq!(
                task.await.unwrap(),
                if fail {
                    McpProbeOutcome::SettlementFailed
                } else {
                    McpProbeOutcome::Reachable
                }
            );
        }
        fixture.shutdown().await;
    }

    #[tokio::test]
    async fn bound_probe_reports_unsettled_close_after_client_loss() {
        use crate::local_runtime::session_runtime_manager::StandaloneExecution;
        use crate::tools::mcp::{catalog::CatalogKind, test_sync::CloseProbe};

        let fixture = HttpFixture::start_workspace(HttpFixtureControl::default()).await;
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let workspace = directory.path().canonicalize().unwrap();
        let source = SourceTarget::Workspace {
            directory: workspace.clone(),
        };
        let revision = write(
            &owner,
            &source,
            &format!("[mcp_servers.close]\nurl = {:?}\n", fixture.endpoint),
        );
        let execution =
            StandaloneExecution::start(SessionId::generate(), workspace.clone(), workspace)
                .await
                .unwrap();
        let close = Arc::new(CloseProbe::parking_with_failure("injected unproven close"));
        install_close_probe(owner.sources.config_path.clone(), close.clone());
        let scope = execution.scope();
        let registry = Arc::<McpProbeRegistry>::default();
        let available = registry.capacity.available_permits();
        let mut query = tokio::spawn(probe_query(
            owner,
            source,
            move |_| Ok(Some(scope.clone())),
            McpServerId::new("close"),
            revision.clone(),
            Some(CatalogKind::Tools),
            (),
            registry.clone(),
        ));
        tokio::select! {
            () = close.wait_entered() => (),
            result = &mut query => panic!("the probe settled before entering the close gate: {result:?}"),
        }
        execution.shutdown().await.unwrap();
        close.release();
        let result = query.await.unwrap().unwrap();
        assert_eq!(result.outcome, McpProbeOutcome::SettlementFailed);
        assert_eq!(result.revision, revision);
        assert!(result.page.is_none());
        assert_eq!(registry.capacity.available_permits(), available - 1);
        assert!(!registry.is_settled());
        assert_eq!(fixture.control.accepted_calls(), 0);
        fixture.shutdown().await;
    }

    #[tokio::test]
    async fn native_deadline_cancels_a_held_handshake() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let id = McpServerId::new("held");
        let revision = write(
            &owner,
            &SourceTarget::User,
            &format!(
                "[mcp_servers.held]\nurl = 'http://{}/mcp'\n",
                listener.local_addr().unwrap()
            ),
        );
        let (binding, workspace) =
            capture(&owner, &SourceTarget::User, &id, &revision, None).unwrap();
        let task =
            tokio::spawn(
                async move { run(&id, &binding, &workspace, CancellationSignal::new()).await },
            );
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 8192];
        assert!(stream.read(&mut bytes).await.unwrap() > 0);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(16)).await;
        tokio::time::resume();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap(),
            McpProbeOutcome::TimedOut
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), stream.read(&mut bytes))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }
}

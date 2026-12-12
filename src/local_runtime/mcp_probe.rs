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
use crate::tools::mcp::catalog::{CatalogKind, CatalogPage, InventoryError, tools_inventory};
use crate::tools::mcp::catalog_store::{self, CatalogKey, CatalogPublication, McpCatalogSnapshot};
use crate::{
    runtime::{CancellationSignal, identity::McpServerId},
    tools::{
        mcp::{McpInvalidationState, McpServerRuntime, McpTransportConfig, OwnedConnect},
        workspace::Workspace,
    },
};
use std::{collections::BTreeMap, future::Future, sync::Arc};

const PROBE_CAPACITY: usize = 4;

/// Unproven native owners retain their existing finite admission slot. This
/// evidence belongs to the instance, including when no RPC waiter survives.
#[derive(Debug)]
pub(crate) struct McpProbeRegistry {
    pub(crate) capacity: Arc<tokio::sync::Semaphore>,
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolCatalogMode {
    Read,
    Refresh,
    Probe,
}

impl ToolCatalogMode {
    pub(super) fn listing(refresh: bool) -> Self {
        if refresh { Self::Refresh } else { Self::Read }
    }
}

pub(super) struct ToolCatalogRead<'a> {
    pub id: &'a McpServerId,
    pub binding: &'a crate::tools::mcp::McpServerBinding,
    pub workspace: &'a Workspace,
    pub key: Option<CatalogKey>,
    pub mode: ToolCatalogMode,
    pub cancellation: &'a CancellationSignal,
    pub deadline: tokio::time::Instant,
    #[cfg(test)]
    pub close: Option<Arc<crate::tools::mcp::test_sync::CloseProbe>>,
}

impl McpProbeRegistry {
    /// Called by a native request owner that stays alive through Client cleanup.
    pub(super) async fn tool_catalog<P, V>(
        &self,
        read: ToolCatalogRead<'_>,
        prepare: P,
        verify: impl FnOnce() -> V,
    ) -> Result<Result<catalog_store::ToolWindow, McpProbeOutcome>, SettingsError>
    where
        P: Future<Output = Result<(), McpProbeOutcome>>,
        V: Future<Output = Result<(), SettingsError>>,
    {
        use McpProbeOutcome as O;
        let cancellation = read.cancellation;
        let deadline = read.deadline;
        let cancelled = async {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => O::Cancelled,
                () = tokio::time::sleep_until(deadline) => O::TimedOut,
            }
        };
        let mut cancelled = std::pin::pin!(cancelled);
        let stop = || {
            if cancellation.is_cancelled() {
                Some(O::Cancelled)
            } else if tokio::time::Instant::now() >= deadline {
                Some(O::TimedOut)
            } else {
                None
            }
        };
        if let Some(outcome) = stop() {
            return Ok(Err(outcome));
        }
        let publication = read.key.and_then(if read.mode == ToolCatalogMode::Read {
            CatalogPublication::capture
        } else {
            CatalogPublication::capture_refresh
        });
        let mut acquisition = None;
        let key = read.key;
        let mut cached = match key {
            Some(key) => catalog_store::first(key).await.map_err(SettingsError::Io)?,
            None => None,
        };
        if let Some(key) = read.key.filter(|_| cached.is_none()) {
            acquisition = Some(tokio::select! {
                biased;
                outcome = &mut cancelled => return Ok(Err(outcome)),
                guard = catalog_store::acquire(key) => guard.map_err(|_| SettingsError::ExecutionUnavailable)?,
            });
            cached = catalog_store::first(key).await.map_err(SettingsError::Io)?;
        }
        let _acquisition = acquisition;
        if let Some(snapshot) = cached {
            verify().await?;
            return Ok(stop().map_or(Ok(snapshot), Err));
        }
        let permit = tokio::select! {
            biased;
            outcome = &mut cancelled => return Ok(Err(outcome)),
            permit = self.capacity.clone().acquire_owned() => permit.expect("MCP probe capacity never closes"),
        };
        if let Some(outcome) = stop() {
            return Ok(Err(outcome));
        }
        let ticket = publication.as_ref().and_then(CatalogPublication::begin);
        if let Err(outcome) = prepare.await {
            return Ok(Err(outcome));
        }
        let outcome = self
            .discover_tool_catalog(read, publication, permit, cancelled, stop)
            .await;
        let snapshot = match outcome {
            Err(failure @ (O::SettlementFailed | O::Cancelled | O::TimedOut)) => {
                return Ok(Err(failure));
            }
            outcome => {
                verify().await?;
                match outcome {
                    Ok(snapshot) => snapshot,
                    Err(failure) => return Ok(Err(failure)),
                }
            }
        };
        if let Some(outcome) = stop() {
            return Ok(Err(outcome));
        }
        if let Some(ticket) = ticket {
            let signal = cancellation.clone();
            ticket
                .publish_management(snapshot.clone(), move || {
                    signal.is_cancelled() || tokio::time::Instant::now() >= deadline
                })
                .await
                .map_err(SettingsError::Io)?;
            if let Some(outcome) = stop() {
                return Ok(Err(outcome));
            }
        }
        let budget = if key.is_some_and(|key| catalog_store::retained(key, snapshot.version)) {
            crate::tools::mcp::catalog::TOOL_PAGE_BYTES
        } else {
            crate::app_server::transport::MAX_MESSAGE_BYTES
        };
        Ok(Ok(snapshot.window(0, budget)))
    }

    async fn discover_tool_catalog(
        &self,
        read: ToolCatalogRead<'_>,
        publication: Option<CatalogPublication>,
        permit: tokio::sync::OwnedSemaphorePermit,
        cancelled: impl Future<Output = McpProbeOutcome>,
        stop: impl FnOnce() -> Option<McpProbeOutcome>,
    ) -> Result<Arc<McpCatalogSnapshot>, McpProbeOutcome> {
        use McpProbeOutcome as O;
        let connected = connect_probe(
            read.id,
            read.binding,
            read.workspace,
            read.cancellation,
            read.deadline,
            publication,
        )
        .await;
        let (outcome, runtime) = match connected {
            Ok(runtime) => {
                #[cfg(test)]
                if let Some(close) = read.close {
                    runtime.install_close_probe(close);
                }
                let epoch = runtime.change_epoch();
                let discovered = tokio::select! {
                    biased;
                    outcome = cancelled => Err(outcome),
                    result = async {
                        if read.mode == ToolCatalogMode::Probe {
                            runtime.probe_tools().await
                        } else {
                            runtime.discover().await.map(Some)
                        }
                    } => result.map_err(|_| O::ListFailed).and_then(|catalog| catalog.ok_or(O::Incomplete)),
                };
                if runtime.close().await.is_err() {
                    (Err(O::SettlementFailed), Some(runtime))
                } else if let Some(outcome) = stop() {
                    (Err(outcome), None)
                } else if epoch != runtime.change_epoch() {
                    (Err(O::ListFailed), None)
                } else {
                    (
                        discovered.map(|discovery| McpCatalogSnapshot::new(Arc::new(discovery))),
                        None,
                    )
                }
            }
            Err(outcome) => (Err(outcome), None),
        };
        if matches!(outcome, Err(O::SettlementFailed)) {
            self.unsettled
                .lock()
                .expect("MCP probe settlement")
                .push(UnsettledProbe {
                    id: read.id.as_str().chars().take(128).collect(),
                    _runtime: runtime,
                    _permit: permit,
                });
        } else {
            drop(permit);
        }
        outcome
    }

    async fn probe_inventory<V>(
        &self,
        read: ToolCatalogRead<'_>,
        kind: CatalogKind,
        reading_scope: &[u8],
        verify: impl FnOnce() -> V,
    ) -> Result<(McpProbeOutcome, Option<CatalogPage>), SettingsError>
    where
        V: Future<Output = Result<(), SettingsError>>,
    {
        use McpProbeOutcome as O;
        let key = read.key.map(|key| key.inventory(kind));
        let stopped = || {
            // The connection owner also cancels its signal on deadline expiry.
            if tokio::time::Instant::now() >= read.deadline {
                Some(O::TimedOut)
            } else if read.cancellation.is_cancelled() {
                Some(O::Cancelled)
            } else {
                None
            }
        };
        if let Some(outcome) = stopped() {
            return Ok((outcome, None));
        }
        if let CatalogKind::ResourcesPage(cursor) | CatalogKind::TemplatesPage(cursor) = kind {
            let key = key.ok_or(SettingsError::CatalogExpired)?;
            let page = catalog_store::inventory_continuation(key, reading_scope, cursor)
                .await
                .map_err(SettingsError::Io)?
                .ok_or(SettingsError::CatalogExpired)?;
            verify().await?;
            return Ok(stopped().map_or((O::Reachable, Some(page)), |outcome| (outcome, None)));
        }
        let permit = self
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| SettingsError::Invalid)?;
        let publication = key.and_then(CatalogPublication::capture_refresh);
        let ticket = publication.as_ref().and_then(CatalogPublication::begin);
        if key.is_some() && ticket.is_none() {
            return Ok((O::Incomplete, None));
        }
        let cursor = ticket
            .as_ref()
            .map(|ticket| ticket.inventory_cursor(reading_scope));
        let connected = connect_probe(
            read.id,
            read.binding,
            read.workspace,
            read.cancellation,
            read.deadline,
            publication,
        )
        .await;
        let result = match &connected {
            Ok(runtime) => {
                #[cfg(test)]
                if let Some(close) = read.close {
                    runtime.install_close_probe(close);
                }
                inspect_and_close(
                    runtime,
                    read.cancellation,
                    read.deadline,
                    Box::pin(runtime.catalog_inventory(kind, cursor)),
                )
                .await
            }
            Err(outcome) => Err(outcome.clone()),
        };
        if matches!(result, Err(O::SettlementFailed)) {
            self.unsettled
                .lock()
                .expect("MCP probe settlement")
                .push(UnsettledProbe {
                    id: read.id.as_str().chars().take(128).collect(),
                    _runtime: connected.ok(),
                    _permit: permit,
                });
            return Ok((O::SettlementFailed, None));
        }
        if let Err(outcome @ (O::Cancelled | O::TimedOut)) = result {
            return Ok((outcome, None));
        }
        verify().await?;
        if let Some(outcome) = stopped() {
            return Ok((outcome, None));
        }
        let inventory = match result {
            Err(outcome) => return Ok((outcome, None)),
            Ok(Err(InventoryError::ListFailed)) => return Ok((O::ListFailed, None)),
            Ok(Err(InventoryError::Incomplete)) => return Ok((O::Incomplete, None)),
            Ok(Err(InventoryError::ItemTooLarge)) => {
                return Err(SettingsError::CatalogItemTooLarge);
            }
            Ok(Ok(inventory)) => inventory,
        };
        if let Some(ticket) = ticket
            && !ticket.publish_inventory(inventory.tail, || stopped().is_some())
        {
            return Ok((stopped().unwrap_or(O::Incomplete), None));
        }
        Ok((O::Reachable, Some(inventory.first)))
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum McpProbeOutcome {
    Reachable,
    PreparationFailed,
    ConnectionFailed,
    /// Connected, but no complete observation is available. Restart mcp/catalog.
    Incomplete,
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

pub(super) struct CancelOnDrop(pub(super) CancellationSignal);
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
    let cancellation = owner.resource_io.child();
    let _cancel = CancelOnDrop(cancellation.clone());
    #[cfg(test)]
    let close = CLOSE_PROBES
        .lock()
        .unwrap()
        .remove(&owner.sources.config_path);
    tokio::spawn(async move {
        let _request_owner = request_owner;
        let deadline = tokio::time::Instant::now()
            + match query {
                Some(_) => crate::tools::deadline::DEFAULT_TOOL_HARD_DEADLINE,
                None => PROBE_TIMEOUT,
            };
        let (mut binding, workspace, resolve_scope) = capture_for_probe(
            owner.clone(),
            target.clone(),
            id.clone(),
            revision.clone(),
            resolve_scope,
        )
        .await?;
        let check_id = id.clone();
        let check_revision = revision.clone();
        let scope = workspace.execution_scope().cloned();
        let isolation = owner.runtime_root().to_path_buf();
        let reading_scope =
            serde_json::to_vec(&(&target, &revision)).expect("catalog scope encodes");
        let verify = move || async move {
            tokio::task::spawn_blocking(move || {
                if target.workspace().is_some()
                    && scope.is_none()
                    && resolve_scope(&target)?.is_some()
                {
                    return Err(SettingsError::ExecutionUnavailable);
                }
                capture(&owner, &target, &check_id, &check_revision, scope.as_ref()).map(|_| ())
            })
            .await
            .map_err(|error| SettingsError::Io(std::io::Error::other(error)))?
        };
        if let Some(scope) = workspace.execution_scope() {
            crate::tools::mcp::hydrate_client_credentials_with_scope_until(
                &id,
                &mut binding,
                scope,
                deadline.into_std(),
                &cancellation,
            )
            .await;
        }
        let read = ToolCatalogRead {
            id: &id,
            binding: &binding,
            workspace: &workspace,
            key: CatalogKey::for_source(&isolation, &id, &binding, &workspace),
            mode: if query.is_none() {
                ToolCatalogMode::Probe
            } else {
                ToolCatalogMode::Read
            },
            cancellation: &cancellation,
            deadline,
            #[cfg(test)]
            close,
        };
        let (outcome, page) = match query {
            None | Some(CatalogKind::Tools | CatalogKind::ToolsPage(_)) => {
                query_tool_catalog(&registry, read, query, &reading_scope, verify).await?
            }
            Some(kind) => {
                registry
                    .probe_inventory(read, kind, &reading_scope, verify)
                    .await?
            }
        };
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

async fn capture_for_probe<F>(
    owner: UserConfigManager,
    target: SourceTarget,
    id: McpServerId,
    revision: String,
    resolve_scope: F,
) -> Result<(crate::tools::mcp::McpServerBinding, Workspace, F), SettingsError>
where
    F: Fn(&SourceTarget) -> Result<Option<SessionExecutionScope>, SettingsError> + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let execution = resolve_scope(&target)?;
        let (binding, workspace) = capture(&owner, &target, &id, &revision, execution.as_ref())?;
        Ok((binding, workspace, resolve_scope))
    })
    .await
    .map_err(|error| SettingsError::Io(std::io::Error::other(error)))?
}

async fn query_tool_catalog<V>(
    registry: &McpProbeRegistry,
    read: ToolCatalogRead<'_>,
    query: Option<CatalogKind>,
    reading_scope: &[u8],
    verify: impl FnOnce() -> V,
) -> Result<(McpProbeOutcome, Option<CatalogPage>), SettingsError>
where
    V: Future<Output = Result<(), SettingsError>>,
{
    let key = read.key;
    if let Some(CatalogKind::ToolsPage(cursor)) = query {
        // Never reconnect to continue an evicted, replaced or edited snapshot.
        verify().await?;
        let key = key.ok_or(SettingsError::CatalogExpired)?;
        let domain = key.cursor_digest(reading_scope);
        if cursor.domain != domain {
            return Err(SettingsError::CatalogExpired);
        }
        let window = catalog_store::continuation(key, cursor.version, cursor.offset as usize)
            .await
            .map_err(SettingsError::Io)?
            .ok_or(SettingsError::CatalogExpired)?;
        return tool_inventory_result(window, Some(domain));
    }
    match registry
        .tool_catalog(read, std::future::ready(Ok(())), verify)
        .await?
    {
        Ok(window) if query.is_some() => {
            let domain = key
                .filter(|key| catalog_store::retained(*key, window.version))
                .map(|key| key.cursor_digest(reading_scope));
            tool_inventory_result(window, domain)
        }
        Ok(_) => Ok((McpProbeOutcome::Reachable, None)),
        Err(failure) => Ok((failure, None)),
    }
}

fn tool_inventory_result(
    window: catalog_store::ToolWindow,
    domain: Option<[u8; 32]>,
) -> Result<(McpProbeOutcome, Option<CatalogPage>), SettingsError> {
    if !window.capabilities.tools {
        return Ok((McpProbeOutcome::ListFailed, None));
    }
    let page = tools_inventory(window, domain).map_err(|_| SettingsError::CatalogItemTooLarge)?;
    Ok((McpProbeOutcome::Reachable, Some(page)))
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

pub(super) fn capture_plugin(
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

async fn connect_probe(
    id: &McpServerId,
    binding: &crate::tools::mcp::McpServerBinding,
    workspace: &Workspace,
    cancellation: &CancellationSignal,
    deadline: tokio::time::Instant,
    publication: Option<CatalogPublication>,
) -> Result<Arc<McpServerRuntime>, McpProbeOutcome> {
    use McpProbeOutcome as O;
    let connect = McpServerRuntime::connect_owned(
        OwnedConnect::new(
            id,
            binding,
            workspace,
            Arc::new(McpInvalidationState::new()),
            cancellation.clone(),
        )
        .with_catalog_publication(publication),
    );
    let (state, connected) = Box::pin(await_owned(
        connect,
        cancellation,
        tokio::time::sleep_until(deadline),
    ))
    .await;
    connected.map_err(|error| match (error, state) {
        (crate::tools::mcp::McpError::PhysicalSettlement(_), _) => O::SettlementFailed,
        (_, ProbeState::TimedOut) => O::TimedOut,
        (_, ProbeState::Cancelled) => O::Cancelled,
        _ => O::ConnectionFailed,
    })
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

async fn inspect_and_close<T>(
    runtime: &McpServerRuntime,
    cancellation: &CancellationSignal,
    deadline: tokio::time::Instant,
    inspect: impl Future<Output = T>,
) -> Result<T, McpProbeOutcome> {
    use McpProbeOutcome as O;
    let epoch = runtime.change_epoch();
    let result = tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(O::Cancelled),
        () = tokio::time::sleep_until(deadline) => Err(O::TimedOut),
        () = runtime.wait_for_change(epoch) => Err(O::Incomplete),
        result = inspect => Ok(result),
    };
    // Never expose a generation until physical cleanup and the epoch fence settle.
    if runtime.close().await.is_err() {
        Err(O::SettlementFailed)
    } else if tokio::time::Instant::now() >= deadline {
        Err(O::TimedOut)
    } else if cancellation.is_cancelled() {
        Err(O::Cancelled)
    } else if runtime.change_epoch() != epoch || runtime.inventory_invalidated() {
        Err(O::Incomplete)
    } else {
        result
    }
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
    async fn catalog_misses_share_acquisition_and_hits_bypass_physical_capacity() {
        use crate::tools::mcp::test_sync::CloseProbe;
        use std::future::ready;

        let fixture = HttpFixture::start(HttpFixtureControl::default()).await;
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(directory.path()).unwrap();
        let registry = McpProbeRegistry::default();
        let binding = fixture.binding();
        let id = McpServerId::new("one-acquisition");
        let key = CatalogKey::for_source(directory.path(), &id, &binding, &workspace).unwrap();
        let owner_cancel = CancellationSignal::new();
        let waiter_cancel = CancellationSignal::new();
        let refresh_cancel = CancellationSignal::new();
        let read = |cancellation, close, refresh| ToolCatalogRead {
            id: &id,
            binding: &binding,
            workspace: &workspace,
            key: Some(key),
            mode: ToolCatalogMode::listing(refresh),
            cancellation,
            deadline: tokio::time::Instant::now() + PROBE_TIMEOUT,
            close,
        };
        let close = Arc::new(CloseProbe::parking());
        let first = registry.tool_catalog(
            read(&owner_cancel, Some(close.clone()), false),
            ready(Ok(())),
            || ready(Ok(())),
        );
        tokio::pin!(first);
        tokio::select! {
            () = close.wait_entered() => {}
            _ = &mut first => panic!("the snapshot cannot publish before physical close"),
        }
        assert!(catalog_store::get(key).is_none());
        let read_cached = |cancellation, refresh| {
            registry.tool_catalog(
                read(cancellation, None, refresh),
                async { panic!("this request should never begin physical work") },
                || ready(Ok(())),
            )
        };
        let cancelled = read_cached(&waiter_cancel, false);
        let waiting = read_cached(&owner_cancel, false);
        tokio::pin!(cancelled, waiting);
        assert!(futures_util::poll!(&mut cancelled).is_pending());
        assert!(futures_util::poll!(&mut waiting).is_pending());
        waiter_cancel.cancel();
        assert!(matches!(
            cancelled.await.unwrap(),
            Err(McpProbeOutcome::Cancelled)
        ));
        close.release();
        let snapshot = first.await.unwrap().unwrap();
        assert_eq!(snapshot.version, waiting.await.unwrap().unwrap().version);

        let _physical_capacity = registry
            .capacity
            .clone()
            .try_acquire_many_owned(u32::try_from(PROBE_CAPACITY).unwrap())
            .unwrap();
        assert_eq!(
            snapshot.version,
            read_cached(&owner_cancel, false)
                .await
                .unwrap()
                .unwrap()
                .version
        );
        let refresh = read_cached(&refresh_cancel, true);
        tokio::pin!(refresh);
        assert!(futures_util::poll!(&mut refresh).is_pending());
        refresh_cancel.cancel();
        assert!(matches!(
            refresh.await.unwrap(),
            Err(McpProbeOutcome::Cancelled)
        ));
        assert!(catalog_store::get(key).is_none());
        fixture.shutdown().await;
    }

    #[tokio::test]
    async fn queued_refresh_revokes_before_wait_and_cancel_keeps_the_catalog_revoked() {
        use std::future::ready;

        let fixture = HttpFixture::start(HttpFixtureControl::default()).await;
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(directory.path()).unwrap();
        let registry = McpProbeRegistry::default();
        let binding = fixture.binding();
        let id = McpServerId::new("queued-refresh");
        let key = CatalogKey::for_source(directory.path(), &id, &binding, &workspace).unwrap();
        let cancellation = CancellationSignal::new();
        let read = |refresh| ToolCatalogRead {
            id: &id,
            binding: &binding,
            workspace: &workspace,
            key: Some(key),
            mode: ToolCatalogMode::listing(refresh),
            cancellation: &cancellation,
            deadline: tokio::time::Instant::now() + PROBE_TIMEOUT,
            close: None,
        };
        registry
            .tool_catalog(read(false), ready(Ok(())), || ready(Ok(())))
            .await
            .unwrap()
            .unwrap();
        let old = catalog_store::get(key).unwrap();
        let gate = catalog_store::acquire(key).await.unwrap();
        let late = CatalogPublication::capture(key).unwrap().begin().unwrap();
        let refresh = registry.tool_catalog(
            read(true),
            async { panic!("refresh must queue behind the held gate") },
            || ready(Ok(())),
        );
        tokio::pin!(refresh);
        assert!(futures_util::poll!(&mut refresh).is_pending());
        assert!(catalog_store::get(key).is_none());
        late.publish(old, || false);
        assert!(catalog_store::get(key).is_none());
        cancellation.cancel();
        assert!(matches!(
            refresh.await.unwrap(),
            Err(McpProbeOutcome::Cancelled)
        ));
        assert!(catalog_store::get(key).is_none());
        drop(gate);
        assert_eq!(fixture.control.catalog_reads(), 1);
        fixture.shutdown().await;
    }

    #[tokio::test]
    async fn concurrent_refreshes_share_only_observations_started_after_revocation() {
        use crate::tools::mcp::test_sync::CloseProbe;
        use std::future::ready;

        let fixture = HttpFixture::start(HttpFixtureControl::default()).await;
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(directory.path()).unwrap();
        let registry = McpProbeRegistry::default();
        let binding = fixture.binding();
        let id = McpServerId::new("concurrent-refresh");
        let key = CatalogKey::for_source(directory.path(), &id, &binding, &workspace).unwrap();
        let cancellation = CancellationSignal::new();
        let read = |close| ToolCatalogRead {
            id: &id,
            binding: &binding,
            workspace: &workspace,
            key: Some(key),
            mode: ToolCatalogMode::Refresh,
            cancellation: &cancellation,
            deadline: tokio::time::Instant::now() + PROBE_TIMEOUT,
            close,
        };
        let close = Arc::new(CloseProbe::parking());
        let first =
            registry.tool_catalog(read(Some(close.clone())), ready(Ok(())), || ready(Ok(())));
        tokio::pin!(first);
        tokio::select! {
            () = close.wait_entered() => {}
            _ = &mut first => panic!("first refresh must still own the gate"),
        }
        let second = registry.tool_catalog(read(None), ready(Ok(())), || ready(Ok(())));
        let third = registry.tool_catalog(
            read(None),
            async { panic!("queued refreshes can share a newer discovery") },
            || ready(Ok(())),
        );
        tokio::pin!(second, third);
        assert!(futures_util::poll!(&mut second).is_pending());
        assert!(futures_util::poll!(&mut third).is_pending());
        close.release();
        let before_revocation = first.await.unwrap().unwrap();
        assert!(catalog_store::get(key).is_none());
        let after_revocation = second.await.unwrap().unwrap();
        assert_ne!(before_revocation.version, after_revocation.version);
        assert_eq!(
            after_revocation.version,
            third.await.unwrap().unwrap().version
        );
        assert_eq!(fixture.control.catalog_reads(), 2);
        fixture.shutdown().await;
    }

    #[tokio::test]
    async fn failed_refresh_revokes_the_cached_catalog() {
        use std::future::ready;

        let fixture = HttpFixture::start(HttpFixtureControl::default()).await;
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(directory.path()).unwrap();
        let registry = McpProbeRegistry::default();
        let binding = fixture.binding();
        let id = McpServerId::new("failed-refresh");
        let key = CatalogKey::for_source(directory.path(), &id, &binding, &workspace).unwrap();
        let cancellation = CancellationSignal::new();
        let read = |refresh| ToolCatalogRead {
            id: &id,
            binding: &binding,
            workspace: &workspace,
            key: Some(key),
            mode: ToolCatalogMode::listing(refresh),
            cancellation: &cancellation,
            deadline: tokio::time::Instant::now() + PROBE_TIMEOUT,
            close: None,
        };
        registry
            .tool_catalog(read(false), ready(Ok(())), || ready(Ok(())))
            .await
            .unwrap()
            .unwrap();
        let old = catalog_store::get(key).unwrap();
        let late = CatalogPublication::capture(key).unwrap().begin().unwrap();
        assert!(matches!(
            registry
                .tool_catalog(
                    read(true),
                    ready(Err(McpProbeOutcome::PreparationFailed)),
                    || ready(Ok(()))
                )
                .await
                .unwrap(),
            Err(McpProbeOutcome::PreparationFailed)
        ));
        late.publish(old.clone(), || false);
        assert!(catalog_store::get(key).is_none());
        let replacement = registry
            .tool_catalog(read(false), ready(Ok(())), || ready(Ok(())))
            .await
            .unwrap()
            .unwrap();
        assert_ne!(old.version, replacement.version);
        assert_eq!(fixture.control.catalog_reads(), 2);
        fixture.shutdown().await;
    }

    #[tokio::test]
    async fn committed_mcp_edit_revokes_the_catalog_but_a_conflict_does_not() {
        use super::super::configuration::settings::SourceMutation;

        let fixture = HttpFixture::start(HttpFixtureControl::default()).await;
        let directory = tempfile::tempdir().unwrap();
        let owner = owner(directory.path());
        let target = SourceTarget::User;
        let id = McpServerId::new("edit");
        let revision = write(
            &owner,
            &target,
            &format!("[mcp_servers.edit]\nurl = {:?}\n", fixture.endpoint),
        );
        let (binding, workspace) = capture(&owner, &target, &id, &revision, None).unwrap();
        let key = CatalogKey::for_source(owner.runtime_root(), &id, &binding, &workspace).unwrap();
        let publication = CatalogPublication::capture(key).unwrap();
        let result = probe_query(
            owner.clone(),
            target.clone(),
            |_| Ok(None),
            id.clone(),
            revision.clone(),
            Some(crate::tools::mcp::catalog::CatalogKind::Tools),
            (),
            Arc::default(),
        )
        .await
        .unwrap();
        assert_eq!(result.outcome, McpProbeOutcome::Reachable);
        let mutation = || SourceMutation::Mcp {
            id: id.clone(),
            authored: None,
        };
        assert!(matches!(
            owner.write_source_settings(&target, "stale", mutation()),
            Err(SettingsError::Conflict { .. })
        ));
        assert!(catalog_store::get(key).is_some());
        owner
            .write_source_settings(&target, &revision, mutation())
            .unwrap();
        assert!(catalog_store::get(key).is_none());
        assert!(publication.begin().is_none());
        fixture.shutdown().await;
    }

    #[tokio::test]
    async fn incomplete_probe_then_full_catalog_pages_one_complete_observation() {
        use crate::tools::mcp::catalog::TOOL_PAGE_BYTES;
        const TOTAL: usize = 1025;
        let mut control = HttpFixtureControl::default();
        control.paginated_tools = Some(TOTAL);
        let fixture = HttpFixture::start(control).await;
        let temp = tempfile::tempdir().unwrap();
        let owner = owner(temp.path());
        let id = McpServerId::new("large");
        let target = SourceTarget::User;
        let revision = write(
            &owner,
            &target,
            &format!("[mcp_servers.large]\nurl = {:?}\n", fixture.endpoint),
        );
        let (binding, workspace) = capture(&owner, &target, &id, &revision, None).unwrap();
        let key = CatalogKey::for_source(owner.runtime_root(), &id, &binding, &workspace).unwrap();
        let registry = Arc::new(McpProbeRegistry::default());
        let read = |kind| {
            probe_query(
                owner.clone(),
                target.clone(),
                |_| Ok(None),
                id.clone(),
                revision.clone(),
                kind,
                (),
                registry.clone(),
            )
        };
        let probe = read(None).await.unwrap();
        assert_eq!(probe.outcome, McpProbeOutcome::Incomplete);
        assert!(probe.page.is_none());
        assert!(catalog_store::get(key).is_none());
        let probed = fixture.control.catalog_reads();
        assert!(probed > 0 && probed < 65);
        let mut result = read(Some(CatalogKind::Tools)).await.unwrap();
        assert_eq!(fixture.control.catalog_reads(), probed + 65);
        let first = result.page.as_ref().unwrap().next.unwrap();
        let mut names = Vec::new();
        loop {
            assert_eq!(result.outcome, McpProbeOutcome::Reachable);
            let page = result.page.unwrap();
            assert!(serde_json::to_vec(&page).unwrap().len() <= TOOL_PAGE_BYTES);
            assert_ne!(page.tools.len(), 0);
            names.extend(page.tools.into_iter().map(|tool| tool.name));
            let Some(cursor) = page.next else { break };
            assert_eq!(cursor.version, first.version);
            assert_eq!(cursor.offset as usize, names.len());
            let kind = CatalogKind::ToolsPage(cursor);
            let encoded = serde_json::to_vec(&kind).unwrap();
            result = read(Some(serde_json::from_slice(&encoded).unwrap()))
                .await
                .unwrap();
        }
        assert_eq!(
            names,
            (0..TOTAL)
                .map(|index| format!("tool_{index:05}"))
                .collect::<Vec<_>>()
        );
        let mut foreign = first;
        foreign.domain[0] ^= 1;
        assert!(matches!(
            read(Some(CatalogKind::ToolsPage(foreign))).await,
            Err(SettingsError::CatalogExpired)
        ));
        CatalogPublication::capture(key).unwrap().invalidate();
        assert!(matches!(
            read(Some(CatalogKind::ToolsPage(first))).await,
            Err(SettingsError::CatalogExpired)
        ));
        assert_eq!(fixture.control.catalog_reads(), probed + 65);
        assert_eq!(fixture.control.accepted_calls(), 0);
        assert!(registry.is_settled());
        fixture.shutdown().await;
    }

    #[tokio::test]
    async fn catalog_deadline_expires_while_a_remote_page_is_pending() {
        let control = HttpFixtureControl::default();
        control.hold_catalog();
        let fixture = HttpFixture::start(control).await;
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(directory.path()).unwrap();
        let registry = McpProbeRegistry::default();
        let binding = fixture.binding();
        let id = McpServerId::new("held-catalog");
        let key = CatalogKey::for_source(directory.path(), &id, &binding, &workspace).unwrap();
        let cancellation = CancellationSignal::new();
        let read = ToolCatalogRead {
            id: &id,
            binding: &binding,
            workspace: &workspace,
            key: Some(key),
            mode: ToolCatalogMode::Read,
            cancellation: &cancellation,
            deadline: tokio::time::Instant::now() + PROBE_TIMEOUT,
            close: None,
        };
        let listing = registry.tool_catalog(read, std::future::ready(Ok(())), || {
            std::future::ready(Ok(()))
        });
        tokio::pin!(listing);
        tokio::select! {
            _ = &mut listing => panic!("peer did not hold the listing"),
            () = fixture.control.wait_catalog(1) => {},
        }
        tokio::time::pause();
        tokio::time::advance(PROBE_TIMEOUT + Duration::from_secs(1)).await;
        tokio::time::resume();
        fixture.control.release_catalog();
        assert!(matches!(
            listing.await.unwrap(),
            Err(McpProbeOutcome::TimedOut)
        ));
        assert!(catalog_store::get(key).is_none());
        assert!(registry.is_settled());
        fixture.shutdown().await;
    }

    struct InventoryFixture {
        _temporary: tempfile::TempDir,
        owner: UserConfigManager,
        revision: String,
        state: crate::tools::mcp::fixture::resources::ResourceFixtureState,
        server: tokio::task::JoinHandle<()>,
        registry: Arc<McpProbeRegistry>,
    }

    impl InventoryFixture {
        async fn start(cursor: Option<&str>, inventory_pages: usize) -> Self {
            use crate::tools::mcp::fixture::FixtureServer;
            use rmcp::transport::streamable_http_server::{
                StreamableHttpServerConfig, StreamableHttpService,
                session::local::LocalSessionManager,
            };
            let fixture = FixtureServer {
                resources_supported: true,
                tools_empty: true,
                resource_state: crate::tools::mcp::fixture::resources::ResourceFixtureState {
                    first_cursor: cursor.map(str::to_owned),
                    inventory_pages,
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
                &format!(
                    "[mcp_servers.inventory]\nurl = 'http://{address}/mcp'\nheaders = {{ 'X-Inventory' = 'inventory-secret' }}\n"
                ),
            );
            Self {
                _temporary: temporary,
                owner,
                revision,
                state,
                server,
                registry: Arc::default(),
            }
        }

        async fn read(&self, kind: CatalogKind) -> Result<McpProbeResult, SettingsError> {
            let encoded = serde_json::to_vec(&kind).unwrap();
            probe_query(
                self.owner.clone(),
                SourceTarget::User,
                |_| Ok(None),
                McpServerId::new("inventory"),
                self.revision.clone(),
                Some(serde_json::from_slice(&encoded).unwrap()),
                (),
                self.registry.clone(),
            )
            .await
        }

        async fn shutdown(self, lists: usize, templates: usize) {
            use std::sync::atomic::Ordering;
            assert_eq!(self.state.lists.load(Ordering::SeqCst), lists);
            assert_eq!(self.state.templates.load(Ordering::SeqCst), templates);
            assert_eq!(self.state.reads.load(Ordering::SeqCst), 0);
            assert!(self.registry.is_settled());
            self.server.abort();
            assert!(self.server.await.unwrap_err().is_cancelled());
        }
    }

    #[tokio::test]
    async fn public_catalog_finishes_remote_pagination_before_closing_one_native_owner() {
        for (cursor, count) in [("", 2), ("too-many", 130), ("oversized", 2)] {
            let fixture = InventoryFixture::start(Some(cursor), 0).await;
            let result = fixture.read(CatalogKind::Resources).await.unwrap();
            assert_eq!(result.outcome, McpProbeOutcome::Reachable);
            let page = result.page.unwrap();
            if cursor == "oversized" {
                assert_eq!(page.resources.len(), 1);
                let next = fixture
                    .read(CatalogKind::ResourcesPage(page.next.unwrap()))
                    .await
                    .unwrap()
                    .page
                    .unwrap();
                assert_eq!(next.resources.len(), 1);
                assert_eq!(
                    next.resources[0].description.as_ref().unwrap().len(),
                    128 * 1024
                );
                assert!(next.next.is_none());
            } else {
                assert_eq!(page.resources.len(), count);
                assert!(page.next.is_none());
            }
            fixture.shutdown(2, 0).await;
        }
    }

    #[tokio::test]
    async fn inventory_cycles_and_invalid_cursors_never_publish_a_prefix() {
        let long = "x".repeat(4097);
        for (cursor, pages, requests) in [
            ("cycle", 0, 2),
            (&*long, 0, 1),
            ("inventory-page-1", 35, 35),
        ] {
            let fixture = InventoryFixture::start(Some(cursor), pages).await;
            let result = fixture.read(CatalogKind::Resources).await.unwrap();
            assert_eq!(result.outcome, McpProbeOutcome::ListFailed);
            assert!(result.page.is_none());
            fixture.shutdown(requests, 0).await;
        }
    }

    #[tokio::test]
    async fn inventory_publication_requires_current_authority_and_time_after_close() {
        use crate::tools::mcp::test_sync::CloseProbe;
        for expected in [McpProbeOutcome::Incomplete, McpProbeOutcome::TimedOut] {
            let fixture = InventoryFixture::start(Some("oversized"), 0).await;
            let close = Arc::new(CloseProbe::parking());
            install_close_probe(fixture.owner.sources.config_path.clone(), close.clone());
            let result = {
                let query = fixture.read(CatalogKind::Resources);
                tokio::pin!(query);
                tokio::select! {
                    () = close.wait_entered() => (),
                    result = &mut query => panic!("inventory settled before close: {result:?}"),
                }
                if expected == McpProbeOutcome::Incomplete {
                    catalog_store::invalidate_definition(
                        fixture.owner.runtime_root(),
                        &McpServerId::new("inventory"),
                        None,
                    );
                } else {
                    tokio::time::pause();
                    tokio::time::advance(crate::tools::deadline::DEFAULT_TOOL_HARD_DEADLINE).await;
                    tokio::time::resume();
                }
                close.release();
                query.await.unwrap()
            };
            assert_eq!(result.outcome, expected);
            assert!(result.page.is_none());
            fixture.shutdown(2, 0).await;
        }
    }

    #[tokio::test]
    async fn resource_and_template_pages_are_local_redacted_and_authority_bound() {
        use crate::tools::mcp::catalog::TOOL_PAGE_BYTES;
        const PAGES: usize = 35;
        let fixture = InventoryFixture::start(None, PAGES).await;
        let mut cursors = Vec::new();
        for kind in [CatalogKind::Resources, CatalogKind::Templates] {
            let mut result = fixture.read(kind).await.unwrap();
            let first = result.page.as_ref().unwrap().next.unwrap();
            cursors.push(first);
            let mut names = Vec::new();
            loop {
                assert_eq!(result.outcome, McpProbeOutcome::Reachable);
                let page = result.page.unwrap();
                assert_eq!(page.kind, kind);
                let encoded = serde_json::to_string(&page).unwrap();
                assert!(encoded.len() <= TOOL_PAGE_BYTES);
                assert!(!encoded.contains("inventory-secret"));
                assert!(!encoded.contains("inventory-page-"));
                assert!(encoded.contains("<redacted>"));
                if kind == CatalogKind::Resources {
                    assert_eq!(page.templates.len(), 0);
                    names.extend(page.resources.into_iter().map(|entry| entry.name));
                } else {
                    assert_eq!(page.resources.len(), 0);
                    names.extend(page.templates.into_iter().map(|entry| entry.name));
                }
                let Some(cursor) = page.next else { break };
                assert_eq!(cursor.offset as usize, names.len());
                assert_eq!(cursor.domain, first.domain);
                assert_eq!(cursor.version, first.version);
                let request = if kind == CatalogKind::Resources {
                    CatalogKind::ResourcesPage(cursor)
                } else {
                    CatalogKind::TemplatesPage(cursor)
                };
                result = fixture.read(request).await.unwrap();
            }
            assert_eq!(
                names,
                (0..4 * PAGES)
                    .map(|index| format!("entry-{index}"))
                    .collect::<Vec<_>>()
            );
        }
        let [first, templates] = cursors[..] else {
            unreachable!()
        };
        assert_ne!(first.domain, templates.domain);
        let mut foreign = first;
        foreign.domain[0] ^= 1;
        let mut invalid = first;
        invalid.offset += 1;
        let mut stale = first;
        stale.version += 1;
        for cursor in [templates, foreign, invalid, stale] {
            assert!(matches!(
                fixture.read(CatalogKind::ResourcesPage(cursor)).await,
                Err(SettingsError::CatalogExpired)
            ));
        }
        // A template observation does not replace the resource observation.
        assert!(
            fixture
                .read(CatalogKind::ResourcesPage(first))
                .await
                .is_ok()
        );
        catalog_store::invalidate_definition(
            fixture.owner.runtime_root(),
            &McpServerId::new("inventory"),
            None,
        );
        assert!(matches!(
            fixture.read(CatalogKind::ResourcesPage(first)).await,
            Err(SettingsError::CatalogExpired)
        ));
        assert!(matches!(
            fixture.read(CatalogKind::TemplatesPage(templates)).await,
            Err(SettingsError::CatalogExpired)
        ));
        fixture.shutdown(PAGES, PAGES).await;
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
                    Box::pin(runtime.list_tools()),
                )
                .await
                .map_or_else(
                    |outcome| outcome,
                    |tools| {
                        tools.expect("fixture tool list");
                        McpProbeOutcome::Reachable
                    },
                )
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
        let task = tokio::spawn(async move {
            probe(owner, SourceTarget::User, id, revision)
                .await
                .unwrap()
                .outcome
        });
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

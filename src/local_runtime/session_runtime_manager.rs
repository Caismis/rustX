//! Process-local residency, separate from durable Session ownership and execution.
//!
//! One manager is allocated per `SessionController`; manager clones share its registry.
//! The durable controller retains no live runtime or registry. The registry mutex
//! protects only claim/publication transitions; no await or external work occurs
//! under it. Every transition task owns a terminal guard and an allocation guard.
//! Callers are watch receivers, never owners of the transition task. Dropping any
//! caller (including the claimant) leaves the flight running to terminal settlement.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use rustx_transcript::runtime::monotonic::{MonotonicClock, SystemMonotonicClock};
use tokio::sync::watch;

use super::composition::{LocalRuntimeDependencies, LocalSessionDriver};
use super::configuration::UserConfigManager;
use super::session::{SessionId, SessionNodeId};
use super::session_controller::SessionController;
use crate::credentials::CredentialSnapshot;
use crate::runtime::driver::SessionDriver;
use crate::runtime::identity::ConversationId;

mod bindings;
mod client;
mod configuration;
mod drain;
mod execution;
pub(crate) use bindings::FleetManager;
mod fleet_delivery;
mod peer;
pub(crate) use super::peer::PeerAuthority;
pub(crate) use peer::PeerSendError;
mod fleet_spawn;
pub mod resources;
pub(crate) use execution::standing_plugin_authority;
pub(crate) use fleet_spawn::{SpawnRequest, SpawnReview};
mod lifecycle;
mod model_selection;
#[cfg(feature = "issue-387-profile")]
mod retention_profile;
mod schedule;
mod schedule_catalog;
mod schedule_driver;
pub(crate) mod status;
#[cfg(all(test, feature = "mcp-fixture"))]
pub(crate) use execution::{AdmittedTestExecution, admitted_scope_for_workspace};
pub(crate) use execution::{
    ChildExecutionGrant, ChildExecutionRelay, ChildExecutionSettlement, OutputBinding,
    ReceiveExchange, RetainedPlugin, StandaloneExecution, StdioMcpBinding, UserSkillLease,
    WorkspaceDocumentSnapshot, workspace_entry,
};
pub use execution::{
    EndpointAdmission, ExecutionListener, LocalExecutionEndpoint, SessionExecutionScope,
};
pub use schedule_catalog::{ScheduleCatalogCursor, ScheduleCatalogPage};
mod session_inputs;
mod sessions;
pub(crate) mod submission;
pub(crate) use session_inputs::SessionInputError;
mod source_watch;

pub(crate) use client::ConfigurationObservationSource;
pub use client::ManagedView;
pub use configuration::SourceSettingsError;
pub(crate) use configuration::plugins::{PluginRefreshError, client_import, is_plugin_config};
pub(crate) use model_selection::ModelSelectionError;

pub(crate) enum SourceCatalogExecution {
    Session(Option<SessionId>),
    Workspace(SessionExecutionScope),
}

impl SourceCatalogExecution {
    pub(crate) fn scope(
        &self,
        manager: &SessionRuntimeManager,
        workspace: Option<&std::path::Path>,
    ) -> Result<Option<SessionExecutionScope>, RuntimeManagerError> {
        match self {
            Self::Session(session) => manager.source_catalog_scope(session.as_ref(), workspace),
            Self::Workspace(scope) => Ok(Some(scope.clone())),
        }
    }
}

/// Process-local live composition identity. Never a durable or transport identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
#[derive(schemars::JsonSchema)]
pub struct RuntimeIncarnationId(u64);

static NEXT_INCARNATION: AtomicU64 = AtomicU64::new(1);

/// Residency only; execution and interaction state remain runtime-owned.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub enum ResidencyState {
    Unloaded,
    Loading,
    Loaded,
    Unloading,
}

/// A terminal operation error shared verbatim by every waiter in its flight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeManagerError {
    ScheduleStore(rustx_session::StoreError),
    Client(crate::session_view::types::ViewError),
    SessionAlreadyResident {
        session_id: SessionId,
        resident_conversation: ConversationId,
        requested_conversation: ConversationId,
    },
    StaleIncarnation,
    ThreadArchived,
    LoadingCancelled,
    Draining,
    ResidencyCapacity,
    TransitionFailed(String),
}
impl std::fmt::Display for RuntimeManagerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ScheduleStore(error) => error.fmt(f),
            Self::Client(error) => write!(f, "{error:?}"),
            Self::SessionAlreadyResident {
                session_id,
                resident_conversation,
                requested_conversation,
            } => write!(
                f,
                "Session {session_id:?} already owns {resident_conversation:?}; cannot load {requested_conversation:?}"
            ),
            Self::ResidencyCapacity => f.write_str("runtime residency capacity exhausted"),
            Self::StaleIncarnation => f.write_str("runtime incarnation is no longer current"),
            Self::ThreadArchived => f.write_str("Thread is archived; unarchive before execution"),
            Self::LoadingCancelled => f.write_str("runtime loading was cancelled"),
            Self::Draining => f.write_str("runtime manager is draining"),
            Self::TransitionFailed(message) => message.fmt(f),
        }
    }
}
impl std::error::Error for RuntimeManagerError {}
fn error(e: impl std::fmt::Display) -> RuntimeManagerError {
    RuntimeManagerError::TransitionFailed(e.to_string())
}

#[derive(Clone, Debug)]
enum Outcome {
    Resident(Arc<ManagedRuntime>),
    WriterAbsent(Result<(), RuntimeManagerError>),
    RetirementUnproven(RuntimeManagerError),
}
impl Outcome {
    fn operation_result(self) -> Result<Option<Arc<ManagedRuntime>>, RuntimeManagerError> {
        match self {
            Self::Resident(runtime) => Ok(Some(runtime)),
            Self::WriterAbsent(result) => result.map(|()| None),
            Self::RetirementUnproven(error) => Err(error),
        }
    }
}
#[derive(Clone, Copy)]
enum WriterCertainty {
    Absent,
    Unproven,
}
type CompositionOutcome = Result<Option<Arc<ResidentRuntime>>, RuntimeManagerError>;

#[derive(Debug, Default)]
pub(crate) struct Initialization {
    cancellation: rustx_transcript::runtime::cancellation::CancellationSignal,
    control: Mutex<InitializationControl>,
}
#[derive(Debug, Default)]
struct InitializationControl {
    retirement_requested: bool,
    prepared_runtime: Option<SessionDriver>,
}
impl Initialization {
    fn request_retirement(&self) {
        let mut control = self.control.lock().expect("initialization control");
        control.retirement_requested = true;
        if control.prepared_runtime.is_none() {
            // A publisher cannot install a native control until this signal is
            // cancelled, and will observe the request before activation.
            self.cancellation.cancel();
        }
    }
    pub(crate) fn retire(&self) {
        let prepared = {
            let mut control = self.control.lock().expect("initialization control");
            control.retirement_requested = true;
            if control.prepared_runtime.is_none() {
                self.cancellation.cancel();
            }
            control.prepared_runtime.clone()
        };
        if let Some(runtime) = prepared {
            let _ = runtime.begin_initialization_retirement();
            self.cancellation.cancel();
        }
    }
    fn is_retiring(&self) -> bool {
        self.control
            .lock()
            .expect("initialization control")
            .retirement_requested
    }
    fn install_prepared(&self, runtime: SessionDriver) -> bool {
        let mut control = self.control.lock().expect("initialization control");
        assert!(control.prepared_runtime.replace(runtime).is_none());
        !control.retirement_requested
    }
    fn clear_prepared(&self) {
        self.control
            .lock()
            .expect("initialization control")
            .prepared_runtime = None;
    }
    #[cfg(test)]
    fn prepared_runtime(&self) -> Option<SessionDriver> {
        self.control
            .lock()
            .expect("initialization control")
            .prepared_runtime
            .clone()
    }
}

#[derive(Debug)]
struct Flight {
    startup: super::composition::McpInitialSubmission,
    initialization: Arc<Initialization>,
    prepares_runtime: std::sync::atomic::AtomicBool,
    local_admission: lifecycle::LocalRuntimeAdmission,
    target: std::sync::OnceLock<(SessionId, SessionNodeId)>,
    submission_restart: Mutex<Option<(SessionId, SessionNodeId)>>,
    result: watch::Sender<Option<Outcome>>,
}
impl Flight {
    fn new() -> Arc<Self> {
        Self::with_startup(super::composition::McpInitialSubmission::default())
    }
    fn with_startup(startup: super::composition::McpInitialSubmission) -> Arc<Self> {
        Arc::new(Self {
            startup,
            initialization: Arc::new(Initialization::default()),
            prepares_runtime: std::sync::atomic::AtomicBool::new(false),
            local_admission: lifecycle::LocalRuntimeAdmission::default(),
            target: std::sync::OnceLock::new(),
            submission_restart: Mutex::new(None),
            result: watch::channel(None).0,
        })
    }
    fn check_admission(
        &self,
        registry: &RegistryState,
        retirement_requested: bool,
    ) -> Result<(), RuntimeManagerError> {
        let target = self.target.get().expect("registered runtime preparation");
        if registry.draining
            || registry.retiring_sessions.contains(&target.0)
            || retirement_requested
        {
            return Err(RuntimeManagerError::LoadingCancelled);
        }
        Ok(())
    }

    fn with_admission<T>(
        &self,
        owner: &SessionRuntimeManager,
        decide: impl FnOnce() -> Result<T, RuntimeManagerError>,
    ) -> Result<T, RuntimeManagerError> {
        let registry = owner.registry.0.lock().expect("registry mutex");
        let control = self
            .initialization
            .control
            .lock()
            .expect("initialization control");
        self.check_admission(&registry, control.retirement_requested)?;
        decide()
    }

    fn cancel_loading(&self) {
        self.initialization.retire();
    }
    async fn wait(&self) -> Outcome {
        self.result
            .subscribe()
            .wait_for(Option::is_some)
            .await
            .expect("flight owns terminal sender")
            .as_ref()
            .expect("terminal result")
            .clone()
    }
}

#[derive(Debug)]
struct AcceptedSubmission {
    session: SessionId,
    node: SessionNodeId,
    intent: super::composition::SubmissionIntent,
    initialization: Mutex<Option<Arc<Initialization>>>,
}
impl AcceptedSubmission {
    fn bind(&self, initialization: &Arc<Initialization>) -> bool {
        let mut owner = self
            .initialization
            .lock()
            .expect("submission initialization");
        if owner
            .as_ref()
            .is_some_and(|owner| owner.is_retiring() || !Arc::ptr_eq(owner, initialization))
        {
            return false;
        }
        if initialization.is_retiring() {
            return false;
        }
        owner.get_or_insert_with(|| initialization.clone());
        true
    }
    fn is_cancelled(&self) -> bool {
        self.initialization
            .lock()
            .expect("submission initialization")
            .as_ref()
            .is_some_and(|owner| owner.is_retiring())
    }
    fn belongs_to(&self, initialization: &Arc<Initialization>) -> bool {
        self.initialization
            .lock()
            .expect("submission initialization")
            .as_ref()
            .is_some_and(|owner| Arc::ptr_eq(owner, initialization))
    }
}

pub(crate) struct SubmissionReceipt {
    accepted: Arc<AcceptedSubmission>,
    registry: Weak<RuntimeRegistry>,
}
impl Drop for SubmissionReceipt {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            registry
                .0
                .lock()
                .expect("registry mutex")
                .submission_receipts
                .retain(|receipt| {
                    receipt
                        .upgrade()
                        .is_some_and(|accepted| !Arc::ptr_eq(&accepted, &self.accepted))
                });
        }
    }
}

/// Non-owning incarnation identity. Only manager transitions own composition.
/// Holding this identity never prevents successful unload from releasing resources.
/// No production API lends or clones its runtime, host, or allocation authority.
#[derive(Debug)]
pub struct ManagedRuntime {
    conversation: ConversationId,
    incarnation: RuntimeIncarnationId,
    workspace_identity: String,
    resident: Weak<ResidentRuntime>,
    registry: Weak<RuntimeRegistry>,
}
impl ManagedRuntime {
    #[must_use]
    pub fn conversation_id(&self) -> &ConversationId {
        &self.conversation
    }
    #[must_use]
    pub const fn incarnation_id(&self) -> RuntimeIncarnationId {
        self.incarnation
    }
    #[must_use]
    pub fn workspace_identity(&self) -> &str {
        &self.workspace_identity
    }
    /// Create a non-owning native client handle for this incarnation.
    #[must_use]
    pub fn client(self: &Arc<Self>) -> ManagedView {
        ManagedView {
            runtime: Arc::downgrade(self),
        }
    }

    #[cfg(test)]
    fn inspect_runtime(&self) -> Option<SessionDriver> {
        self.resident.upgrade()?.shutdown_runtime()
    }
}

#[derive(Debug)]
struct ResidentRuntime {
    status_read: tokio::sync::Mutex<()>,
    status_wake: Arc<tokio::sync::Notify>,
    node: SessionNodeId,
    initialization: Arc<Initialization>,
    identity: Arc<ManagedRuntime>,
    composition: Mutex<Option<LocalSessionDriver>>,
    scheduled_wake: Arc<tokio::sync::Notify>,
    operations: watch::Sender<usize>,
    external: std::sync::atomic::AtomicUsize,
    activity: AtomicU64,
    idle: Mutex<Option<(u64, u64, u64)>>,
}

#[derive(Debug)]
pub(crate) struct RuntimeResidencyPin {
    registry: Weak<RuntimeRegistry>,
    resident: Weak<ResidentRuntime>,
    released: std::sync::atomic::AtomicBool,
}
impl RuntimeResidencyPin {
    pub(crate) fn release(&self) {
        if let Some(registry) = self.registry.upgrade() {
            let _state = registry.0.lock().expect("registry mutex");
            if !self.released.swap(true, Ordering::Relaxed)
                && let Some(resident) = self.resident.upgrade()
            {
                resident.external.fetch_sub(1, Ordering::Relaxed);
                resident.activity.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}
impl Drop for RuntimeResidencyPin {
    fn drop(&mut self) {
        self.release();
    }
}

/// The manager receives only residency policy, resolved by its composer.
#[derive(Clone, Debug)]
pub struct RuntimeResidencyPolicy {
    pub max_resident_runtimes: Option<usize>,
    pub idle_grace: std::time::Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeResidencyDiagnostics {
    pub loaded: usize,
    pub loading: usize,
    pub unloading: usize,
    pub storage_only: usize,
    pub schedule_commits: usize,
    pub schedule_reads: usize,
    pub schedule_drivers: usize,
    pub schedule_write_fenced: Vec<ConversationId>,
    pub active_roots: usize,
    pub residency_pins: usize,
    pub sessions: Vec<SessionResidencyDiagnostic>,
    pub admission_refusals: std::collections::BTreeMap<String, u64>,
    pub unload_failures: u64,
}
#[derive(
    Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct SessionResidencyDiagnostic {
    pub session_id: SessionId,
    pub conversation_id: ConversationId,
    pub residency: ResidencyState,
    pub incarnation: Option<RuntimeIncarnationId>,
    pub external_attachments: usize,
    pub operations: usize,
    pub active_root: bool,
    pub idle_for_ms: Option<u64>,
    pub idle_remaining_seconds: Option<rustx_execution_protocol::Seconds>,
}

impl ResidentRuntime {
    async fn settle_operations(&self) {
        self.operations
            .subscribe()
            .wait_for(|count| *count == 0)
            .await
            .expect("resident owns operation drain");
    }

    async fn release_composition(&self) {
        let _status_read = self.status_read.lock().await;
        self.composition.lock().expect("composition mutex").take();
    }

    fn try_observation_runtime(&self) -> Option<SessionDriver> {
        self.composition
            .try_lock()
            .ok()?
            .as_ref()
            .map(|c| c.runtime().clone())
    }
    fn shutdown_runtime(&self) -> Option<SessionDriver> {
        self.composition
            .lock()
            .expect("composition mutex")
            .as_ref()
            .map(|c| c.runtime().clone())
    }
}

#[derive(Debug)]
enum Entry {
    StorageOnly(Arc<schedule::StorageFlight>),
    Loading(Arc<Flight>),
    Loaded(Arc<ResidentRuntime>),
    Unloading {
        _runtime: Arc<ResidentRuntime>,
        flight: Arc<Flight>,
    },
}
#[derive(Debug)]
#[cfg_attr(test, allow(clippy::struct_excessive_bools))]
struct RegistryState {
    entries: status::ResidencyEntries,
    failed_submissions: HashMap<ConversationId, Arc<Flight>>,
    draining: bool,
    policy: RuntimeResidencyPolicy,
    refusals: std::collections::BTreeMap<String, u64>,
    unload_failures: u64,

    schedule_open: bool,
    schedule_write_fenced: std::collections::HashSet<ConversationId>,
    schedule_reads: watch::Sender<usize>,
    schedule_drivers: watch::Sender<usize>,
    schedule_commits: watch::Sender<usize>,
    by_session: HashMap<SessionId, ConversationId>,
    submission_receipts: Vec<Weak<AcceptedSubmission>>,
    retiring_sessions: std::collections::HashSet<SessionId>,
    #[cfg(test)]
    probes: HashMap<ConversationId, Arc<tests::Probe>>,
    #[cfg(test)]
    source_watch_captured: Arc<tests::AsyncGate>,
    #[cfg(test)]
    source_watch_signals: Option<Arc<source_watch::Pending>>,
    #[cfg(test)]
    source_watch_case_aliases: bool,
    #[cfg(test)]
    source_watch_platform: bool,
    /// Counts the source watch's settled passes: every watch registered and
    /// every newly found input captured again.
    #[cfg(test)]
    source_watch_settled: tokio::sync::watch::Sender<u64>,
    #[cfg(test)]
    catalog_rebase_cut: Option<Arc<crate::runtime::driver::Gate>>,
    #[cfg(test)]
    configuration_settlement: Arc<tests::AsyncGate>,
    #[cfg(test)]
    resident_attach: Arc<tests::AsyncGate>,
    #[cfg(test)]
    configuration_resident: Arc<tests::AsyncGate>,
    #[cfg(test)]
    schedule_activation_started: watch::Sender<Option<ConversationId>>,
    #[cfg(test)]
    schedule_waiting: Option<watch::Sender<u64>>,
    #[cfg(test)]
    reaper_waiting: Option<watch::Sender<u64>>,
}
impl RegistryState {
    fn initialize_loading(
        &self,
        flight: &Flight,
        session: &SessionId,
        node: &SessionNodeId,
    ) -> Result<(), RuntimeManagerError> {
        if self.draining {
            return Err(RuntimeManagerError::Draining);
        }
        let target = flight
            .target
            .get_or_init(|| (session.clone(), node.clone()));
        assert_eq!(
            target,
            &(session.clone(), node.clone()),
            "one Flight has one exact target"
        );
        for accepted in self.submission_receipts.iter().filter_map(Weak::upgrade) {
            if accepted.session == *session
                && accepted.node == *node
                && accepted.bind(&flight.initialization)
            {
                flight.startup.record(accepted.intent).map_err(error)?;
            }
        }
        Ok(())
    }

    fn fenced(&self, id: &ConversationId) -> bool {
        self.draining
            || matches!(self.entries.get(id),Some(Entry::StorageOnly(flight)) if self.retiring_sessions.contains(&flight.binding.session_id))
            || self.by_session.iter().any(|(session, resident)| {
                resident == id && self.retiring_sessions.contains(session)
            })
    }

    fn refuse(&mut self, reason: &str) {
        let count = self.refusals.entry(reason.into()).or_default();
        *count = count.saturating_add(1);
    }
    fn reserve(&mut self) -> Result<(), RuntimeManagerError> {
        if let Some(limit) = self.policy.max_resident_runtimes
            && self.by_session.len() >= limit
        {
            self.refuse("residency_capacity");
            return Err(RuntimeManagerError::ResidencyCapacity);
        }
        Ok(())
    }

    fn check_session(
        &self,
        session: &SessionId,
        conversation: &ConversationId,
    ) -> Result<(), RuntimeManagerError> {
        if self.draining {
            return Err(RuntimeManagerError::Draining);
        }
        if self.retiring_sessions.contains(session) {
            return Err(error("Session retirement has fenced runtime admission"));
        }
        if let Some(resident) = self.by_session.get(session)
            && resident != conversation
        {
            return Err(RuntimeManagerError::SessionAlreadyResident {
                session_id: session.clone(),
                resident_conversation: resident.clone(),
                requested_conversation: conversation.clone(),
            });
        }
        Ok(())
    }
    fn session_entries(&self, session: &SessionId) -> Vec<ConversationId> {
        self.entries
            .iter()
            .filter(|(id, entry)| {
                matches!(entry,Entry::StorageOnly(flight) if &flight.binding.session_id==session)
                    || self.by_session.get(session) == Some(*id)
            })
            .map(|(id, _)| id.clone())
            .collect()
    }
    fn remove(&mut self, id: &ConversationId) {
        self.entries.remove(id);
        self.failed_submissions.remove(id);
        self.by_session.retain(|_, resident| resident != id);
    }
}
#[derive(Debug)]
struct RuntimeRegistry(Mutex<RegistryState>);

/// The user-process residency owner. Durable metadata belongs to `sessions`,
/// current configuration sources to `configuration`, and execution to each core.
#[derive(Clone)]
pub struct SessionRuntimeManager {
    pub(crate) environment: Arc<super::environment::Environment>,
    interaction_lifecycle:
        Arc<std::sync::OnceLock<Arc<dyn crate::session_view::host::InteractionLifecycleSink>>>,
    pub(super) sessions: SessionController,
    search_worker: Arc<std::sync::OnceLock<super::search::BackgroundSearchWorkerHandle>>,
    registry: Arc<RuntimeRegistry>,
    execution: Arc<execution::SessionExecutionRegistry>,
    pub(in crate::local_runtime) configuration: UserConfigManager,
    pub(in crate::local_runtime) credentials: CredentialSnapshot,
    pub(super) process_policy: Arc<std::sync::RwLock<super::app_server_policy::AppServerPolicy>>,
    pub(super) applications: super::configuration::application::ConfigurationApplications,
    pub(crate) mcp_probes: Arc<super::mcp_probe::McpProbeRegistry>,
    dependencies: Arc<LocalRuntimeDependencies>,
    clock: Arc<dyn MonotonicClock>,
    schedule_clock: Arc<dyn rustx_transcript::runtime::types::RuntimeClock>,
    fleet_delivery: Arc<fleet_delivery::Delivery>,
    schedule_changed: Arc<tokio::sync::Notify>,
    schedule_catalog_changed: tokio::sync::watch::Sender<()>,
    scheduler: Arc<crate::scheduler::SchedulerStore>,
    schedule_stop: tokio_util::sync::CancellationToken,
    schedule_diagnostics: Arc<Mutex<crate::scheduler::ScheduleDriverDiagnostics>>,
    schedule_scan_read_lane: schedule::ScheduleScanReadLane,
}
impl std::fmt::Debug for SessionRuntimeManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionRuntimeManager")
            .field("registry", &self.registry)
            .finish_non_exhaustive()
    }
}
impl SessionRuntimeManager {
    pub(crate) fn bind_interaction_lifecycle(
        &self,
        sink: Arc<dyn crate::session_view::host::InteractionLifecycleSink>,
    ) {
        assert!(
            self.interaction_lifecycle.set(sink).is_ok(),
            "one process interaction sink"
        );
    }
    pub(crate) fn bind_host_tools(
        &self,
        dispatcher: Arc<dyn crate::tools::host::HostToolDispatcher>,
    ) {
        self.dependencies.host_tools.bind(dispatcher);
    }

    #[must_use]
    /// # Panics
    /// Panics if an internal ownership mutex is poisoned.
    pub fn diagnostics(&self) -> RuntimeResidencyDiagnostics {
        #[cfg(feature = "issue-387-profile")]
        let mut retention = retention_profile::Sample::requested();
        let (mut snapshot, candidates) = {
            let state = self.registry.0.lock().expect("registry mutex");
            let candidates: Vec<_> = state
                .by_session
                .iter()
                .map(|(session, id)| {
                    let (residency, resident) = match &state.entries[id] {
                        Entry::StorageOnly(_) => unreachable!("storage is not runtime residency"),
                        Entry::Loading(_) => (ResidencyState::Loading, None),
                        Entry::Loaded(runtime) => (ResidencyState::Loaded, Some(runtime.clone())),
                        Entry::Unloading {
                            _runtime: runtime, ..
                        } => (ResidencyState::Unloading, Some(runtime.clone())),
                    };
                    (session.clone(), id.clone(), residency, resident)
                })
                .collect();
            (
                RuntimeResidencyDiagnostics {
                    storage_only: state
                        .entries
                        .values()
                        .filter(|entry| matches!(entry, Entry::StorageOnly(_)))
                        .count(),
                    schedule_commits: *state.schedule_commits.borrow(),
                    schedule_write_fenced: state.schedule_write_fenced.iter().cloned().collect(),
                    schedule_reads: *state.schedule_reads.borrow(),
                    schedule_drivers: *state.schedule_drivers.borrow(),
                    loaded: 0,
                    loading: 0,
                    unloading: 0,
                    active_roots: 0,
                    residency_pins: 0,
                    sessions: Vec::new(),
                    admission_refusals: state.refusals.clone(),
                    unload_failures: state.unload_failures,
                },
                candidates,
            )
        };
        let now = self.clock.now_millis();
        for (session_id, conversation_id, residency, resident) in candidates {
            #[cfg(feature = "issue-387-profile")]
            retention.capture(&conversation_id, resident.as_ref());
            match residency {
                ResidencyState::Loading => snapshot.loading += 1,
                ResidencyState::Loaded => snapshot.loaded += 1,
                ResidencyState::Unloading => snapshot.unloading += 1,
                ResidencyState::Unloaded => {}
            }
            let active_root = resident
                .as_ref()
                .and_then(|r| r.shutdown_runtime())
                .is_some_and(|r| r.has_current_attempt());
            snapshot.active_roots += usize::from(active_root);
            let idle_for_ms = resident
                .as_ref()
                .and_then(|r| {
                    r.idle
                        .lock()
                        .expect("idle mutex")
                        .filter(|(_, _, activity)| {
                            !active_root
                                && r.external.load(Ordering::Relaxed) == 0
                                && *r.operations.borrow() == 0
                                && *activity == r.activity.load(Ordering::Relaxed)
                        })
                })
                .map(|(since, _, _)| now.saturating_sub(since));
            snapshot.sessions.push(SessionResidencyDiagnostic {
                session_id,
                conversation_id,
                residency,
                incarnation: resident.as_ref().map(|r| r.identity.incarnation),
                external_attachments: resident
                    .as_ref()
                    .map_or(0, |r| r.external.load(Ordering::Relaxed)),
                operations: resident.as_ref().map_or(0, |r| *r.operations.borrow()),
                active_root,
                idle_for_ms,
                idle_remaining_seconds: idle_for_ms.map(|elapsed| {
                    let grace = u64::try_from(self.policy().idle_grace.as_millis())
                        .expect("bounded idle grace");
                    rustx_execution_protocol::Seconds::from_millis(grace.saturating_sub(elapsed))
                }),
            });
        }
        snapshot.residency_pins = snapshot
            .sessions
            .iter()
            .map(|s| s.external_attachments)
            .sum();
        snapshot
            .sessions
            .sort_by(|a, b| a.session_id.cmp(&b.session_id));
        #[cfg(feature = "issue-387-profile")]
        retention.finish();
        snapshot
    }
    #[must_use]
    /// # Panics
    /// Panics if an internal ownership mutex is poisoned.
    pub fn policy(&self) -> RuntimeResidencyPolicy {
        self.registry
            .0
            .lock()
            .expect("registry mutex")
            .policy
            .clone()
    }

    /// Durable authority shared with connection routing; no runtime is loaded.
    #[must_use]
    pub fn session_controller(&self) -> SessionController {
        let mut controller = self.sessions.clone();
        controller.execution = Some(Arc::new(self.clone()));
        controller
    }
    /// Allocate the process runtime owner once; clone it for request handlers.
    /// The durable controller retains only this allocation claim, never residency.
    /// # Errors
    /// A second independently constructed owner for this controller is rejected.
    pub fn new(
        sessions: SessionController,
        configuration: UserConfigManager,
        credentials: CredentialSnapshot,
        dependencies: LocalRuntimeDependencies,
        policy: RuntimeResidencyPolicy,
    ) -> Result<Self, RuntimeManagerError> {
        if policy.max_resident_runtimes == Some(0) || policy.idle_grace.is_zero() {
            return Err(error("residency limits must be positive"));
        }
        let product =
            crate::runtime::local_storage::ProductRoot::existing(configuration.runtime_root())
                .map_err(error)?;
        let database = product
            .confined(&product.root().join("scheduler.sqlite3"))
            .map_err(error)?;
        let scheduler = Arc::new(crate::scheduler::SchedulerStore::open(&database).map_err(error)?);
        sessions.runtime_owner.set(()).map_err(|()| {
            error("SessionController already allocated its runtime manager; clone that manager")
        })?;
        let environment = Arc::new(super::environment::Environment::default());
        environment.configure(
            &configuration
                .app_server_policy()
                .map_err(error)?
                .environment_roots,
        );
        Ok(Self {
            environment,
            sessions,
            search_worker: Arc::default(),
            registry: Arc::new(RuntimeRegistry(Mutex::new(RegistryState {
                policy,
                entries: status::ResidencyEntries::default(),
                schedule_open: true,
                schedule_write_fenced: std::collections::HashSet::new(),
                schedule_reads: watch::channel(0).0,
                schedule_drivers: watch::channel(0).0,
                schedule_commits: watch::channel(0).0,
                failed_submissions: HashMap::new(),
                draining: false,
                by_session: HashMap::new(),
                submission_receipts: Vec::new(),
                retiring_sessions: std::collections::HashSet::new(),
                refusals: std::collections::BTreeMap::default(),
                unload_failures: 0,
                #[cfg(test)]
                probes: HashMap::new(),
                #[cfg(test)]
                source_watch_captured: Arc::default(),
                #[cfg(test)]
                source_watch_signals: None,
                #[cfg(test)]
                source_watch_case_aliases: false,
                #[cfg(test)]
                source_watch_platform: true,
                #[cfg(test)]
                source_watch_settled: tokio::sync::watch::Sender::new(0),
                #[cfg(test)]
                catalog_rebase_cut: None,
                #[cfg(test)]
                configuration_settlement: Arc::default(),
                #[cfg(test)]
                resident_attach: Arc::default(),
                #[cfg(test)]
                configuration_resident: Arc::default(),
                #[cfg(test)]
                schedule_activation_started: watch::channel(None).0,
                #[cfg(test)]
                schedule_waiting: None,
                #[cfg(test)]
                reaper_waiting: None,
            }))),
            execution: Arc::default(),
            process_policy: Arc::new(std::sync::RwLock::new(
                configuration.app_server_policy().map_err(error)?,
            )),
            configuration,
            credentials,
            applications: super::configuration::application::ConfigurationApplications::default(),
            mcp_probes: Arc::default(),
            dependencies: Arc::new(dependencies),
            interaction_lifecycle: Arc::default(),
            clock: Arc::new(SystemMonotonicClock::new()),
            schedule_clock: Arc::new(rustx_transcript::runtime::types::SystemClock),
            fleet_delivery: Arc::default(),
            schedule_changed: Arc::default(),
            schedule_catalog_changed: scheduler.catalog_changed(),
            scheduler,
            schedule_stop: tokio_util::sync::CancellationToken::new(),
            schedule_diagnostics: Arc::default(),
            schedule_scan_read_lane: schedule::ScheduleScanReadLane::new(),
        })
    }

    pub(crate) fn ensure_search_worker(&self) {
        let _ = self.search_worker.get_or_init(|| {
            self.sessions
                .search_index()
                .spawn_background_worker(super::search::BackfillBatchConfig::default())
        });
    }

    pub(crate) fn published_history(
        &self,
        conversation: &ConversationId,
        demand: crate::session_view::history_observation::HistoryDemand,
    ) -> Result<
        Option<crate::session_view::history_observation::PublishedHistory>,
        RuntimeManagerError,
    > {
        let resident = {
            let state = self.registry.0.lock().expect("registry mutex");
            match state.entries.get(conversation) {
                None => return Ok(None),
                Some(Entry::Loaded(resident)) if !state.fenced(conversation) => resident.clone(),
                _ => return Err(RuntimeManagerError::StaleIncarnation),
            }
        };
        let lease = resident.identity.client().admit_operation()?;
        let host = resident
            .composition
            .lock()
            .expect("composition mutex")
            .as_ref()
            .ok_or(RuntimeManagerError::StaleIncarnation)?
            .host()
            .clone();
        let cut = host
            .published_history(demand)
            .map_err(RuntimeManagerError::Client)?;
        drop(lease);
        Ok(Some(cut))
    }

    #[must_use]
    /// # Panics
    /// Panics if an internal residency mutex was poisoned.
    pub fn residency(&self, id: &ConversationId) -> ResidencyState {
        match self
            .registry
            .0
            .lock()
            .expect("registry mutex")
            .entries
            .get(id)
        {
            None | Some(Entry::StorageOnly(_)) => ResidencyState::Unloaded,
            Some(Entry::Loading(_)) => ResidencyState::Loading,
            Some(Entry::Loaded(_)) => ResidencyState::Loaded,
            Some(Entry::Unloading { .. }) => ResidencyState::Unloading,
        }
    }
}

pub(crate) struct ResidentReader {
    _lease: client::OperationLease,
    pub(crate) reader: rustx_session::SessionReader,
}

impl SessionRuntimeManager {
    pub(crate) fn resident_reader(&self, conversation: &ConversationId) -> Option<ResidentReader> {
        let resident = {
            let state = self.registry.0.lock().expect("registry mutex");
            match state.entries.get(conversation) {
                Some(Entry::Loaded(resident)) if !state.fenced(conversation) => resident.clone(),
                _ => return None,
            }
        };
        let lease = resident.identity.client().admit_operation().ok()?;
        let reader = lease.read_store().ok()?;
        Some(ResidentReader {
            _lease: lease,
            reader,
        })
    }

    pub(crate) fn provider_lifecycle(
        &self,
        id: &ConversationId,
        incarnation: RuntimeIncarnationId,
    ) -> Option<rustx_transcript::runtime::types::ConversationLifecycle> {
        let resident = {
            let registry = self.registry.0.lock().expect("registry mutex");
            let Entry::Loaded(resident) = registry.entries.get(id)? else {
                return None;
            };
            if registry.fenced(id) || resident.identity.incarnation != incarnation {
                return None;
            }
            resident.clone()
        };
        Some(resident.shutdown_runtime()?.lifecycle())
    }
    /// Semantic seam for stale control rejection, without transport DTOs.
    #[must_use]
    /// # Panics
    /// Panics if an internal residency mutex was poisoned.
    pub fn is_current(&self, id: &ConversationId, incarnation: RuntimeIncarnationId) -> bool {
        let registry = self.registry.0.lock().expect("registry mutex");
        !registry.fenced(id)
            && matches!(registry.entries.get(id),
            Some(Entry::Loaded(runtime)) if runtime.identity.incarnation == incarnation)
    }
}

#[cfg(test)]
impl SessionRuntimeManager {
    fn probe(&self, id: &ConversationId) -> Arc<tests::Probe> {
        self.registry
            .0
            .lock()
            .unwrap()
            .probes
            .entry(id.clone())
            .or_default()
            .clone()
    }
}
#[cfg(test)]
#[path = "../../tests/scripted/app_server/mod.rs"]
pub(crate) mod tests;

//! Native projection, controls and subscriptions for one conversation.
//! App Server clients share one execution owner. A child process also
//! exposes its projection over a restricted read-only inspection socket.
//!
//! The host does **not** own:
//!
//! - canonical conversation state (the coordinator owns `WorkingSet`
//!   between attempts);
//! - session model authority (the coordinator freezes attempt snapshots at
//!   admission);
//! - attempt admission (the coordinator is the one admission owner);
//! - mailbox semantic sequencing (the coordinator owns the
//!   mailbox/admission relationship);
//! - `ConversationToolRuntime` / `CapabilityCoordinator` semantic ownership;
//! - child interaction waiters, pending state, audit, cancellation,
//!   settlement, or execution authority;
//! - SessionCatalog/SessionGraph ownership (`SessionController` owns it and
//!   App Server addresses it directly, never through this host);
//! - cancellation terminal settlement (`AgentExecution` remains the attempt
//!   execution/terminal authority);
//! - background/subagent lifecycle.
//!
//! # Observation handoff
//!
//! Native owners deliver complete same-commit receipts and immutable actor
//! sources through the installed CPU publication sink. The runtime-owned
//! observation fan-out retains
//! `PendingObservations`
//! for committed journal events and finite disposable activity. Its bootstrap
//! handshake runs over an inert runtime and captures every subsystem seam at
//! one native cut. The initial seed publishes nothing and allocates no cursor.
//! Ancillary Session observers read finite aggregate watches and retain no
//! independent body queue or history authority.
//!
//! The worker prepares indexed source evidence outside the Projection lock.
//! Public checkpoint, domain, page, value and content reads capture the already
//! published seed and perform bounded source reads after releasing that lock.
//! They never drain queued observations or publish a cursor. Attachment and
//! registration bookkeeping also acquires only the raw Projection lock.
//!
//! # The lock-order graph
//!
//! ```text
//! App Server route / registration -> attachment -> Projection (bookkeeping)
//! Source preparation -> Projection (native fold and cursor publication)
//! Native subsystem -> observation fan-out -> pending queue
//! Staged publication -> fan-out enqueue, unlock -> source preparation -> Projection
//! ```
//!
//! Source preparation never acquires an App Server route, registration, or
//! attachment lock. Registration operations never acquire source preparation
//! or perform Store I/O. The publication callback runs after durable staging
//! and after releasing fan-out dispatch locks; it commits the finite native
//! display transition before returning to the existing User Release owner.
//! Physical readiness and Flush remain outside all these boundaries.
//!
//! # Lifetime
//!
//! The host retains the runtime for control and seed reads inside the resident
//! composition. External attachment/endpoint/subscription handles are weak;
//! the runtime also holds only weak references through its installed observer
//! seams. Releasing the last resident host handle closes the
//! primary observation queue (the projection worker's terminal condition);
//! releasing the last runtime handle closes the queue and the admission
//! wake gate. A detached or absent session view never stops the
//! conversation: admission, execution, settlement, and canonical state all
//! belong to the coordinator and run identically with zero attachments.
//!
//! # Detach is not cancellation
//!
//! Detaching an attachment changes only attachment state. It never
//! cancels, settles, or mutates semantic runtime work: the current
//! attempt, conversation-owned background executions, mailbox contents,
//! canonical conversation state, and capability state are untouched.
//!
//! # Module structure
//!
//! `ClientInner` stays the one host state owner; its inherent implementation
//! is grouped by interface. Children own no lock, task or cancellation authority.
//!
//! - lifecycle: `construction` (host construction), `bootstrap` and
//!   `durable_bootstrap` (projection bootstrap from durable authorities),
//!   `worker` (projection worker admission, presentation reads, drain);
//! - projection: `sources` (display-source preparation off the projection
//!   lock) and `publication` (publication gate and native commit linearization);
//! - read: `read` (content/collection/value reads at an exact cut),
//!   `checkpoint` (pages and off-lock materialization), `history` (Trace,
//!   transcript, window and request-history reads), `agents` (Agent reads);
//! - subscription: `subscription` (current view delivery);
//! - control: `control` (attachment admission and forwarded control requests).

#[cfg(test)]
use publication::commit_display;
mod agents;
pub(crate) mod auxiliary;
mod bootstrap;
mod checkpoint;
mod construction;
mod control;
pub(crate) use control::{InputMode, InputReceipt};
mod durable_bootstrap;
mod history;
mod publication;
mod read;
mod sources;
mod subscription;
mod worker;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg_attr(not(test), allow(unused_imports))]
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use super::history_observation::HistoryAccess;
#[cfg(test)]
use super::projection::views::background_view;
use super::projection::{LiveProjection, SubscriberPoll};
use crate::model::session::SessionModelConfig;
use crate::observation::transcript::{ViewTranscriptCursor, ViewTranscriptPage};
use crate::runtime::driver::{
    CancelAttemptError, InboundAdmissionError, ManualCompactionError, ModelUpdateError,
    RuntimeBootstrapError, SessionDriver,
};
#[cfg(test)]
use crate::runtime::identity::MessageId;
use crate::runtime::identity::{ConversationId, ToolExecutionId};
use crate::runtime::observation::{ConversationObservation, PendingObservations};
use crate::runtime::request_history::{RequestHistory, RequestHistoryError};
use crate::runtime::subagent::InteractionPublicationAuthority;
use crate::session_view::types::{AttachmentId, InspectionAnswer, ViewCursor, ViewError};
use rustx_session::TRANSCRIPT_PAGE_LIMIT_MAX;
use {
    crate::runtime::interaction::RoutedInteractionError,
    rustx_events::runtime::interaction::{InteractionRef, InteractionResponse},
};
use {rustx_model::snapshot::RequestIdentity, rustx_model::types::ModelRequest};

/// The one session view host construction failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostConstructionError {
    /// The conversation runtime identity is already bound to a Runtime
    /// Client host.
    ///
    /// A conversation runtime can bind to at most one
    /// [`ViewHost`] for that identity's lifetime, so cloning a
    /// runtime never yields a second bindable identity and dropping the
    /// bound host never makes it bindable again. Reconnect replaces the
    /// attachment, not the host.
    ViewAlreadyBound {
        /// The conversation whose runtime identity is already bound.
        conversation_id: ConversationId,
    },
    /// An observation bridge is already installed over the conversation
    /// runtime (a previous headless observation consumer), so the host
    /// cannot establish its own projection handshake.
    ///
    /// Unreachable through the production composition path (the binding
    /// claim gates it); reported typed so a failed construction releases
    /// the binding claim instead of leaving a claimed-but-broken runtime.
    ObservationBridgeAlreadyInstalled {
        /// The conversation whose runtime already has a bridge.
        conversation_id: ConversationId,
    },
    /// The conversation runtime was already activated.
    ///
    /// Binding a session view host is a **pre-activation** composition
    /// decision (Issue #61). A host binds while the runtime is inert, so
    /// its finite seed captures the runtime's real state at the activation
    /// cut; there is no supported hot installation of a first host over a
    /// runtime that has already begun semantic execution.
    RuntimeAlreadyActivated {
        /// The conversation whose runtime is already activated.
        conversation_id: ConversationId,
    },
    /// The native durable authority could not provide a coherent bootstrap
    /// seed for the client projection.
    Durable(String),
}

pub(crate) trait InteractionLifecycleSink: Send + Sync {
    fn pending(
        &self,
        thread: &ConversationId,
        header: &crate::observation::interaction::ViewInteractionHeader,
        owner: Weak<ClientInner>,
    );
    fn retired(&self, interaction: &InteractionRef);
    fn origin_retired(&self, conversation: &ConversationId);
}

impl core::fmt::Display for HostConstructionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::ViewAlreadyBound { conversation_id } => write!(
                f,
                "the runtime identity of conversation {conversation_id} is already bound to a session view host"
            ),
            Self::ObservationBridgeAlreadyInstalled { conversation_id } => write!(
                f,
                "the conversation runtime of {conversation_id} already has an observation bridge installed"
            ),
            Self::RuntimeAlreadyActivated { conversation_id } => write!(
                f,
                "the conversation runtime of {conversation_id} is already activated; a session view host binds before activation"
            ),
            Self::Durable(message) => write!(f, "durable conversation bootstrap failed: {message}"),
        }
    }
}

impl std::error::Error for HostConstructionError {}

pub(crate) struct AttachmentState {
    view: Option<Arc<rustx_session::presentation::MountedView>>,
    authority: Arc<Mutex<bool>>,
    subscriber_id: Option<u64>,
}

pub(crate) struct ClientState {
    projection: LiveProjection,
    attachments: BTreeMap<AttachmentId, AttachmentState>,
    next_attachment_seq: u64,
}

#[cfg(test)]
impl ClientInner {
    pub(crate) async fn projection_settled(&self) {
        let started = std::time::Instant::now();
        *self.publication_gate.settlement_wait.lock().unwrap() = None;
        let mut turns = self.worker_turns.subscribe();
        loop {
            let requested = self
                .publication_gate
                .settlement_lock(&self.state)
                .projection
                .request_read_domains();
            if requested.is_some_and(|(_, new)| new) {
                self.pending
                    .push(ConversationObservation::JournalSourceReady);
            }
            let worker_turn = *turns.borrow_and_update();
            {
                let _preparation = self
                    .publication_gate
                    .settlement_lock(&self.observation_preparation);
                let guard = self
                    .state
                    .lock()
                    .expect("runtime client host lock poisoned");
                let pending_settled = self.pending.settled();
                let read_cut = guard.projection.read_domain_cut();
                let source_status = match guard.projection.validate_source_prefix() {
                    Ok(()) => "ready",
                    Err(ViewError::ReadCutExpired) => "pending",
                    Err(ViewError::ObservationUnavailable { .. }) => "unavailable",
                    Err(_) => "other error",
                };
                if pending_settled
                    && (read_cut.is_none() || guard.projection.base_snapshot().shutting_down)
                    && source_status == "ready"
                {
                    return;
                }
                *self.publication_gate.settlement_wait.lock().unwrap() = Some(SettlementWait {
                    checked: std::time::Instant::now(),
                    elapsed: started.elapsed(),
                    worker_turn,
                    pending_settled,
                    read_cut,
                    source_status,
                    queue: self.pending.source_progress_debug(),
                });
            }
            turns
                .changed()
                .await
                .expect("the host owns the worker turn signal");
        }
    }

    pub(crate) fn park_projection_worker(&self) {
        let _preparation = self
            .observation_preparation
            .lock()
            .expect("test source preparation gate");
        let _state = self.lock_published_state();
        self.pending.park();
    }

    pub(crate) fn queued_observation_records(&self) -> usize {
        self.pending.queued()
    }
    #[cfg(test)]
    pub(crate) fn queued_lifecycle_records(&self) -> usize {
        self.pending.queued_lifecycle_records()
    }

    pub(crate) fn unpark_projection_worker(&self) {
        self.pending.unpark();
    }
}

enum TranscriptFieldSource {
    Live(u64),
    Inherited(u64),
}

#[derive(Default)]
struct PublicationGate {
    progress: (Mutex<u64>, std::sync::Condvar),
    #[cfg(test)]
    before_publish: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    before_install: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    preparation_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    settlement_contention_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    settlement_wait: Mutex<Option<SettlementWait>>,
    #[cfg(test)]
    repair_request_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    repair_settle_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    diagnostics: Mutex<ProjectionDiagnostics>,
}

#[cfg(test)]
#[derive(Default)]
struct ProjectionDiagnostics {
    worker: Option<ProjectionStage>,
    preparation: Option<ProjectionStage>,
    publication: Option<ProjectionStage>,
    read: Option<(ProjectionStage, super::projection::ReadDomainCut)>,
}

#[cfg(test)]
struct ProjectionStage {
    name: &'static str,
    entered: std::time::Instant,
    thread: std::thread::ThreadId,
}

#[cfg(test)]
impl ProjectionStage {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            entered: std::time::Instant::now(),
            thread: std::thread::current().id(),
        }
    }

    fn describe(&self) -> String {
        format!(
            "{}@{:?} age={:?}",
            self.name,
            self.thread,
            self.entered.elapsed()
        )
    }
}

#[cfg(test)]
struct SettlementWait {
    checked: std::time::Instant,
    elapsed: std::time::Duration,
    worker_turn: u64,
    pending_settled: bool,
    read_cut: Option<super::projection::ReadDomainCut>,
    source_status: &'static str,
    queue: String,
}

struct NativePublicationProjection {
    inner: std::sync::Weak<ClientInner>,
}

type ProjectionReadResult = (
    super::projection::ReadDomainCut,
    super::projection::LiveReadDomains,
);
type ProjectionReadSlot = tokio::sync::Mutex<Option<tokio::task::JoinHandle<ProjectionReadResult>>>;

#[derive(Default)]
enum ProjectionWorker {
    #[default]
    Vacant,
    Running(tokio::task::JoinHandle<()>),
    Joined(Result<(), tokio::task::JoinError>),
}

pub(crate) struct ClientInner {
    interaction_lifecycle: std::sync::OnceLock<Arc<dyn InteractionLifecycleSink>>,
    pub(super) conversation_id: ConversationId,
    agent_id: crate::runtime::identity::AgentId,
    runtime: Option<SessionDriver>,
    store: Arc<rustx_session::SessionReader>,
    read_store: Arc<rustx_session::SessionReader>,
    pub(super) inspection_capacity: Arc<tokio::sync::Semaphore>,
    read_only: bool,
    state: Arc<Mutex<ClientState>>,
    observation_preparation: Arc<Mutex<()>>,
    publication_gate: Arc<PublicationGate>,
    pending: Arc<PendingObservations>,
    worker_started: AtomicBool,
    worker: tokio::sync::Mutex<ProjectionWorker>,
    projection_read: Arc<ProjectionReadSlot>,
    #[cfg(test)]
    read_domain_hook: Arc<Mutex<Option<ReadDomainHook>>>,
    #[cfg(test)]
    publication_commit_hook: Mutex<Option<PublicationCommitHook>>,
    #[cfg(test)]
    snapshot_read_hook: Mutex<Option<Box<dyn FnMut() + Send>>>,
    #[cfg(test)]
    checkpoint_read_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    checkpoint_page_admitted_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    checkpoint_source_wait_hook: Mutex<Option<Box<dyn FnMut() + Send>>>,
    #[cfg(test)]
    cancellation_receipt_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    manual_compaction_response_gate: Mutex<Option<ManualCompactionResponseGate>>,
    #[cfg(test)]
    worker_turns: Arc<tokio::sync::watch::Sender<u64>>,
}

#[cfg(test)]
type ManualCompactionResponseGate = (
    tokio::sync::oneshot::Sender<crate::runtime::driver::ManualCompactionOutcome>,
    tokio::sync::oneshot::Receiver<()>,
);

#[cfg(test)]
type ReadDomainHook = Box<dyn FnOnce() -> Result<(), rustx_session::StoreError> + Send>;

#[cfg(test)]
type PublicationCommitHook =
    Box<dyn FnMut(&ClientInner, &rustx_session::stream::PublicationFrame, bool) + Send>;

struct RootInteractionPublicationAuthority {
    inner: Weak<ClientInner>,
}

impl InteractionPublicationAuthority for RootInteractionPublicationAuthority {
    fn admit(&self, _interaction: &InteractionRef) -> bool {
        self.inner
            .upgrade()
            .is_some_and(|inner| inner.admits_interaction_publication())
    }
}

/// Releasing the last host handle closes the shared observation queue,
/// which is the projection worker's terminal condition.
impl Drop for ClientInner {
    fn drop(&mut self) {
        self.read_store.close_presentation_reader();
        self.pending.close();
    }
}

/// The session view host of one conversation.
///
/// Construct one host per conversation runtime instance; the host installs
/// the projection sink on the conversation runtime exactly once and claims
/// the one-time session view binding. The host is cheaply cloneable and
/// all clones share one state.
#[derive(Clone)]
pub struct ViewHost {
    pub(crate) inner: Arc<ClientInner>,
}

impl core::fmt::Debug for ViewHost {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ViewHost")
            .field("conversation_id", &self.inner.conversation_id)
            .finish()
    }
}

impl ViewHost {
    #[cfg(feature = "issue-387-profile")]
    pub(crate) fn retention_profile(&self) -> serde_json::Value {
        self.inner
            .lock_published_state()
            .projection
            .retention_profile()
    }

    pub(crate) fn install_interaction_lifecycle(&self, sink: Arc<dyn InteractionLifecycleSink>) {
        assert!(
            self.inner.interaction_lifecycle.set(sink).is_ok(),
            "one interaction lifecycle sink"
        );
    }
    /// The conversation identity of this host.
    #[must_use]
    pub fn conversation_id(&self) -> &ConversationId {
        &self.inner.conversation_id
    }

    /// Attach to the session with its native access rights.
    /// # Errors
    /// Returns an error when observation capacity is exhausted.
    pub fn attach(&self) -> Result<super::attachment::RuntimeAttachment, ViewError> {
        self.inner.admit_attachment_identity(false)
    }

    pub(crate) fn attach_read_only(
        &self,
    ) -> Result<super::attachment::RuntimeAttachment, ViewError> {
        self.inner.admit_attachment_identity(true)
    }

    /// Releases one attachment. Idempotent. Detach is never cancellation
    /// and never shutdown.
    pub fn detach(&self, attachment_id: &AttachmentId) {
        self.inner.detach(attachment_id);
    }

    /// Submits one inbound user message through the conversation runtime's
    /// single publish path.
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::InvalidRequest`] for empty content,
    /// [`ViewError::RuntimeShutdown`] after shutdown, and
    /// [`ViewError::InvalidState`] for a mailbox admission
    /// failure.
    pub async fn submit_inbound(
        &self,
        content: Vec<rustx_transcript::message::types::UserContentBlock>,
    ) -> Result<crate::runtime::driver::InboundAdmission, ViewError> {
        self.inner.submit_inbound(content).await
    }

    /// Requests cancellation of the current attempt.
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::NoCurrentAttempt`] when no attempt
    /// is currently cancellable.
    pub fn cancel_current_attempt(&self) -> Result<crate::runtime::identity::AttemptId, ViewError> {
        self.inner.cancel_current_attempt()
    }

    /// Manually compacts the current context while the runtime is idle.
    ///
    /// # Errors
    ///
    /// Returns a typed lifecycle, busy, context, or durability error. A
    /// successful response means the typed checkpoint already committed.
    pub async fn compact_context(
        &self,
        request_id: Option<crate::runtime::identity::ManualCompactionRequestId>,
        instructions: Option<String>,
    ) -> Result<Option<crate::observation::head::ViewCompaction>, ViewError> {
        self.inner.compact_context(request_id, instructions).await
    }

    /// Responds to one live native interaction through session view
    /// semantics. The response is finite and cannot replace tool arguments.
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::InteractionNotPending`] for a stale or
    /// settled identity, or [`ViewError::InteractionInvalidResponse`]
    /// for a response that fails bounded validation.
    pub async fn respond_interaction(
        &self,
        interaction: &InteractionRef,
        response: InteractionResponse,
    ) -> Result<rustx_events::runtime::interaction::InteractionRef, ViewError> {
        self.inner.respond_interaction(interaction, response).await
    }

    pub(crate) fn published_history(
        &self,
        demand: super::history_observation::HistoryDemand,
    ) -> Result<super::history_observation::PublishedHistory, ViewError> {
        let state = self.inner.state.lock().expect("runtime client state lock");
        state.projection.validate_published_source()?;
        let cut = state
            .projection
            .checkpoint_read_cut()
            .source_cut
            .ok_or(ViewError::ReadCutExpired)?;
        let snapshot = state.projection.base_snapshot_checked()?;
        let access = if cut.transcript_total == 0
            || cut.read.pending_total != 0
            || snapshot
                .goal
                .as_ref()
                .is_some_and(|goal| goal.current.is_some())
            || snapshot
                .todos
                .as_ref()
                .is_some_and(|list| !list.todos.is_empty())
            || !snapshot.workflows.runs.is_empty()
            || !snapshot.agents.is_empty()
            || !snapshot.jobs.is_empty()
            || snapshot.context.compaction_in_progress
            || snapshot
                .context
                .compaction_operations
                .iter()
                .any(|op| !op.status.phase.is_terminal())
        {
            HistoryAccess::Attach
        } else {
            match snapshot.attempt.as_ref().map(|attempt| &attempt.phase) {
                Some(super::snapshot::ViewAttemptPhase::Settled { .. }) => HistoryAccess::Browse,
                // An imported seed can contain unresolved tool calls without an attempt.
                None => HistoryAccess::InspectStore,
                Some(_) => HistoryAccess::Attach,
            }
        };
        let mut history = super::history_observation::PublishedHistory {
            cut,
            statuses: snapshot.statuses.clone(),
            transcript: snapshot.transcript.clone(),
            context: snapshot.context.clone(),
            access,
        };
        if demand.wants_head(history.cut.transcript_total)
            && (history.transcript.source_cut.as_ref() != Some(&history.cut)
                || history.transcript.statistics.is_none())
        {
            let seed = state.projection.checkpoint_seed();
            drop(state);
            let head = seed.preview(&self.inner.read_store, &history.cut)?;
            history.transcript = head.transcript.into();
            history.context.occupancy = head.occupancy;
        }
        Ok(history)
    }

    /// # Errors
    ///
    /// Returns a native source/cut error when the captured checkpoint cannot be served.
    /// A failed derived Source may request one worker retry within the shared
    /// checkpoint deadline. This synchronous call must leave the existing
    /// worker runnable (use a blocking lane when called from an async executor).
    pub fn checkpoint(&self) -> Result<super::checkpoint::ViewCheckpoint, ViewError> {
        self.inner.checkpoint()
    }
    /// Refreshes selected Trace lifecycles at the checkpoint cut.
    /// Read Trace records separately through the trace.records frontier.
    /// # Errors
    /// Invalid selections, expired sources, and exhausted cuts are explicit.
    pub fn checkpoint_with_trace(
        &self,
        records: &[crate::observation::trace::TraceCursor],
    ) -> Result<super::checkpoint::ViewCheckpoint, ViewError> {
        self.inner.checkpoint_with_trace(records)
    }

    /// Returns a durable request-history read handle owned by the
    /// conversation runtime.
    #[must_use]
    pub fn request_history(&self) -> RequestHistory {
        self.inner.request_history()
    }

    /// Reads one bounded durable transcript page. `before` is exclusive and
    /// means that the returned page contains only older transcript entries.
    /// This cursor is independent from the display version.
    ///
    /// # Errors
    ///
    /// Returns a typed session view error for an invalid limit, a durable
    /// read failure, or an invalid resolved transcript item.
    pub fn transcript_page(
        &self,
        before: Option<ViewTranscriptCursor>,
        limit: usize,
    ) -> Result<ViewTranscriptPage, ViewError> {
        self.inner.transcript_page(before, limit)
    }

    /// Reconstructs one retained provider-neutral request from durable facts.
    ///
    /// # Errors
    ///
    /// Returns a lookup or historical reconstruction error for an unknown or
    /// invalid request.
    pub fn reconstruct_request(
        &self,
        identity: &RequestIdentity,
    ) -> Result<ModelRequest, RequestHistoryError> {
        self.inner.reconstruct_request(identity)
    }

    /// Follows the current view after the last version installed by this attachment.
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::NotAttached`] for a detached caller or
    /// [`ViewError::InvalidRequest`] for a future version.
    pub fn subscribe_view(
        &self,
        attachment_id: &AttachmentId,
        after_cursor: ViewCursor,
    ) -> Result<ViewSubscription, ViewError> {
        self.inner.subscribe_view(attachment_id, after_cursor)
    }

    /// Reads the active capability projection.
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::ProjectionExhausted`] once the
    /// observation stream is over.
    pub fn capability(&self) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.inner.capability()
    }

    /// Reads the safe public model catalog.
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::ProjectionExhausted`] when the
    /// observation stream is over.
    pub fn model_catalog(
        &self,
    ) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.inner.model_catalog()
    }

    /// Reads the authoritative session model state through the folded
    /// projection.
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::ProjectionExhausted`] when the
    /// observation stream is over.
    pub fn model_get(&self) -> Result<crate::session_view::checkpoint::CheckpointPage, ViewError> {
        self.inner.model_get()
    }

    /// Replaces a standalone conversation's in-memory model configuration.
    /// Durable Session runtimes reject this control; their native Session owner
    /// must commit settings, retained binding, and runtime authority together.
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::InvalidModelConfiguration`] when the
    /// configuration cannot be resolved against the catalog or cannot run
    /// under the session context policy, [`ViewError::InvalidState`]
    /// for a durable Session or inactive runtime, and
    /// [`ViewError::ProjectionExhausted`] when the observation
    /// stream is over.
    pub fn model_set(&self, config: SessionModelConfig) -> Result<(), ViewError> {
        self.inner.model_set(config)
    }

    /// Drains the local runtime and completes only at runtime quiescence.
    ///
    /// # Errors
    ///
    /// Returns [`ViewError::InvalidState`] while the runtime is
    /// not yet activated.
    pub async fn shutdown(&self) -> Result<(), ViewError> {
        self.inner.shutdown().await
    }

    #[cfg(test)]
    pub(crate) fn host_ledger(
        &self,
    ) -> Option<Vec<rustx_transcript::message::types::MessageBlock>> {
        self.inner
            .runtime
            .as_ref()
            .and_then(SessionDriver::coordinator_ledger)
    }

    #[cfg(test)]
    pub(crate) fn host_active_ids(&self) -> Option<Vec<crate::runtime::identity::MessageId>> {
        self.inner
            .runtime
            .as_ref()
            .and_then(SessionDriver::coordinator_active_ids)
    }

    #[cfg(test)]
    pub(crate) fn has_current_attempt(&self) -> bool {
        self.inner
            .runtime
            .as_ref()
            .is_some_and(SessionDriver::has_current_attempt)
    }

    #[cfg(test)]
    pub(crate) fn fail_projection_read_for_test(&self, message: &str) {
        commit_display(
            &self.inner.state,
            &self.inner.publication_gate,
            |projection| {
                projection.request_read_domains_for_test();
                let cut = projection.read_domain_fence();
                assert!(projection.install_read_domains(
                    &cut,
                    Err(rustx_session::StoreError::InvalidReference(message.into()),),
                    true
                ));
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn gate_projection_read_for_test(
        &self,
        entered: tokio::sync::oneshot::Sender<()>,
        cancelled: tokio::sync::oneshot::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        let reader = self.inner.read_store.clone();
        *self.inner.read_domain_hook.lock().unwrap() = Some(Box::new(move || {
            reader.park_presentation_read_until_cancelled(entered);
            let _ = cancelled.send(());
            let _ = release.recv();
            Ok(())
        }));
        self.inner
            .lock_state()
            .projection
            .request_read_domains_for_test();
        self.inner
            .pending
            .push(ConversationObservation::JournalSourceReady);
    }

    #[cfg(test)]
    pub(crate) fn weak_inner(&self) -> Weak<ClientInner> {
        Arc::downgrade(&self.inner)
    }

    #[cfg(test)]
    pub(crate) fn weak_runtime_inner(&self) -> Weak<crate::runtime::driver::RuntimeInner> {
        self.inner
            .runtime
            .as_ref()
            .expect("live host has a conversation runtime")
            .weak_inner()
    }

    #[cfg(test)]
    pub(crate) async fn projection_settled(&self) {
        self.inner.projection_settled().await;
    }

    /// Installs the deterministic worker-exit signal of the projection
    /// worker, for lifetime tests.
    #[cfg(test)]
    pub(crate) fn install_worker_exit_probe(&self, sender: std::sync::mpsc::Sender<()>) {
        self.inner.pending.install_worker_exit_probe(sender);
    }
}

/// The construction-time configuration of one session view host.
pub struct ViewHostConfig {
    /// The conversation runtime this host observes and controls.
    ///
    /// This is the one conversation authority of the runtime; the host
    /// derives its identity, its snapshot seed, and every control outcome
    /// from it.
    pub runtime: SessionDriver,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ViewDelivery {
    View {
        view: Arc<super::checkpoint::ViewCheckpoint>,
        encoded_view: Arc<str>,
    },
    Delta {
        delta: Arc<super::delta::ViewDelta>,
        encoded_delta: Arc<str>,
        view: Arc<super::checkpoint::ViewCheckpoint>,
    },
    Pending,
    Closed,
    /// The native source is unavailable; no cursor is consumed or skipped.
    Unavailable {
        message: String,
    },
    /// The cursor space is exhausted; nothing further will be published.
    Exhausted,
}

impl ViewDelivery {
    #[must_use]
    pub fn view(&self) -> Option<&Arc<super::checkpoint::ViewCheckpoint>> {
        match self {
            Self::View { view, .. } | Self::Delta { view, .. } => Some(view),
            _ => None,
        }
    }
}

struct SubscriptionInner {
    auxiliary: Option<rustx_transcript::runtime::auxiliary::observer::AuxiliarySubscription>,
    host: Weak<ClientInner>,
    subscriber_id: u64,
    notify: Arc<tokio::sync::Notify>,
}

/// Clones share a position. Dropping the last handle retires the registration.
#[derive(Clone)]
pub struct ViewSubscription {
    inner: Arc<SubscriptionInner>,
}

#[cfg(test)]
mod tests;

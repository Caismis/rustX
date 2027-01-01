//! Host ownership of a conversation
//!
//! The coordinator lock serializes model selection, admission and drain.
//! SQLite commits the accepted input and either queues it or creates a
//! runnable task. In the latter case `publish_adoption` installs the committed
//! messages and passes the task straight to `launch_task`.
//!
//! A wake or restart enters `dispatch_next`. It selects the durable foreground
//! task, a scheduled claim, queued input or an idle goal. A task claimed
//! from storage and one returned by admission share `launch_task`. The
//! foreground slot lends the working set to one operation at a time.
//!
//! # Lifetime
//!
//! Composition starts inactive. The mailbox, background registry and
//! capability coordinator share the driver's `ConversationLifecycle`.
//! Activation opens admission. Drain closes it while allowing outstanding
//! owners to settle. Shutdown waits for those owners and the worker before
//! publishing quiescence. An MCP settlement failure during composition can
//! enter drain directly, preventing activation.
//!
//! # Observation
//!
//! An optional observation bridge binds before activation. The coordinator
//! lock protects installation and capture of the initial state. Each
//! subsystem installs its observer and supplies its seed under its own
//! lock while the lifecycle still prevents new work.
//!
//! Client attachments can come and go after activation. They consume a
//! shared projection of committed changes. The mailbox wakes dispatch even
//! when the Host runs without a bridge.

use crate::runtime::ConversationRole;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use crate::agent::{AgentExecution, AgentExecutionRequest};
use crate::capabilities::{CapabilityCoordinator, CapabilityObserver, CapabilitySnapshot};
use crate::context::compaction::{
    CompactionAttribution, CompactionExecutionError, ExecutedCompaction,
    execute_compaction_in_operation,
};
use crate::model::catalog::ModelCatalogView;
use crate::model::session::{
    AttemptModelSnapshot, SessionModelConfig, SessionModelState, SessionModelView,
};
use crate::runtime::configuration_commit::{
    AdmittedConfiguration, ConfigurationCut, PreparedConfiguration, StagedConfiguration,
};
use crate::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId, ToolExecutionId};
use crate::runtime::inbound::{
    ConversationInboundMailbox, FreshInboundTurn, InboundItem, InboundObserver, InboundSequence,
    InitialTurnTrigger, MailboxError,
};
use crate::runtime::observation::{
    ConversationObservation, ObservationFanout, PendingObservations,
};
use crate::runtime::request_history::RequestHistory;
use crate::runtime::resources::{
    ContextBinding, PreparedRuntimeResources, RuntimeConfiguration, RuntimeResourceSnapshot,
};
use crate::tools::runtime::ConversationToolRuntime;
use rustx_events::types::RuntimeEvent;
use rustx_host::cancellation::AgentCancellation;
use rustx_host::tokens::TokenEstimator;
use rustx_model::deadline::ModelTimeoutPolicy;
use rustx_session::claim::{Action as TaskAction, Ready};
use rustx_session::stream::{PublicationFrame, PublicationStreamStart};
use rustx_session::working_set::SurfaceRevision;
use rustx_session::working_set::WorkingSet;
use rustx_session::{InboundDraft, StoreError, TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT, TranscriptPage};
use rustx_transcript::message::types::{InboundKind, MessageBlock, UserContentBlock, UserSource};
use rustx_transcript::runtime::monotonic::{MonotonicClock, SystemMonotonicClock};
use rustx_transcript::tools::types::ModelToolDefinition;
use {
    crate::context::{
        AgentStatusEngine, CompactionConstraints, ContextRuntime, render_effective_system_prompt,
    },
    rustx_model::context::error::{ContextError, ContextErrorKind},
};
use {
    crate::model::invocation::ModelInvocationError, rustx_model::snapshot::RequestIdentity,
    rustx_model::types::ModelRequest,
};
use {
    crate::runtime::interaction::{
        InteractionCoordinator, InteractionObserver, InteractionRoute, RoutedInteractionError,
        route_error,
    },
    rustx_events::runtime::interaction::{InteractionOutcome, InteractionRef},
};
use {
    rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode,
    rustx_transcript::runtime::types::{
        CancellationReason, ConversationLifecycle, ConversationLifecycleState, DurabilityGate,
        DurableOperation, RuntimeClock, SystemClock,
    },
};
use {
    rustx_events::background::BackgroundObserver,
    rustx_transcript::tools::background::BackgroundExecutionSnapshot,
};

pub(crate) mod activity;
mod admission;
mod asynchronous_compaction;
mod attempt;
mod bootstrap;
mod child;
#[cfg(test)]
mod cold_attach_work_tests;
mod compaction;
mod compaction_observation;
mod configuration;
mod controls;
mod dispatch;
mod drain;
mod durability;
mod foreground;
mod history;
mod hook_input;
pub(crate) use hook_input::VettedInput;
#[cfg(test)]
mod issue606_tests;
mod model_selection;
mod observer;
mod probe;
pub(crate) mod scheduled;
#[cfg(test)]
mod test_support;
mod title;

use admission::{SemanticInboundClass, WakeGate};
pub(crate) use compaction::ManualCompactionHandle;
pub(crate) use configuration::ConfigurationHealth;
use drain::{DrainCompletion, DrainTrigger};
use durability::{
    AdmissionDurabilityCycle, AdmissionRetryBudget, BackgroundFailureSink, SubagentFailureSink,
};

#[cfg(test)]
pub(crate) use admission::IdleBusyReason;
pub use admission::{InboundAdmission, InboundAdmissionError};
pub use attempt::CancelAttemptError;
pub(crate) use attempt::{NativeAttemptOutcome, NativeAttemptSettlement};
pub use bootstrap::RuntimeBootstrapError;
pub(crate) use bootstrap::{ClientBootstrapError, PendingClientClaim, RuntimeBootstrapSnapshot};
pub(crate) use child::ParentGuidanceSeal;
pub use compaction::{ManualCompactionError, ManualCompactionOutcome};
pub use drain::ShutdownError;
pub(crate) use foreground::{
    AttemptTaskPoisonGuard, CurrentAttempt, CurrentManualCompaction, ManualTail, ManualTailState,
    ScheduledCancellation,
};
pub use model_selection::{ApprovalModeUpdateError, ModelUpdateError};
pub(crate) use model_selection::{EffectiveConfiguration, validate_model_context};
pub(crate) use observer::RuntimeObserver;
#[cfg(test)]
pub(crate) use probe::{CoordinatorProbe, Gate, runtime_with_recovered_registry_for_test};

/// The one conversation runtime construction failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionDriverError {
    /// The capability coordinator and the conversation tool runtime do not
    /// share the same conversation/workspace ownership domain.
    OwnershipMismatch {
        /// The capability conversation owner.
        capability_conversation: ConversationId,
        /// The tool runtime conversation owner.
        runtime_conversation: ConversationId,
    },
    /// The materialized native Agent Extension facets of this composition do
    /// not all follow from **one** frozen composition (Issue #259).
    ///
    /// A conversation's Todo state owner, its extension Tool plane, its
    /// Agent Status engine, and the composition the session view projects
    /// are four facets of a single decision, and this runtime is where they
    /// are transferred into one owner. Construction therefore proves they
    /// agree instead of trusting the caller to have passed matching values:
    /// a runtime that offered the model `todo` while owning no
    /// `ConversationTodoList` would fail every call for a purely
    /// architectural reason, and one owning a list it never offers a Tool for
    /// would publish a task list nothing can change.
    ///
    /// It fails closed rather than running a composition that cannot be
    /// described coherently, and the two Tool facets are reported separately
    /// because they fail for different reasons: a wrong *configured* plane
    /// means the coordinator was built for another conversation's
    /// materialization, while a missing *active* Tool means the coordinator
    /// has not published an executable generation carrying it yet.
    ExtensionCompositionMismatch {
        /// The conversation whose facets disagree.
        conversation_id: ConversationId,
        /// Whether the frozen composition of the attached conversation
        /// composes the Todo extension.
        composed_todo: bool,
        /// Whether the conversation tool runtime materialized a Todo state
        /// owner.
        materialized_todo_state: bool,
        /// Whether the capability coordinator's **configured** extension Tool
        /// plane names the `todo` Tool.
        ///
        /// This is an input to future capability preparation, never proof
        /// that anything executable carries the Tool.
        configured_todo_tool: bool,
        /// Whether the coordinator's **currently active** `CapabilitySnapshot`
        /// publishes the canonical Todo Tool authority.
        ///
        /// This is the executable fact: `false` with `composed_todo` true
        /// means the model would be told it has `todo` while the active
        /// generation cannot dispatch it — which is exactly what an
        /// unprepared, uncommitted coordinator carries at revision zero.
        active_todo_tool: bool,
        /// Whether the composition's Agent Status engine materialization
        /// matches the frozen composition.
        agent_status_agrees: bool,
        /// Whether Goal state and the complete exact command surface agree.
        goal_agrees: bool,
    },
    /// The context engine configuration is impossible.
    Context(String),
    /// The runtime-owned model request deadline policy is invalid.
    InvalidModelTimeoutPolicy,
    /// The runtime-owned tool execution-liveness policy is invalid.
    InvalidToolDeadlinePolicy,
    /// The initial canonical messages do not form a valid conversation
    /// state (for example a duplicate `MessageId`).
    InvalidInitialConversation(String),
    /// The conversation tool runtime identity (or the capability
    /// coordinator identity) is already bound to a conversation runtime.
    ///
    /// One conversation identity is bound to at most one
    /// [`SessionDriver`] for that identity's lifetime, so cloning a
    /// runtime bundle never yields a second bindable identity and dropping
    /// the bound runtime never makes it bindable again.
    RuntimeAlreadyBound {
        /// The conversation whose runtime identity is already bound.
        conversation_id: ConversationId,
    },
    /// The conversation tool runtime is not pristine: its background plane
    /// already holds a prepared dispatch or a committed execution record,
    /// so it cannot become the inactive semantic base of a new
    /// `SessionDriver`.
    ///
    /// The ownership transfer linearizes against the background dispatch
    /// ownership commit at the registry synchronization boundary: either a
    /// standalone background commit wins first (this failure) or the
    /// transfer wins first and a later commit is refused with
    /// [`BackgroundDispatchError::ConversationInactive`](crate::tools::background::BackgroundDispatchError::ConversationInactive).
    /// The claim is never consumed by this failure: once the background
    /// plane is pristine again, a fresh construction of the same identity
    /// may succeed.
    ToolRuntimeNotQuiescent {
        /// The conversation whose tool runtime is not pristine.
        conversation_id: ConversationId,
    },
    /// The supplied `SubagentRegistry` does not belong to this
    /// conversation's ownership domain: another `ConversationId`, another
    /// parent `AgentId`, or a different canonical inbound mailbox.
    ///
    /// The runtime may only coordinate the conversation's own subagent
    /// plane; a registry for another conversation/agent/mailbox domain is
    /// rejected before anything is claimed.
    SubagentOwnershipMismatch {
        /// The registry's conversation owner.
        registry_conversation: ConversationId,
        /// The runtime's conversation owner.
        runtime_conversation: ConversationId,
    },
    /// The supplied `SubagentRegistry` already owns a committed child
    /// record.
    ///
    /// Construction requires a pristine logical subagent plane: a registry
    /// with live children can never be silently adopted by a runtime that
    /// did not own their start.
    SubagentRegistryNotPristine {
        /// The conversation whose subagent plane is not pristine.
        conversation_id: ConversationId,
    },
    /// No Tokio execution runtime is current at construction.
    ///
    /// The admission worker must exist before the runtime is usable:
    /// ordinary inbound producers (native `mailbox.enqueue` included) wake
    /// that worker, and a runtime constructed outside an execution runtime
    /// would silently never admit anything. Construction therefore fails
    /// explicitly instead of creating a partially active coordinator.
    NoExecutionRuntime,
    /// The durable Pending Inbound Inbox failed a storage operation.
    Storage(String),
}

impl core::fmt::Display for SessionDriverError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::OwnershipMismatch {
                capability_conversation,
                runtime_conversation,
            } => write!(
                f,
                "capability owner {capability_conversation} does not match tool runtime owner {runtime_conversation}"
            ),
            Self::ExtensionCompositionMismatch {
                conversation_id,
                composed_todo,
                materialized_todo_state,
                configured_todo_tool,
                active_todo_tool,
                agent_status_agrees,
                goal_agrees,
            } => write!(
                f,
                "the native Agent Extension facets of conversation {conversation_id} do not follow from one frozen composition: \
                 composed todo={composed_todo}, materialized todo state={materialized_todo_state}, \
                 configured todo Tool={configured_todo_tool}, active todo Tool={active_todo_tool}, \
                 agent status agrees={agent_status_agrees}, Goal facets agree={goal_agrees}"
            ),
            Self::Context(message) => write!(f, "context configuration failed: {message}"),
            Self::InvalidModelTimeoutPolicy => write!(
                f,
                "model request timeout policy is invalid: response-start and stream-idle timeouts must be positive"
            ),
            Self::InvalidToolDeadlinePolicy => write!(
                f,
                "tool execution deadline policy is invalid: the hard deadline and any idle-liveness window must be positive"
            ),
            Self::InvalidInitialConversation(message) => write!(
                f,
                "the initial canonical conversation is invalid: {message}"
            ),
            Self::RuntimeAlreadyBound { conversation_id } => write!(
                f,
                "the conversation runtime identity of {conversation_id} is already bound to a conversation runtime"
            ),
            Self::ToolRuntimeNotQuiescent { conversation_id } => write!(
                f,
                "the conversation tool runtime of {conversation_id} is not pristine: it already contains prepared or committed background work and cannot become the inactive semantic base of a new conversation runtime"
            ),
            Self::SubagentOwnershipMismatch {
                registry_conversation,
                runtime_conversation,
            } => write!(
                f,
                "the subagent registry belongs to conversation {registry_conversation}, not to this runtime's conversation {runtime_conversation}"
            ),
            Self::SubagentRegistryNotPristine { conversation_id } => write!(
                f,
                "the subagent registry of {conversation_id} is not pristine: it already owns committed child records and cannot become the logical base of a new conversation runtime"
            ),
            Self::NoExecutionRuntime => write!(
                f,
                "the conversation runtime requires a Tokio execution runtime at construction"
            ),
            Self::Storage(message) => {
                write!(f, "the durable session failed: {message}")
            }
        }
    }
}

impl std::error::Error for SessionDriverError {}

/// The shared context-plane pieces of one conversation runtime.
///
/// These are the **composition-owned static** context pieces: the token
/// estimator, the Agent Status engine template, and the current runtime
/// context policy (reserve tokens, keep-recent target, summary output cap).
/// They persist across attempts, and the model path and the session view
/// projection share one accepted Agent Status generation.
///
/// There is deliberately no separate summary store: compaction lineage is
/// derived from the immutable Conversation Surface history owned by the
/// durable `rustx_session::Session`, while the one `WorkingSet` is only the
/// current hot read model.
///
/// The context *window* is deliberately absent: it belongs to the model, so
/// each attempt derives its [`ContextRuntime`] from this policy plus that
/// attempt's immutable model snapshot. No window captured at process start
/// can survive a session model change.
pub struct ConversationContextConfig {
    /// Clock for Agent Status engines materialized from accepted configuration.
    /// This is separate from runtime event timestamps and monotonic deadlines.
    pub status_clock: Arc<dyn crate::context::AgentStatusClock>,
    /// The deterministic token estimator.
    pub estimator: Arc<dyn TokenEstimator>,
    /// The launch-scoped Agent Status engine template, present exactly when
    /// this composition's frozen native Agent Extension set contains the
    /// Agent Status extension (Issue #256). Each admitted attempt constructs
    /// a fresh engine from it, retaining the configured clock/module
    /// semantics while keeping quarantine state attempt-local.
    ///
    /// `None` is the whole representation of "this runtime composes no Agent
    /// Status": nothing else in the Agent Loop, Tool Plane, cancellation, or
    /// durability path consults the extension set.
    pub status_engine: Option<AgentStatusEngine>,
}

/// The construction-time configuration of one conversation runtime.
///
/// # One conversation authority
///
/// There is deliberately no `conversation_id` field: the
/// [`ConversationToolRuntime`] is the single authority for the conversation
/// identity at this boundary, and the runtime derives its identity from
/// [`ConversationToolRuntime::conversation_id`]. A runtime whose
/// conversation identity disagrees with the runtime it coordinates is
/// therefore not representable, rather than rejected by an equality check.
pub struct SessionConfig {
    /// Deliberate Session intent, distinct from the authored Root default.
    pub explicit_model: bool,
    /// The agent executed by attempts of this runtime.
    pub agent_id: AgentId,
    /// The session's authoritative model state: the binding registry plus
    /// the initial desired configuration, already resolved and validated.
    ///
    /// This is the one model authority of the conversation. Attempts freeze
    /// snapshots of it; a client updates it through `model_set`; nothing
    /// else in the process resolves a provider binding.
    pub model: SessionModelState,
    /// The launch-scoped runtime approval mode.
    pub approval_mode: ApprovalMode,
    /// The current runtime-owned model request deadline policy. It is copied
    /// at attempt/manual-operation admission and never enters model input or
    /// durable historical state.
    pub model_timeout_policy: ModelTimeoutPolicy,
    /// The current runtime-owned tool execution-liveness policy (Issue #204).
    /// It is copied at attempt admission into the attempt's frozen execution
    /// policy, so a running `ToolCall` never observes a later value; it never
    /// enters model input, executor context, or durable historical state.
    pub tool_deadline_policy: rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy,
    /// The shared context-plane pieces.
    pub context: ConversationContextConfig,
    /// The conversation tool runtime (owns the canonical mailbox and the
    /// authoritative background registry).
    pub tool_runtime: ConversationToolRuntime,
    /// The capability coordinator (owns the active capability snapshot).
    pub capability: CapabilityCoordinator,
    /// The complete immutable process-local resource generation initially
    /// active for this runtime.
    pub resources: Arc<RuntimeResourceSnapshot>,
    /// The UTC clock for durable operations including inbound submission and
    /// scheduled execution. The system clock is used when omitted.
    pub clock: Option<Arc<dyn RuntimeClock>>,
    /// The canonical conversation history the runtime starts from.
    pub initial_messages: Vec<MessageBlock>,
    /// The conversation-owned subagent registry (Issue #60), when this
    /// runtime may delegate to child runtimes. A subagent child itself is
    /// composed without one, so recursive delegation is absent by
    /// construction.
    pub subagents: Option<crate::runtime::subagent::SubagentRegistry>,
    /// The explicit conversation role (Issue #606): root session, subagent
    /// child, or Workflow `AgentRun` execution. The role is decided at
    /// composition and never inferred from incidental state.
    pub role: ConversationRole,
}

pub(crate) struct PendingRuntimeCatalog {
    catalog_revision: u64,
    authority: crate::capabilities::RuntimeRefreshAuthority,
    refresh_sequence: Option<u64>,
    candidate: crate::capabilities::PreparedCapabilityCandidate,
}

pub(crate) struct RuntimeCatalogFailure {
    authority: crate::capabilities::RuntimeRefreshAuthority,
    refresh_sequence: Option<u64>,
}

#[allow(clippy::struct_excessive_bools)]
pub(crate) struct ForegroundState {
    slot: foreground::ForegroundSlot,
    manual_tail: foreground::ManualTailState,
    admission_durability_cycle: AdmissionDurabilityCycle,
    admitted_attempts: u64,
    latest_settlement: Option<NativeAttemptSettlement>,
    job_batch_until: Option<tokio::time::Instant>,
    one_shot_cancel: Option<CancellationReason>,
}

/// Configuration, model, and resource publication state (Issue #606).
///
/// The Session binding, the staged configuration commit pipeline, the
/// runtime MCP catalog pipeline, and the committed model/resource/approval
/// frontier future work freezes — all linearized together with foreground
/// admission under the one coordinator lock.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct ConfigurationState {
    binding_revision: u64,
    catalog_revision: u64,
    pending_runtime_catalog: Option<PendingRuntimeCatalog>,
    catalog_commit_blocked: bool,
    catalog_admission_deferred: bool,
    staged_configuration: Option<StagedConfiguration>,
    configuration_commit_waiting: bool,
    configuration_admission_deferred: bool,
    runtime_refresh_sequence: u64,
    runtime_catalog_failure: Option<RuntimeCatalogFailure>,
    explicit_model: bool,
    model: SessionModelState,
    resources: Arc<RuntimeResourceSnapshot>,
    effective_approval_mode: ApprovalMode,
    last_permission_reminder_mode: Option<ApprovalMode>,
    permission_task_message: Option<crate::runtime::identity::MessageId>,
}

#[derive(Default)]
pub(crate) struct ChildControlState {
    parent_turn_permits: Option<u64>,
    parent_guidance_sealed: bool,
}

pub(crate) struct HealthState {
    mcp_settlement_failure: Option<String>,
}

pub(crate) struct CoordinatorState {
    opening_prompts: Option<hook_input::OpeningPrompts>,
    foreground: ForegroundState,
    config: ConfigurationState,
    child: Option<ChildControlState>,
    health: HealthState,
}

impl CoordinatorState {
    fn child(&self) -> Option<&ChildControlState> {
        self.child.as_ref()
    }

    fn child_mut(&mut self) -> &mut ChildControlState {
        self.child
            .as_mut()
            .expect("child control state requires a child conversation role")
    }
}

pub(crate) struct RuntimeInner {
    prompt_order: std::sync::OnceLock<Arc<tokio::sync::Mutex<()>>>,
    execution_lease: Mutex<Option<super::local_storage::ExecutionLease>>,
    activity: activity::TaskActivity,
    configuration_owner: Arc<()>,
    unrecorded_configuration: Arc<std::sync::OnceLock<String>>,
    initialization_cancellation:
        std::sync::OnceLock<rustx_transcript::runtime::cancellation::CancellationSignal>,
    membership_gate: std::sync::OnceLock<Arc<crate::runtime::configuration_commit::MembershipGate>>,
    runtime_catalog_preparer:
        std::sync::OnceLock<Arc<crate::runtime::configuration_commit::RuntimeCatalogPreparer>>,
    runtime_catalog_publication: tokio::sync::watch::Sender<u64>,
    #[cfg(test)]
    runtime_catalog_processed: tokio::sync::watch::Sender<u64>,
    #[cfg(test)]
    runtime_catalog_blocked: tokio::sync::Notify,
    #[cfg(test)]
    runtime_refresh_completed_gate: Mutex<Option<Arc<Gate>>>,
    model_selection_owner: ModelSelectionOwner,
    conversation_id: ConversationId,
    agent_id: AgentId,
    context: ConversationContextConfig,
    tool_runtime: ConversationToolRuntime,
    mailbox: ConversationInboundMailbox,
    store: Arc<rustx_session::Session>,
    capability: CapabilityCoordinator,
    capability_publication: crate::capabilities::RuntimeCapabilityPublication,
    subagents: Option<crate::runtime::subagent::SubagentRegistry>,
    role: ConversationRole,
    instance_code_directory: Option<Arc<crate::tools::code_mode::Directory>>,
    interaction: Arc<InteractionCoordinator>,
    lifecycle: ConversationLifecycle,
    clock: Arc<dyn RuntimeClock>,
    model_timeout_policy: ModelTimeoutPolicy,
    tool_deadline_policy: rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy,
    /// The one runtime-owned monotonic clock shared by publication, retry
    /// backoff, primary request deadlines, and summary request deadlines.
    monotonic_clock: Arc<dyn MonotonicClock>,
    durability_gate: Arc<DurabilityGate>,
    scheduled_executor: Arc<crate::runtime::workflow::scheduled::executor::ScheduledExecutor>,
    external_auxiliary: Arc<crate::runtime::auxiliary::external::ExternalAuxiliary>,
    auxiliary_executor: crate::runtime::auxiliary::executor::AuxiliaryExecutor,
    host_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    async_compaction: Mutex<asynchronous_compaction::Registry>,
    /// The Tokio execution runtime this conversation was constructed in.
    ///
    /// Captured (and validated) at construction so
    /// [`SessionDriver::activate`] spawns the admission worker
    /// unconditionally, from any thread, with no `Handle::try_current`
    /// dependency at the activation call site.
    executor: tokio::runtime::Handle,
    state: Arc<Mutex<CoordinatorState>>,
    wake: Arc<WakeGate>,
    worker_started: AtomicBool,
    drain: std::sync::OnceLock<Arc<DrainCompletion>>,
    drain_started: AtomicBool,
    pub(crate) pending: std::sync::OnceLock<Arc<ObservationFanout>>,
    /// Settlement signal: fired once per attempt settlement handoff, so
    /// headless drivers await the authoritative state transfer
    /// deterministically instead of by polling.
    settlement: Arc<tokio::sync::Notify>,
    #[cfg(test)]
    probe: Arc<Mutex<Option<CoordinatorProbe>>>,
    #[cfg(test)]
    test_pre_tool_policy: Mutex<Option<Arc<dyn crate::agent::PreToolPolicy>>>,
}

/// Releasing the last semantic owner of a conversation runtime closes its
/// observation fan-out (if one was installed) and its admission wake gate.
/// The admission worker's terminal condition is the closed wake gate.
impl Drop for RuntimeInner {
    fn drop(&mut self) {
        self.wake.close();
        if let Some(pending) = self.pending.get() {
            pending.close();
        }
    }
}

impl RuntimeInner {
    #[cfg(all(test, feature = "mcp-fixture"))]
    pub(crate) fn child_code_directory(&self) -> &Arc<crate::tools::code_mode::Directory> {
        self.instance_code_directory
            .as_ref()
            .expect("child directory")
    }

    fn lock_state(&self) -> MutexGuard<'_, CoordinatorState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                let guard = poisoned.into_inner();
                let _ = self.durability_gate.commit_failure(
                    DurableOperation::CanonicalCommit,
                    "the coordinator state lock was poisoned by a panic inside a critical section"
                        .to_owned(),
                );
                self.state.clear_poison();
                guard
            }
        }
    }
}

/// The conversation runtime coordinator of one conversation.
///
/// Construct one runtime per conversation instance; the runtime installs
/// the observation seams on the mailbox, the background registry, and the
/// capability coordinator exactly once, and spawns its admission worker.
/// The runtime is cheaply cloneable and all clones share one state.
#[derive(Clone)]
pub struct SessionDriver {
    pub(crate) inner: Arc<RuntimeInner>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelSelectionOwner {
    Conversation,
    Session,
}

impl core::fmt::Debug for SessionDriver {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SessionDriver")
            .field("conversation_id", &self.inner.conversation_id)
            .finish()
    }
}

impl SessionDriver {
    pub(crate) async fn prepare_scheduled_workflow(
        &self,
        binding: &crate::scheduler::ScheduleBinding,
        id: &rustx_transcript::runtime::workflow::WorkflowId,
        arguments: &serde_json::Value,
    ) -> Result<Box<crate::runtime::workflow::scheduled::PinnedScheduledWorkflow>, String> {
        self.inner
            .scheduled_executor
            .prepare_workflow_command(binding, id, arguments)
            .await
            .map(|native| Box::new(native.contract().clone()))
            .map_err(|error| error.to_string())
    }

    pub(crate) fn schedule_operation(
        &self,
        binding: &crate::scheduler::ScheduleBinding,
        operation: &crate::scheduler::ScheduleOperation,
    ) -> Result<crate::scheduler::ScheduleOperationResult, crate::runtime::inbound::MailboxError>
    {
        if let crate::scheduler::ScheduleOperation::WorkflowReconcile { id, after, limit } =
            operation
        {
            return self
                .inner
                .scheduled_executor
                .reconcile(binding, id, (*after, *limit));
        }
        let result = self.inner.mailbox.schedule_operation(
            self.inner.tool_runtime.durable_store().as_ref(),
            binding,
            operation,
            self.inner.clock.as_ref(),
        )?;
        if let crate::scheduler::ScheduleOperation::WorkflowCancel { id } = operation {
            self.inner.cancel_scheduled_owner(id);
        }
        Ok(result)
    }

    /// The conversation identity of this runtime.
    #[must_use]
    pub fn conversation_id(&self) -> &ConversationId {
        &self.inner.conversation_id
    }

    /// The agent executed by attempts of this runtime.
    #[must_use]
    pub fn agent_id(&self) -> &AgentId {
        &self.inner.agent_id
    }

    /// The one conversation tool runtime of this runtime.
    #[must_use]
    pub fn tool_runtime(&self) -> &ConversationToolRuntime {
        &self.inner.tool_runtime
    }

    /// Context inputs projected from one immutable published generation.
    /// Admitted attempts retain their own captured resources and engine state.
    #[must_use]
    pub fn context_config(&self) -> ConversationContextConfig {
        let resources = self.runtime_resources();
        let configuration = resources.configuration();
        ConversationContextConfig {
            status_clock: Arc::clone(&self.inner.context.status_clock),

            estimator: Arc::clone(&self.inner.context.estimator),
            status_engine: configuration.map_or_else(
                || {
                    self.inner
                        .context
                        .status_engine
                        .as_ref()
                        .map(AgentStatusEngine::for_attempt)
                },
                |g| {
                    g.config
                        .extension_composition()
                        .agent_status_engine(Arc::clone(&self.inner.context.status_clock))
                },
            ),
        }
    }

    /// The closed Plugins selected by the published Root or admitted child profile.
    /// Conversation-owned Plugin state is retained independently of this selection.
    #[must_use]
    pub fn native_extensions(&self) -> crate::extensions::NativeAgentExtensions {
        self.runtime_resources().root_profile().map_or_else(
            || self.inner.tool_runtime.extensions().clone(),
            |profile| profile.extensions.clone(),
        )
    }

    /// The one capability coordinator of this runtime.
    #[must_use]
    pub fn capability(&self) -> &CapabilityCoordinator {
        &self.inner.capability
    }

    /// The complete generation future attempts currently acquire.
    #[must_use]
    pub fn runtime_resources(&self) -> Arc<RuntimeResourceSnapshot> {
        self.inner.lock_state().config.resources.clone()
    }

    pub(crate) fn subagent_registry(&self) -> Option<&crate::runtime::subagent::SubagentRegistry> {
        self.inner.subagents.as_ref()
    }

    pub(crate) fn background_registry(
        &self,
    ) -> &crate::tools::background::ConversationBackgroundRegistry {
        self.inner.tool_runtime.background()
    }

    /// The authoritative lifecycle state of this runtime.
    #[must_use]
    pub fn lifecycle_state(&self) -> ConversationLifecycleState {
        self.inner.lifecycle.state()
    }

    /// Whether explicit drain has reached the terminal ownership boundary.
    #[must_use]
    pub fn is_quiescent(&self) -> bool {
        self.inner.lifecycle.state() == ConversationLifecycleState::Quiescent
    }

    /// The settlement handoff signal of this runtime: fired once per
    /// attempt settlement, so a headless driver can await the
    /// authoritative state transfer deterministically instead of by
    /// polling.
    #[must_use]
    pub fn settlement_signal(&self) -> &tokio::sync::Notify {
        &self.inner.settlement
    }

    /// The extracted external-auxiliary service (Issue #606). Composed
    /// consumers (session view Host, session title) use it directly; the
    /// runtime keeps this handle only for drain sequencing.
    #[must_use]
    pub fn external_auxiliary(
        &self,
    ) -> Arc<crate::runtime::auxiliary::external::ExternalAuxiliary> {
        self.inner.external_auxiliary.clone()
    }

    pub(crate) fn store(&self) -> Arc<rustx_session::Session> {
        self.inner.store.clone()
    }

    pub(crate) fn clock(&self) -> Arc<dyn RuntimeClock> {
        self.inner.clock.clone()
    }

    pub(crate) fn install_host_task(
        &self,
        task: impl FnOnce() -> tokio::task::JoinHandle<()>,
    ) -> Result<(), rustx_model::context::error::ContextError> {
        let _state = self.inner.lock_state();
        if self.inner.lifecycle.state() != ConversationLifecycleState::Inactive {
            return Err(rustx_model::context::error::ContextError::new(
                rustx_model::context::error::ContextErrorKind::Cancelled,
                "host task installation requires an inactive runtime",
            ));
        }
        let mut slot = self.inner.host_task.lock().expect("host task slot");
        if slot.is_some() {
            return Err(rustx_model::context::error::ContextError::new(
                rustx_model::context::error::ContextErrorKind::AuxiliaryBusy,
                "a host task is already installed",
            ));
        }
        *slot = Some(task());
        Ok(())
    }

    pub(crate) async fn attempt_settlement(&self, after: u64) -> NativeAttemptSettlement {
        loop {
            let notified = self.inner.settlement.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(receipt) = self
                .inner
                .lock_state()
                .foreground
                .latest_settlement
                .clone()
                .filter(|receipt| receipt.ordinal > after)
            {
                return receipt;
            }
            notified.await;
        }
    }

    #[cfg(test)]
    pub(crate) fn settlement_ordinal_for_test(&self) -> u64 {
        self.inner
            .lock_state()
            .foreground
            .latest_settlement
            .as_ref()
            .map_or(0, |receipt| receipt.ordinal)
    }

    /// The child's control handle (Issue #606): `Some` exactly when the
    /// declared [`ConversationRole`] is a child role (`SubagentChild` or
    /// `WorkflowAgentRun`), `None` for `Root`. Available from composition
    /// while `Inactive`; it does not wait for activation.
    #[must_use]
    pub fn child_control(&self) -> Option<child::ChildControl> {
        self.inner
            .role
            .is_child()
            .then(|| child::ChildControl::new(self.clone()))
    }

    #[cfg(test)]
    pub(crate) fn coordinator_probe(&self) -> &Mutex<Option<CoordinatorProbe>> {
        &self.inner.probe
    }
}

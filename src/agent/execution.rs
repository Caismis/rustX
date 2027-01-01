//! The deterministic agent execution loop (M3 + M4 context integration).
//!
//! The loop turns one provider-independent `ModelStreamItem` stream into an
//! attempt execution. Canonical `Event(ModelEvent)` items enter assembly;
//! ephemeral `Progress` items only advance request-local deadlines:
//!
//! ```text
//! input
//!  ↓
//! WorkingSet + pending
//! FreshInboundTurn
//!  ↓
//! Context Assembly (native + extension + deferred post-tool proposals)
//!  ↓
//! PreStepPolicy → Enter | Reject(reason)
//!  ↓
//! transient staged context / PreparedModelTurn (nothing commits)
//!  ↓
//! cancellation-vs-start arbitration
//!    ├─ cancel: discard staged request
//!    └─ start: fused durable model-turn-start transaction
//!  ↓
//! provider invocation
//!  ↓
//! ModelStreamItem (canonical Event or ephemeral Progress)
//!  ├─ Progress → request deadline state only
//!  └─ Event → message assembly + RuntimeEvent emission
//!  ↓
//! tool calls (if requested): resolve, execute, record
//!  ↓
//! tool batch structural settlement → ToolResultObserver pass →
//! Agent-Loop-owned deferred context buffer
//!  ↓
//! TurnCompleted → safe boundary → one finite inbound mailbox drain
//!  ↓
//! continuation (or proactive compaction / compact-and-retry on overflow)
//!  ↓
//! terminal settlement candidate → durable terminal RuntimeEvent when commit succeeds
//! ```
//!
//! Ownership: the loop owns execution semantics, message assembly, tool
//! execution, continuation state, cancellation observation, context assembly,
//! request admission/snapshots, fresh-inbound lifecycle, safe-boundary inbound
//! consumption, and lifecycle-extension coordination. The durable
//! `rustx_session::Session` owns canonical facts and the Event Journal; the loop
//! keeps only bounded active execution state and the current conversation
//! working set. The adapter owns provider protocol translation only. No
//! provider protocol concept appears in this module.
//!
//! The typed lifecycle seams of Issue #56 live on the required immutable
//! [`AttemptLifecycle`]: exactly one [`PreStepPolicy`] evaluation per primary
//! step and exactly one [`ToolResultObserver`] pass per structurally settled
//! tool batch. Neither seam receives canonical-history, tool-identity,
//! cancellation, or terminal authority, and neither can create a second
//! context-admission path: deferred post-tool proposals re-enter the same
//! Context Assembly → pre-step policy → admission pipeline as every other
//! proposal.
//!
//! [`PreStepPolicy`]: super::lifecycle::PreStepPolicy
//! [`ToolResultObserver`]: super::lifecycle::ToolResultObserver
//!
//! The context path is mandatory: every normal `AgentExecution` is
//! constructed with a [`ContextRuntime`], and there is exactly one normal
//! execution model — no no-context/unbounded mode. Agent Status is optional
//! `FreshInbound`/`PostToolBatch` enrichment for an already-existing primary
//! step. The conversation inbound mailbox is owned by the conversation tool runtime: the loop drains exactly
//! `tool_runtime.mailbox()` at every safe boundary, so background terminal
//! notifications always enter the same mailbox the Agent Loop drains.
//! Cancellation is a generic Agent Loop invariant for every execution:
//! observable cancellation is checked before every model turn begins.

use rustx_events::types::RuntimeEvent;
mod compaction;
mod construction;
mod deferred;
mod publication;
mod recovery;
pub mod request;
mod start;
mod step;
#[cfg(test)]
pub(crate) use step::tests::workflow_tool_turn;
mod stream;
mod terminal;
#[cfg(test)]
pub(crate) mod test_sync;
mod tools;

use self::publication::OpenPublication;
use self::start::RequestMeasurements;
use self::step::LogicalStep;
use self::tools::PendingPostToolBatch;
use super::lifecycle::AttemptLifecycle;
use crate::runtime::driver::RuntimeObserver;

use crate::capabilities::AttemptCapabilityLease;
use crate::context::{ContextRuntime, DeferredContextProposal};
use rustx_host::cancellation::AgentCancellation;
use rustx_session::working_set::WorkingSet;

use crate::model::session::AttemptModelSnapshot;
use crate::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId, RequestId};
use crate::runtime::inbound::{FreshInboundTurn, InitialTurnTrigger};
use crate::tools::runtime::ConversationToolRuntime;
use rustx_events::types::AttemptOutcome;
use rustx_host::coalescer::CoalescePolicy;
use rustx_model::deadline::ModelTimeoutPolicy;
use rustx_model::generation::GenerationSafetyPolicy;
use rustx_model::generation_evidence::GenerationTiming;
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::runtime::continuation::ProviderContinuationState;
use rustx_transcript::runtime::monotonic::MonotonicClock;
use rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy;
use std::sync::Arc;

#[derive(Clone, Copy, Default)]
struct Delivery<'a> {
    live: Option<&'a RuntimeObserver>,
    #[cfg(test)]
    capture: Option<&'a dyn super::ExecutionCapture>,
}

impl Delivery<'_> {
    fn committed_event(
        self,
        attempt: &AttemptId,
        envelope: &rustx_events::types::RuntimeEventEnvelope,
    ) {
        #[cfg(not(test))]
        let _ = attempt;
        if let Some(live) = self.live {
            live.committed_event(envelope);
        }
        #[cfg(test)]
        if let Some(capture) = self.capture {
            capture.observe_event(
                attempt,
                &envelope.event,
                envelope.sequence,
                envelope.tool_occurrence.as_ref(),
                envelope.observation.as_ref().and_then(|item| {
                    item.get::<rustx_session::observation::NativeObservationBatch>()
                }),
            );
        }
    }
}

/// The bounded M4 recovery budget for `ContextWindowExceeded`.
///
/// Context-overflow recovery is semantic compaction, not generic transient
/// retry. It remains one recovery opportunity per logical model step, while
/// both recovery paths share the actual-request ordinal owned by the Agent
/// Loop.
pub const MAX_CONTEXT_OVERFLOW_RETRIES_PER_MODEL_TURN: u32 = 1;

/// The maximum number of adapter-classified transient retries in one logical
/// model step.
pub const MAX_TRANSIENT_MODEL_RETRIES_PER_LOGICAL_STEP: u32 = 3;

/// The bounded **semantic corrective-generation** budget of one logical
/// model step, counted in semantic generations.
///
/// A physical generation can fail semantically in several ways: its tool
/// intent cannot cross `ToolCall` acceptance (Issue #201), one of its
/// generated channels deterministically degenerates, or it exhausts a
/// generation budget before completing (Issue #203). Every one of those is
/// the same kind of fact — *this generation is unusable* — so they share one
/// budget rather than each owning a private retry:
///
/// ```text
/// logical model step
///   semantic generation #1
///       accepted        -> commit
///       semantic anomaly
///           budget unused -> discard, bounded ephemeral correction,
///                            semantic generation #2
///           budget spent  -> explicit terminal generation failure
/// ```
///
/// With a budget of one, a logical step can never have a third semantic
/// generation caused by these conditions, in any order. `malformed ->
/// degeneration -> corrective` and `degeneration -> malformed -> corrective`
/// are not representable, because the second anomaly finds the budget spent.
///
/// This counts generations, not requests. One corrective generation may be
/// realized by several actual provider requests when a transport failure or
/// a context overflow interrupts it; those are attempts at the same frozen
/// semantic state and consume the transient and overflow budgets, never this
/// one. The step-owned `SemanticGenerationRecovery` state owns that
/// distinction.
///
/// This budget is deliberately separate from — and never resets — the
/// transient transport budget, the context-overflow recovery budget, or any
/// Tool-side behaviour. It is keyed on the error classes
/// `SemanticGenerationAnomaly::classify` recognizes, which no other recovery
/// path accepts.
pub const MAX_SEMANTIC_CORRECTIVE_GENERATIONS_PER_LOGICAL_STEP: u32 = 1;

/// The number of consecutive malformed tool batches that ends an attempt.
///
/// A batch is malformed when the provider cut the turn off at its output
/// limit, or when every call has unusable argument text or an undeclared
/// name. Each such batch settles in band as failed `ToolResult`s so the model
/// can correct itself, and this bound stops a model that never does from
/// looping on those results.
pub const MAX_CONSECUTIVE_MALFORMED_TOOL_BATCHES: u32 = 3;

/// Everything the loop needs to know about one attempt.
#[derive(Debug, PartialEq)]
pub struct AgentExecutionRequest {
    /// The agent being executed.
    pub agent_id: AgentId,
    /// The conversation the attempt belongs to.
    pub conversation_id: ConversationId,
    /// The attempt identity reported by attempt-level events.
    pub attempt_id: AttemptId,
    /// The one canonical conversation state the attempt takes ownership of.
    ///
    /// Ownership transfers into the attempt: while the attempt runs it is
    /// the single mutable conversation authority, and settlement transfers
    /// the state back to the host through
    /// [`AgentExecutionResult::conversation`]. There is deliberately no
    /// clone-based `initial_messages` API, so two independently mutable
    /// conversation copies are not representable.
    pub conversation: WorkingSet,
    /// The explicit execution trigger of the attempt's first model turn.
    ///
    /// Fresh inbound identity is explicit execution state, never inferred
    /// from message role or history shape. [`InitialTurnTrigger::FreshInbound`]
    /// makes the `FreshInbound` Agent Status opportunity eligible.
    pub initial_turn_trigger: InitialTurnTrigger,
    /// The one immutable model ownership object of the attempt.
    ///
    /// The loop receives exactly this instead of independent
    /// mutable-looking model fields. Every model turn of the attempt — the
    /// first request, every tool→model continuation, every context-overflow
    /// retry, every proactive-compaction continuation, and every compaction
    /// summary — uses this frozen snapshot and never reads live session
    /// model state.
    pub model: AttemptModelSnapshot,
}

/// The durable authority stage that failed while an attempt was executing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurableFailureKind {
    /// A canonical Message Ledger/Surface commit failed.
    CanonicalCommit,
    /// The immutable request-start snapshot/event transaction failed.
    RequestStart,
    /// The atomic compaction transition failed.
    Compaction,
    /// A standalone or terminal Event Journal append failed.
    EventJournal,
    /// A durable publication-plane transition failed: a stream could not
    /// open, frames could not be staged before release, the publication
    /// terminal could not commit, or an audit could not terminalize.
    Publication,
}

impl DurableFailureKind {
    /// The stable coordinator diagnostic name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CanonicalCommit => "canonical_commit",
            Self::RequestStart => "request_start",
            Self::Compaction => "compaction",
            Self::EventJournal => "event_journal",
            Self::Publication => "publication",
        }
    }
}

/// The deterministic result of one attempt execution.
///
/// The `outcome` field is the execution state-machine settlement candidate;
/// it remains meaningful when the final terminal Event Journal append fails,
/// in which case no terminal fact is published and `durable_failure_kind` is
/// `EventJournal`.
///
/// `conversation` is the bounded current working state handed back to the
/// host: active Ledger bodies and the current Conversation Surface. The
/// complete append-only Ledger and historical Surface revisions remain in the
/// durable `rustx_session::Session` and are read there on demand.
#[derive(Debug, PartialEq)]
pub struct AgentExecutionResult {
    /// The executed attempt.
    pub attempt_id: AttemptId,
    /// The platform outcome of the execution settlement candidate. For a
    /// normally settled attempt it is also the outcome of the one committed
    /// terminal event; a terminal Event Journal failure can leave that event
    /// absent while this value remains available to the coordinator.
    pub outcome: AttemptOutcome,
    /// The bounded current conversation read model, transferred back to the
    /// runtime. Historical durable facts remain in `rustx_session::Session`.
    pub conversation: WorkingSet,
    /// The durable-authority failure the attempt encountered, when one
    /// caused or contributed to its failure settlement (Issue #63).
    ///
    /// The coordinator uses this to keep its durability-health state
    /// honest: after an active-attempt durable canonical-write failure the
    /// runtime must not return to a false healthy state and admit further
    /// work as though storage were fine. The in-memory conversation state
    /// handed back stayed consistent with the durable Ledger — a failed
    /// durable commit installed nothing — but the durable authority itself
    /// is marked failed.
    pub durable_failure: Option<String>,
    /// The typed durable stage associated with [`Self::durable_failure`].
    pub durable_failure_kind: Option<DurableFailureKind>,
    /// Final reminder consumption identity for the current context activation.
    pub permission_reminder_consumed:
        Option<rustx_declarations::runtime::permission::mode::ExecutionPermissionMode>,
    /// Native task identity of the last successful primary request start.
    pub permission_task_message: Option<MessageId>,
}

impl AgentExecutionResult {
    /// The hot committed message bodies available in the settled attempt, in
    /// current Surface order. After a durable restart this is the current
    /// Surface working set; use the `rustx_session::Session` for Ledger commit order
    /// and retired history.
    ///
    /// This explicitly enumerates the hot Ledger read model. The engine's
    /// normal projection and compaction paths never enumerate the durable
    /// historical Ledger; callers needing retired history page the store.
    #[must_use]
    pub fn messages(&self) -> Vec<MessageBlock> {
        self.conversation.active_messages()
    }

    /// The active ordered message identities of the settled Conversation
    /// Surface.
    #[must_use]
    pub fn active_ids(&self) -> Vec<MessageId> {
        self.conversation.active_ids()
    }
}

#[derive(Clone)]
pub(crate) struct AgentExecutionRuntimePolicy {
    pub(crate) workspace_changes: Option<Arc<crate::workspace_changes::ChangeRecording>>,
    pub(crate) model_timeout_policy: ModelTimeoutPolicy,
    pub(crate) tool_deadline_policy: ToolExecutionDeadlinePolicy,
    pub(crate) monotonic_clock: Arc<dyn MonotonicClock>,
    pub(crate) subagent_context: Option<crate::runtime::subagent::NativeExecutionContext>,
    pub(crate) role: crate::runtime::ConversationRole,
    pub(crate) approval_mode:
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
    pub(crate) last_permission_reminder_mode:
        Option<rustx_declarations::runtime::permission::mode::ExecutionPermissionMode>,
    pub(crate) permission_task_message: Option<MessageId>,
    pub(crate) asynchronous: Option<Arc<dyn crate::context::asynchronous::CompactionCoordinator>>,
}

pub(crate) enum StagedInbound {
    Initial(Arc<rustx_session::PendingBatch>, u64),
    Step(Arc<rustx_session::PendingBatch>),
}

impl StagedInbound {
    pub(crate) fn initial(batch: rustx_session::PendingBatch, received: u64) -> Self {
        let through = received.max(batch.watermark.get());
        Self::Initial(batch.into(), through)
    }

    fn batch(&self) -> &Arc<rustx_session::PendingBatch> {
        match self {
            Self::Initial(batch, _) | Self::Step(batch) => batch,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CachedRecallDecision {
    input_key: Vec<MessageId>,
    checkpoint_id: rustx_identity::CheckpointId,
    exposure: rustx_declarations::capabilities::selection::SourceExposure,
    pointers_block: Option<String>,
}

/// One agent attempt execution.
///
/// The loop borrows the model adapter, the immutable tool registry, the
/// attempt cancellation signal, and owns the attempt capability lease, the
/// mandatory M4 context runtime, the conversation tool runtime (whose
/// canonical mailbox the loop drains), the execution state machine, the
/// bounded current read model, the retained continuation state, and the
/// pending `FreshInbound` trigger and attempt-local `PostToolBatch` opportunity.
pub struct AgentExecution<'a> {
    asynchronous: Option<Arc<dyn crate::context::asynchronous::CompactionCoordinator>>,
    workspace_changes: Option<Arc<crate::workspace_changes::ChangeRecording>>,
    request: AgentExecutionRequest,
    capability: AttemptCapabilityLease,
    cancellation: &'a AgentCancellation,
    tool_runtime: &'a ConversationToolRuntime,
    store: std::sync::Arc<rustx_session::Session>,
    conversation: WorkingSet,
    durable_failure: Option<String>,
    durable_failure_kind: Option<DurableFailureKind>,
    pending_continuation: Option<ProviderContinuationState>,
    continuation_owner: Option<MessageId>,
    continuation_source: Option<rustx_model::accepted::AcceptedOutputContinuationSource>,
    pending_fresh_inbound: Option<FreshInboundTurn>,
    active_input_wave_ids: Vec<MessageId>,
    cached_recall_decision: Option<CachedRecallDecision>,
    pub(crate) staged_inbound: Option<StagedInbound>,
    goal_human_grant: std::sync::Mutex<Option<crate::goal::GoalHumanGrant>>,
    goal_executor: Option<rustx_transcript::goal::GoalRef>,
    schedule_authorization: std::sync::Mutex<Option<crate::scheduler::control::ScheduleHumanGrant>>,
    pending_post_tool_batch: Option<PendingPostToolBatch>,
    stop_boundary: Option<rustx_transcript::hooks::StopBoundary>,
    context_runtime: ContextRuntime,
    subagent_context: Option<crate::runtime::subagent::NativeExecutionContext>,
    role: crate::runtime::ConversationRole,
    workflow_output_feedback: Option<String>,
    malformed_tool_batches: u32,
    lifecycle: AttemptLifecycle,
    logical_step: LogicalStep,
    compaction_control: compaction::CompactionControl,
    deferred_context: Vec<DeferredContextProposal>,
    context_generation_serial: u64,
    measurements: RequestMeasurements,
    last_request_id: Option<RequestId>,
    generation_timing: Option<GenerationTiming>,
    publication_policy: CoalescePolicy,
    monotonic_clock: std::sync::Arc<dyn MonotonicClock>,
    model_timeout_policy: ModelTimeoutPolicy,
    /// The resolved runtime generation-safety policy of every actual request
    /// admitted by this attempt, frozen once from the attempt's own model
    /// invocation. It is execution state, never model input.
    generation_policy: GenerationSafetyPolicy,
    tool_deadline_policy: ToolExecutionDeadlinePolicy,
    publication: Option<OpenPublication>,
    publication_settlement_failed: bool,
    delivery: Delivery<'a>,
    #[cfg(test)]
    pauses: test_sync::ExecutionPauses,
    turn: u32,
    terminal_emitted: bool,
    entry: rustx_session::claim::Action,
    precommitted_terminal: Option<RuntimeEvent>,
    pub(crate) permission_reminder:
        rustx_transcript::runtime::permission::reminder::PermissionReminderState,
    pub(crate) permission_task:
        Option<std::sync::Arc<crate::runtime::permission::PermissionTaskEvidence>>,
    pub(crate) committed_permission_task_message: Option<MessageId>,
}

#[cfg(test)]
mod recall_tests;
#[cfg(test)]
pub(crate) mod test_fixtures;

mod model_settlement;
mod stop_hooks;

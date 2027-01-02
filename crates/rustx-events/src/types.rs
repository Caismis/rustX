//! The canonical runtime event protocol.
//!
//! A [`RuntimeEvent`] is an execution/process fact, never a model-context
//! fact. The absolute invariant is:
//!
//! ```text
//! RuntimeEvent = execution/process fact
//! MessageBlock = model-context fact
//! ```
//!
//! Tool progress is an event, never a message block.
//! Events are append-only and a successful durable append commits before
//! external publication through the durable `rustx_session::Session`. If a
//! required append fails, the event is not published or fabricated in a
//! local projection. The envelope owns the durable identity and ordering: a
//! monotonic sequence and a stable event id, plus conversation/attempt/turn
//! identity and a UTC timestamp.
//!
//! AG-UI is an output projection of these events and is never the internal
//! representation.
//!
//! ## Attempt settlement
//!
//! A normally settled attempt has exactly one committed terminal event. The
//! terminal events are
//! [`RuntimeEvent::AttemptCompleted`], [`RuntimeEvent::AttemptCancelled`],
//! [`RuntimeEvent::AttemptTimedOut`],
//! [`RuntimeEvent::AttemptLimitExceeded`], and
//! [`RuntimeEvent::AttemptFailed`], and they map one-to-one to
//! [`AttemptOutcome`] variants. A terminal event carries only the data valid
//! for that state: in particular `AttemptCompleted` carries a finish reason
//! and no outcome payload, so a failed/cancelled/timed-out attempt can never
//! be encoded as a completion. Unknown payload fields are rejected. The
//! Agent Loop keeps its execution settlement candidate separately; if the
//! final terminal append fails, no terminal event exists and the result
//! reports the typed durable failure instead of deriving an outcome from a
//! fabricated event.
//!
//! ## Committed messages
//!
//! [`RuntimeEvent::AssistantMessageCommitted`] and
//! [`RuntimeEvent::ToolMessageCommitted`] reference the committed message by
//! its stable [`MessageId`] and never embed the message content. Canonical
//! message content lives only in the durable Message Ledger; the Event
//! Journal records the execution fact. This keeps exactly one authoritative
//! copy of message content.
//!
//! Committed-message events share the `rustx_session::Session` transaction with the
//! Ledger body they reference. Compaction and request-start facts use the
//! same reference-ordering rule. Persist-before-publish appends the committed
//! envelope before observers or external projections see it.
//!
//! Workflow lifecycle and join events are an explicit exception at their
//! producer boundary: they are best-effort observability facts. When their
//! append succeeds they are ordinary durable Journal rows, but an append
//! failure does not alter Workflow control flow or terminal authority. The
//! successful Workflow child value and native terminal fact remain a required
//! atomic durable transition.
//!
//! ## What the Event Journal deliberately does not carry
//!
//! High-frequency Assistant streaming content is **not** an Event Journal
//! fact (Issue #108). Assistant text, reasoning, refusal, and tool-call
//! argument increments belong to the durable publication plane
//! (the `publication` plane), which owns its own bounded coalescing policy,
//! its own staging rows, and its own terminal marker. The Journal keeps the
//! low-frequency recovery-significant semantic facts only, so its size is
//! O(execution facts) rather than O(provider deltas).
//!
//! The Journal therefore owns exactly two of the three Issue #108
//! linearization points — P ([`RuntimeEvent::ModelRequestCompleted`]) and C
//! ([`RuntimeEvent::AssistantMessageCommitted`]) — while U lives in the
//! publication plane. The required ordering is `P < U < C`.
//!
//! ## Human interaction audit
//!
//! [`RuntimeEvent::InteractionRequested`] and
//! [`RuntimeEvent::InteractionSettled`] (Issue #109) are the low-frequency
//! semantic facts of the Questionnaire/Approval plane. They are **audit evidence
//! only**: the pending waiter that they describe is process-owned workflow
//! state and is never reconstructed from them. In particular a historical
//! `InteractionSettled(Approved)` never authorizes a tool execution after a
//! restart. Keypresses, focus changes, editing state, and TUI presentation
//! details are not interaction facts and never enter the Journal.
//!
//! The audit vocabulary itself — [`InteractionSubject`],
//! [`InteractionSettlement`], the argument digest, and the bounded-payload
//! contract every backend enforces — lives in
//! [`crate::interaction`].

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::interaction::{InteractionSettlement, InteractionSubject};
use crate::runtime::subagent::SubagentName;
use rustx_identity::{
    AgentId, AttemptId, AuxiliaryCallId, ConversationId, EventId, InteractionId, MessageId,
    RequestId, SubagentId, ToolCallId, ToolExecutionId, ToolId, TurnId,
};
use rustx_model::auxiliary::{
    AuxiliaryAttribution, AuxiliaryBusinessSource, AuxiliaryCallOutcome, AuxiliaryFingerprint,
    AuxiliaryInputEvidence, AuxiliaryRequestEvidence,
};
use rustx_model::error::ModelError;
use rustx_model::generation_evidence::GenerationEvidence;
use rustx_model::snapshot::ModelRequestOwner;
use rustx_model::types::ModelUsage;
use rustx_transcript::message::types::ContributionEmission;
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::types::{CancellationReason, RuntimeError, TokenMeasurement};
use rustx_transcript::runtime::workflow::WorkflowId;
use rustx_transcript::tools::types::{ToolExecutionResult, ToolProgress};
use rustx_workflow::syntax::WorkflowPort;

/// The terminal domain that owns a committed subagent child.
///
/// Normal children settle through the native parent-inbound publication path.
/// Workflow children settle directly into the `WorkflowRuntime` boundary and
/// must never be recovered as parent notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubagentOwnershipKind {
    /// The ordinary named-Subagent parent-inbound protocol.
    Normal,
    /// The native Workflow Agent terminal protocol.
    Workflow,
}

/// Finite canonical C evidence returned by the existing Journal append transaction.
/// The original provider and Message identities remain in their authoritative stores.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolObservationOccurrence {
    pub tool_ordinal: u64,
    pub ledger_position: u64,
    pub block_index: rustx_transcript::message::types::ContentBlockIndex,
}

/// The envelope around every durable runtime event.
/// The committing store's ephemeral observation receipt carried on an envelope.
///
/// The receipt is committer-private: the envelope transports it unchanged for
/// the same transaction's in-process consumers and never serializes it. Only
/// the committing store knows the concrete batch type it packed.
#[derive(Clone)]
pub struct EphemeralObservation(std::sync::Arc<dyn std::any::Any + Send + Sync>);

impl EphemeralObservation {
    /// Packs a committer-owned receipt for envelope transport.
    pub fn new<T: Send + Sync + 'static>(receipt: std::sync::Arc<T>) -> Self {
        Self(receipt)
    }

    /// The receipt for its committer's own concrete type, otherwise `None`.
    #[must_use]
    pub fn get<T: 'static>(&self) -> Option<&T> {
        self.0.downcast_ref::<T>()
    }

    /// The receipt `Arc` for its committer's concrete type, preserving pointer
    /// identity with the packed value.
    #[must_use]
    pub fn as_arc<T: Send + Sync + 'static>(&self) -> Option<std::sync::Arc<T>> {
        std::sync::Arc::clone(&self.0).downcast::<T>().ok()
    }

    /// The mutable receipt for its committer's concrete type when the packed
    /// `Arc` is uniquely owned.
    pub fn get_mut<T: 'static>(&mut self) -> Option<&mut T> {
        std::sync::Arc::get_mut(&mut self.0)?.downcast_mut::<T>()
    }

    /// The mutable receipt for its committer's concrete type, cloning the
    /// packed value first when the `Arc` is shared (copy-on-write). `None`
    /// when the packed value is a different concrete type.
    ///
    /// Other holders keep observing the pre-update value, matching
    /// `Arc::make_mut` semantics for the concrete payload.
    pub fn make_mut<T: Clone + Send + Sync + 'static>(&mut self) -> Option<&mut T> {
        self.0.downcast_ref::<T>()?;
        if std::sync::Arc::get_mut(&mut self.0).is_none() {
            let shared = std::sync::Arc::clone(&self.0).downcast::<T>().ok()?;
            self.0 = std::sync::Arc::new((*shared).clone());
        }
        std::sync::Arc::get_mut(&mut self.0)?.downcast_mut::<T>()
    }
}

impl std::fmt::Debug for EphemeralObservation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("EphemeralObservation")
    }
}
#[allow(clippy::struct_field_names)]
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]

pub struct RuntimeEventEnvelope {
    /// Stable identity of this event.
    pub event_id: EventId,
    /// Monotonic sequence within the conversation. Allocation is committed
    /// by the native durable `rustx_session::Session` before publication.
    pub sequence: u64,
    /// Finite native append receipt evidence; absent from the durable Event schema.
    /// Only the committing store may populate this canonical Tool occurrence.
    #[serde(skip)]
    #[schemars(skip)]
    pub tool_occurrence: Option<ToolObservationOccurrence>,
    /// Finite immutable source receipt; never part of the durable Event protocol.
    #[serde(skip)]
    #[schemars(skip)]
    pub observation: Option<EphemeralObservation>,
    /// The conversation this event belongs to.
    pub conversation_id: ConversationId,
    /// The attempt this event belongs to, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<AttemptId>,
    /// The turn this event belongs to, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// UTC timestamp of the event.
    pub timestamp: DateTime<Utc>,
    /// The typed event payload.
    pub event: RuntimeEvent,
}

impl PartialEq for RuntimeEventEnvelope {
    fn eq(&self, other: &Self) -> bool {
        self.event_id == other.event_id
            && self.sequence == other.sequence
            && self.conversation_id == other.conversation_id
            && self.attempt_id == other.attempt_id
            && self.turn_id == other.turn_id
            && self.timestamp == other.timestamp
            && self.event == other.event
    }
}

/// The recovery budget that authorized a new primary model request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelRetryRecovery {
    TransientBackoff,
    ContextOverflowCompact,
    CorrectiveGeneration,
}

/// An execution/process fact produced by the runtime.
///
/// Event payloads are self-describing: they carry the identities they need
/// even when the envelope also carries the enclosing attempt or turn. Unknown
/// payload fields are rejected so stale or contradictory encodings cannot
/// silently deserialize.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    strum::AsRefStr,
    strum::VariantNames,
)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[strum(serialize_all = "snake_case")]
pub enum RuntimeEvent {
    /// The native owner reserved dispatch. Backend execution may still be unconfirmed.
    HookRunStarted {
        run: rustx_transcript::hooks::HookRunIdentity,
        input: serde_json::Value,
    },
    /// Native Stop recovery transition, committed alongside its decision and applied receipts.
    HookStopBoundary {
        boundary: Option<Box<rustx_transcript::hooks::StopBoundary>>,
    },
    HookRunSettled {
        evidence: Option<Box<rustx_transcript::hooks::HookEvidence>>,
        run: rustx_transcript::hooks::HookRunIdentity,
        outcome: Option<rustx_transcript::hooks::HookOutcome>,
        disposition: rustx_transcript::hooks::HookDisposition,
    },
    /// Observational Goal facts; never replayed as Goal state.
    Goal {
        fact: rustx_transcript::goal::GoalFact,
    },
    /// Execution evidence without invented canonical model framing.
    NativeToolInvocation {
        invocation_id: rustx_transcript::tools::types::ToolInvocationId,
        tool_id: ToolId,
        fact: rustx_transcript::tools::invocation::NativeInvocationFact,
    },
    /// An attempt started executing.
    AttemptStarted {
        /// The attempt identity.
        attempt_id: AttemptId,
    },
    /// The attempt settled by completing; the finish reason explains the
    /// stop. This terminal event never carries a failure outcome.
    AttemptCompleted {
        /// The attempt identity.
        attempt_id: AttemptId,
        /// The normalized provider finish reason.
        finish_reason: ModelFinishReason,
    },
    /// The attempt settled by cancellation.
    AttemptCancelled {
        /// The attempt identity.
        attempt_id: AttemptId,
        /// Why the attempt was cancelled.
        reason: CancellationReason,
    },
    /// The attempt settled because it exceeded its runtime time budget.
    AttemptTimedOut {
        /// The attempt identity.
        attempt_id: AttemptId,
    },
    /// The attempt settled because it exceeded one of its execution limits.
    AttemptLimitExceeded {
        /// The attempt identity.
        attempt_id: AttemptId,
        /// Which limit was exceeded.
        limit: AttemptLimit,
    },
    /// The attempt settled by failure.
    AttemptFailed {
        /// The attempt identity.
        attempt_id: AttemptId,
        /// The normalized failure, preserving a `ModelError` when a model
        /// request exhausted its retry policy.
        error: AttemptFailure,
    },

    /// A turn started.
    TurnStarted,
    /// A turn completed.
    TurnCompleted,

    /// Durable intent to execute a model request. This fact commits before
    /// adapter invocation and does not prove the adapter was called.
    ModelRequestStarted {
        /// The owner of this physical request. For Agent requests, the primary
        /// Request Snapshot remains the authority for request identity.
        owner: ModelRequestOwner,
        /// The exact immutable request identity this start fact commits.
        request_id: RequestId,
        /// The model selected by the frozen invocation. For Agent requests,
        /// this projection must agree with the primary Request Snapshot.
        model: String,
    },
    /// One semantic contribution emission became durable with its owning
    /// model-turn start. This is a canonical-message-referencing fact and may
    /// only be inserted by the combined start transition.
    ContextContributionEmitted {
        /// Registration-bound owner of the local semantic key.
        producer: rustx_identity::ContextContributorIdentity,
        /// The exact request whose start accepted the emission.
        request_id: RequestId,
        /// The canonical Agent Status User message visible to the model.
        message_id: MessageId,
        /// The module-owned semantic emission identity.
        emission: ContributionEmission,
        /// The store-assigned Todo progress sequence at the model-turn-start
        /// commit. This is the cooldown origin for the emitted Todo reminder;
        /// it is never supplied by status preparation.
        logical_step_origin: u64,
    },
    /// A model request completed successfully.
    ///
    /// This is the **P** linearization point of Issue #108: the durable fact
    /// that one exact provider request produced an outcome. It is deliberately
    /// never combined with the publication outcome (U) or with canonical
    /// Assistant acceptance (C); each is a different fact and a crash between
    /// them must stay distinguishable.
    ModelRequestCompleted {
        /// Exact owner repeated from the authoritative request-start fact.
        owner: ModelRequestOwner,
        /// The exact provider request whose outcome this fact records.
        request_id: RequestId,
        /// Why the generation finished.
        finish_reason: ModelFinishReason,
        /// Final usage, when reported.
        usage: Option<ModelUsage>,
        /// Settled provider-independent generation timing evidence for this
        /// exact request, measured against its own dispatch frontier.
        ///
        /// This is execution evidence, not canonical history: it never
        /// enters the Message Ledger, never reaches a provider adapter, and
        /// no recovery, settlement, or cancellation decision reads it. It is
        /// absent only for a request whose terminal was recorded without an
        /// observed generation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<GenerationEvidence>,
    },
    /// A model request failed with a normalized error.
    ModelRequestFailed {
        /// Exact owner repeated from the authoritative request-start fact.
        owner: ModelRequestOwner,
        /// The exact provider request that failed.
        request_id: RequestId,
        /// The normalized model error.
        error: ModelError,
        /// Latest trustworthy cumulative provider usage observed for this
        /// exact request before failure, when any.
        usage: Option<ModelUsage>,
        /// Settled provider-independent generation timing evidence for this
        /// exact request. A generation that streamed output before failing
        /// keeps a truthful first-output offset; one that failed before
        /// producing anything keeps none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<GenerationEvidence>,
    },
    /// Durable start of one bounded auxiliary Call.
    ///
    /// Call facts carry bounded consumer-defined attribution, explicit input authority, and
    /// semantic/invocation fingerprints. They never carry prompt bytes,
    /// generated output, credentials, budgets, or transport correlation.
    AuxiliaryCallStarted {
        call_id: AuxiliaryCallId,
        purpose: AuxiliaryAttribution,
        trigger: AuxiliaryAttribution,
        business_source: AuxiliaryBusinessSource,
        input: AuxiliaryInputEvidence,
        semantic_input_fingerprint: AuxiliaryFingerprint,
        invocation_fingerprint: AuxiliaryFingerprint,
        selected_message_ids: Vec<MessageId>,
    },
    /// Committed with the preceding failed physical request. Delay is audit evidence;
    /// the live owner retains the absolute monotonic eligibility time.
    AuxiliaryRetryScheduled {
        call_id: AuxiliaryCallId,
        request_id: RequestId,
        next_ordinal: u32,
        delay_ms: u64,
        request_evidence: AuxiliaryRequestEvidence,
    },

    /// Absorbing terminal of one auxiliary Call.
    AuxiliaryCallSettled {
        call_id: AuxiliaryCallId,
        outcome: AuxiliaryCallOutcome,
        /// Final request evidence, or absent for zero-request Call settlement.
        request_evidence: Option<AuxiliaryRequestEvidence>,
    },
    /// A model request was scheduled for retry.
    ModelRetryScheduled {
        /// The exact request whose provider failure caused this schedule.
        failed_request_id: RequestId,
        /// The shared next actual primary-request ordinal.
        retry_number: u32,
        /// Delay before the retry, in milliseconds.
        retry_delay_ms: Option<u64>,
        /// Recovery policy that authorized this retry.
        recovery: ModelRetryRecovery,
        /// One-based position and capacity within that policy's budget.
        retry_index: u32,
        retry_max: u32,
    },

    /// One inbound batch crossed the canonical-adoption linearization point
    /// and became a turn this conversation owes a model answer for.
    ///
    /// This is the durable **answer obligation** of an adopted turn, and the
    /// only durable fact that says "rustX accepted this work". It is committed
    /// inside the adoption transaction itself, so a canonical `UserMessage`
    /// and the obligation to answer it can never disagree.
    ///
    /// The obligation is *consumed* — never re-derived from canonical shape —
    /// by exactly two later facts, whichever commits first:
    ///
    /// ```text
    /// ModelRequestStarted   the turn was carried to the provider; from here
    ///                       the external-outcome plane owns it
    /// attempt terminal      the runtime concluded the turn (completed,
    ///                       cancelled, failed, timed out, limited)
    /// ```
    ///
    /// Recovery therefore continues exactly the turns a live runtime would
    /// still owe an answer for, and supplied bootstrap history — a fork seed,
    /// a persona lineage, a fixture prefix — never acquires an obligation,
    /// because it was never adopted.
    InboundTurnAdopted {
        /// The adopted canonical messages, in inbound sequence order.
        message_ids: Vec<MessageId>,
    },

    /// A complete canonical Assistant message was committed to the Message
    /// Ledger. The event references the message by identity only; message
    /// content is never duplicated into the Event Journal.
    ///
    /// This is the **C** linearization point of Issue #108. For a published
    /// stream the durable store rejects C without U.
    AssistantMessageCommitted {
        /// Identity of the committed message block.
        message_id: MessageId,
        /// Whether the message is an interrupted generation’s committed prefix.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        aborted: bool,
    },

    /// A canonical model tool call entered authorization. This records the
    /// request before review, human approval, or any execution can start.
    ToolCallRequested {
        /// Identity of the requested call.
        tool_call_id: ToolCallId,
        /// Identity of the requested tool.
        tool_id: ToolId,
    },
    /// Tool execution started.
    ToolExecutionStarted {
        /// Identity of the tool call being executed.
        tool_call_id: ToolCallId,
        /// Identity of the executed tool.
        tool_id: ToolId,
    },
    /// Progress of an in-flight tool execution.
    ToolExecutionProgress {
        /// Identity of the executing tool call.
        tool_call_id: ToolCallId,
        /// Identity of the executed tool.
        tool_id: ToolId,
        /// The detached runtime execution instance for background work,
        /// `None` for foreground executions. No fake execution id is
        /// invented for foreground calls.
        execution_id: Option<ToolExecutionId>,
        /// The bounded structured progress notification.
        progress: ToolProgress,
    },
    /// A generic execution-liveness deadline fired for a started foreground
    /// tool execution (Issue #204).
    ///
    /// This fact is cancellation/liveness **intent**, never a settlement
    /// claim: when the owning generic lifecycle recorded it, it requested
    /// executor-owned physical cancellation of exactly this call. The
    /// settlement evidence arrives with the call's terminal
    /// [`RuntimeEvent::ToolExecutionCompleted`] — `TimedOut` when the
    /// executor proved terminal settlement after the deadline,
    /// `OutcomeUnknown` when post-frontier terminality could not be
    /// established, or an ordinary executor-proven outcome that won the
    /// physical race.
    ToolExecutionDeadlineFired {
        /// Identity of the executing tool call.
        tool_call_id: ToolCallId,
        /// Identity of the executed tool.
        tool_id: ToolId,
        /// Which generic deadline fired.
        kind: rustx_transcript::tools::deadline::ToolDeadlineKind,
    },
    /// Physical cancellation was actually requested and delivered to a
    /// started foreground tool execution (Issue #204).
    ///
    /// This fact is distinct from [`RuntimeEvent::ToolExecutionDeadlineFired`]:
    /// that records that a liveness condition won arbitration (intent); this
    /// records that physical cancellation reached the executor — for a
    /// deadline winner, the lifecycle triggering the per-call cancellation
    /// signal; for an attempt winner, the attempt's cancellation reaching
    /// the execution. What cancellation achieved is recorded separately by
    /// [`RuntimeEvent::ToolExecutionSettlementObserved`]; the call's terminal
    /// [`RuntimeEvent::ToolExecutionCompleted`] stays terminal-last.
    ///
    /// Emitted by the foreground generic lifecycle only.
    ToolExecutionCancellationRequested {
        /// Identity of the executing tool call.
        tool_call_id: ToolCallId,
        /// Identity of the executed tool.
        tool_id: ToolId,
        /// Why physical cancellation was requested.
        cause: rustx_transcript::tools::deadline::ToolCancellationCause,
    },
    /// The settlement authority of a cancelled foreground tool execution
    /// returned typed certainty about physical terminality (Issue #204).
    ///
    /// This is the executor's own settlement evidence and nothing else:
    /// `Confirmed` records executor-proven physical terminality,
    /// `Unconfirmed` records that the executor's settlement authority
    /// consumed/reclaimed all rustX-owned local execution ownership while
    /// terminality past the external-effect frontier stayed unprovable. It
    /// is emitted exactly when the executor's settlement control plane
    /// returned — never when it did not: a settlement authority that never
    /// returned is journaled as
    /// [`RuntimeEvent::ToolExecutionSettlementControlFailed`] instead. The
    /// canonical result the evidence selected arrives with the call's
    /// terminal [`RuntimeEvent::ToolExecutionCompleted`].
    ///
    /// Emitted by the foreground generic lifecycle only.
    ToolExecutionSettlementObserved {
        /// Identity of the executing tool call.
        tool_call_id: ToolCallId,
        /// Identity of the executed tool.
        tool_id: ToolId,
        /// The observed certainty of the physical settlement.
        certainty: rustx_transcript::tools::deadline::ToolSettlementCertainty,
    },
    /// The settlement control plane of a cancelled foreground tool
    /// execution violated its contract: the executor's settlement authority
    /// never returned within [`TOOL_SETTLEMENT_CONTROL_GUARD`] after the
    /// cancellation request (Issue #204).
    ///
    /// This is a lifecycle-generated fact, never executor settlement
    /// evidence: it means only that the executor violated the settlement
    /// contract. It does not mean the physical operation stopped, that
    /// local cleanup completed, or that remote termination is known or
    /// unknown for a protocol reason. No
    /// [`RuntimeEvent::ToolExecutionSettlementObserved`] is emitted on this
    /// path; the canonical `OutcomeUnknown` arrives with the call's
    /// terminal [`RuntimeEvent::ToolExecutionCompleted`].
    ///
    /// Emitted by the foreground generic lifecycle only.
    ///
    /// [`TOOL_SETTLEMENT_CONTROL_GUARD`]: rustx_transcript::tools::deadline::TOOL_SETTLEMENT_CONTROL_GUARD
    ToolExecutionSettlementControlFailed {
        /// Identity of the executing tool call.
        tool_call_id: ToolCallId,
        /// Identity of the executed tool.
        tool_id: ToolId,
        /// The lifecycle's record of the settlement-contract violation.
        reason: String,
    },
    /// Tool execution finished and produced a normalized result.
    ToolExecutionCompleted {
        /// Identity of the tool call that finished.
        tool_call_id: ToolCallId,
        /// Identity of the executed tool.
        tool_id: ToolId,
        /// The normalized execution result.
        result: std::sync::Arc<ToolExecutionResult>,
    },
    /// Tool execution failed without producing a result.
    ToolExecutionFailed {
        /// Identity of the failed tool call.
        tool_call_id: ToolCallId,
        /// Identity of the executed tool.
        tool_id: ToolId,
        /// Human-readable failure message.
        error: String,
    },
    /// A complete canonical tool message was committed to the Message
    /// Ledger. The event references the message by identity only.
    ToolMessageCommitted {
        /// Identity of the committed message block.
        message_id: MessageId,
        /// Identity of the tool call the committed message answers.
        tool_call_id: ToolCallId,
    },

    /// Context compaction started.
    CompactionStarted {
        operation_id: rustx_identity::CompactionOperationId,
        mode: crate::context::operation::CompactionMode,
    },
    /// Session-owned operation state, independent of an Attempt lifecycle.
    CompactionOperationUpdated {
        status: crate::context::operation::CompactionOperationStatus,
    },
    /// One locally accepted Summary fragment; this does not commit a checkpoint.
    CompactionChunkAccepted {
        operation_id: rustx_identity::CompactionOperationId,
        accepted_fragments: u32,
        source_manifest: rustx_model::auxiliary::AuxiliarySourceManifest,
        generation: Option<rustx_model::context::checkpoint::SummaryGenerationRef>,
    },
    /// A real compaction command found no eligible history; no checkpoint committed.
    CompactionSkipped {
        operation_id: rustx_identity::CompactionOperationId,
    },
    /// Compaction was cancelled before a checkpoint commit.
    CompactionCancelled {
        operation_id: rustx_identity::CompactionOperationId,
    },
    /// A local typed checkpoint, activation/head and operation receipt committed
    /// atomically with this real completion fact. Derived content is not a Ledger fact.
    CompactionCompleted {
        operation_id: rustx_identity::CompactionOperationId,
        checkpoint_id: rustx_identity::CheckpointId,
        activation_id: rustx_model::context::checkpoint::ProjectionActivationId,
        generation: u64,
        /// The pre-compaction measurement, preserving its provenance.
        tokens_before: TokenMeasurement,
        /// The deterministic estimate of the rebuilt request context.
        estimated_tokens_after: u64,
        /// Native estimated occupancy at the atomic compaction commit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        occupancy: Option<rustx_transcript::context::occupancy::ContextOccupancy>,
    },
    /// Context compaction failed.
    CompactionFailed {
        operation_id: rustx_identity::CompactionOperationId,
        /// Human-readable failure message.
        error: String,
    },
    /// Conversation ownership of one detached background execution
    /// committed durably (Issue #12, M9a).
    ///
    /// This is the **background-start** fact: it commits strictly before the
    /// runner's start gate is released, so no detached external side effect
    /// can begin without durable evidence that this `ToolExecutionId`
    /// existed, which `ToolCall`/tool it belonged to, and that ownership was
    /// committed. Without it, a process restart could not distinguish "a
    /// background execution was owned and never settled" from "no background
    /// execution ever existed", and the deterministic `exec_N` allocator
    /// could reuse an identity that already entered durable authority.
    ///
    /// The fact opens the `background:{execution_id}` durable lifecycle;
    /// [`RuntimeEvent::BackgroundTerminalPublished`] closes it exactly once.
    BackgroundExecutionCommitted {
        /// Completion intent frozen at the ownership transfer.
        intent: rustx_transcript::tools::background::JobIntent,
        /// The detached execution identity allocated by the registry.
        execution_id: ToolExecutionId,
        /// The model-facing Session-wide Job handle allocated by the durable
        /// Session store in this fact's commit transaction.
        job_id: rustx_identity::JobId,
        /// Exact native caller, including the parent occurrence of a Code Mode leaf.
        invocation_id: rustx_transcript::tools::types::ToolInvocationId,
        /// Identity of the executed tool.
        tool_id: ToolId,
        /// The model-facing tool name at dispatch time. Retained so a
        /// recovery-generated terminal notification can name the tool
        /// without consulting the current capability set.
        tool_name: String,
    },
    /// A detached background execution's terminal inbound notification was
    /// durably accepted. The event is committed in the same transaction as
    /// the Pending Inbound row and references that row by `MessageId`; it never
    /// embeds the notification body.
    BackgroundTerminalPublished {
        /// The detached execution identity.
        execution_id: ToolExecutionId,
        /// The pending/canonical `MessageId` of the notification.
        message_id: MessageId,
        /// The terminal state represented by the notification.
        state: BackgroundTerminalState,
    },
    /// Conversation ownership of one asynchronous one-shot subagent child
    /// committed durably (Issue #60).
    ///
    /// This is the **subagent-start** fact: it commits strictly before the
    /// child process receives its delegation, so no child model/tool side
    /// effect can begin without durable evidence that this `SubagentId`
    /// existed, which `ToolCall` delegated it, which child identities it
    /// owns, and that ownership committed. Without it, a process restart
    /// could not distinguish "a child was owned and never settled" from
    /// "no child ever existed", and the conversation-scoped ordinal
    /// allocator could reuse an identity that already entered durable
    /// authority.
    ///
    /// The fact opens the `subagent:{subagent_id}` durable lifecycle;
    /// [`RuntimeEvent::SubagentTerminalPublished`] or
    /// [`RuntimeEvent::SubagentTerminalSettled`] closes it exactly once.
    /// The fact carries no attempt identity: a committed child deliberately
    /// outlives the attempt that started it.
    SubagentOwnershipCommitted {
        /// Stable parent lineage, independent of any activation.
        parent_agent_id: AgentId,
        /// Opaque reference to private executable authority, present only on Agent
        /// creation. Must match `child_agent_id`; no configuration or secrets
        /// are serializable through this public Event Journal fact.
        admitted_authority: Option<AgentId>,
        /// Absolute lifetime fixed by native acceptance and all enclosing deadlines.
        expires_at: DateTime<Utc>,
        /// The allocated subagent identity.
        subagent_id: SubagentId,
        /// The child agent identity (the provenance of the child's later
        /// model-visible answer).
        child_agent_id: AgentId,
        /// The child's own durable conversation identity.
        child_conversation_id: ConversationId,
        /// The durable Agent's task name under its parent. Present on every
        /// normal activation and identical for the Agent's lifetime; absent
        /// for a finite Workflow child.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_name: Option<crate::runtime::subagent::AgentTaskName>,
        /// The model-issued tool call that delegated the work.
        origin: crate::runtime::subagent::AgentActivationOrigin,
        /// The canonical named-agent identity frozen at start (Issue #144).
        agent: String,
        /// The deterministic definition digest frozen at start (Issue
        /// #144).
        ///
        /// Name alone is not identity: a later configuration publication may redefine
        /// the same agent name, and this durable digest is what keeps an
        /// already-committed child bound to the definition it actually
        /// started with.
        definition_digest: String,
        /// The deterministic **effective execution profile** digest frozen at
        /// start (Issue #258).
        ///
        /// The definition digest alone is not the child's identity either: a
        /// named role is the child's *default* profile, and an authorized
        /// invocation override may replace its tools, Skills, or extensions
        /// for exactly this child. Two children of one role with materially
        /// different effective profiles share a `definition_digest` and differ
        /// here.
        ///
        /// It is committed with ownership, so it is a durable execution fact:
        /// recovery restores exactly this value and never recomputes it from
        /// the current role definition or the current resource generation,
        /// both of which may have changed since the child started.
        ///
        /// Correlation only. No admission, resolution, or execution decision
        /// reads it, and the effective Tool/Skill/extension bodies it
        /// summarizes are deliberately not persisted alongside it.
        profile_digest: String,
        /// The terminal domain that owns this child. This is frozen at
        /// admission so restart recovery can preserve the native terminal
        /// boundary without consulting current configuration.
        ownership: SubagentOwnershipKind,
        /// The invoking Session's execution workspace binding, frozen before
        /// this ownership fact committed. A durable Agent keeps it across
        /// every later activation; it is never re-resolved or replaced.
        workspace: std::path::PathBuf,
    },
    /// One exact inactive-Agent resume reservation and its physical rollback.
    /// This execution fact carries no task content or admitted authority.
    AgentActivationAdmission {
        agent_id: AgentId,
        activation_id: SubagentId,
        origin: crate::runtime::subagent::AgentActivationOrigin,
        phase: AgentActivationAdmissionPhase,
    },
    /// A subagent child's terminal publication was durably accepted. The
    /// event is committed in the same transaction as the Pending Inbound
    /// row and references that row by `MessageId`; it never embeds the
    /// publication body. A successful terminal references the
    /// `UserSource::Agent(child)` result message; every other terminal
    /// references the `UserSource::Runtime` notice.
    SubagentTerminalPublished {
        /// The subagent identity.
        subagent_id: SubagentId,
        /// The child agent identity, restated for a self-describing event.
        /// Durable validation compares it with the exact
        /// `SubagentOwnershipCommitted` fact for `subagent_id`; this repeated
        /// field is not authority by itself.
        child_agent_id: AgentId,
        /// The pending/canonical `MessageId` of the terminal publication.
        message_id: MessageId,
        /// Exact child source and any parent-owned full report, keyed by this activation.
        report: Option<crate::runtime::subagent::ChildReport>,
        /// The terminal state represented by the publication.
        state: SubagentTerminalState,
        /// Direct child and nested ownership physically settled before publication.
        /// Crash reconciliation cannot invent this proof from a logical terminal.
        physical_settlement_proven: bool,
    },

    /// Recovery proved an old activation's physical incarnation quiescent.
    /// This closes its resource obligation without changing its logical outcome
    /// or publishing another terminal message.
    SubagentPhysicalSettlementProven {
        subagent_id: SubagentId,
        child_agent_id: AgentId,
    },

    /// A Workflow-owned subagent reached native terminal settlement without
    /// creating a parent inbound notification. This closes the durable
    /// subagent ownership lifecycle while preserving the invariant that a
    /// Workflow child has no `settled -> delivered` authority phase.
    SubagentTerminalSettled {
        /// The subagent identity.
        subagent_id: SubagentId,
        /// The child identity committed by the ownership fact.
        child_agent_id: AgentId,
        /// The terminal state reached by the native child.
        state: SubagentTerminalState,
        /// Independent physical proof from the exact finite process owner.
        /// Recovery interruptions remain false until native reconciliation proves it.
        physical_settlement_proven: bool,
    },

    /// A native `WorkflowRun` began executing one immutable `WorkflowProgram`.
    WorkflowStarted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deadline: Option<rustx_transcript::runtime::workflow::WorkflowDeadline>,
        /// Outer model correlation; never internal execution authority.
        tool_call_id: Option<ToolCallId>,
        /// The configured Workflow identity.
        workflow_id: WorkflowId,
        /// The bounded identity of this foreground invocation.
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
    },
    /// A lexical block entered the shared block executor.
    WorkflowBlockStarted {
        instance: rustx_transcript::runtime::workflow::WorkflowBlockInstance,
    },
    /// One iteration consumed its allowance at the cancellation/budget frontier.
    WorkflowLoopIterationAdmitted {
        node: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
        body: rustx_transcript::runtime::workflow::WorkflowBlockInstance,
        iteration: u32,
    },
    /// The fixed body and all its native owners reached terminal settlement.
    WorkflowLoopIterationSettled {
        node: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
        body: rustx_transcript::runtime::workflow::WorkflowBlockInstance,
        iteration: u32,
        outcome: rustx_transcript::runtime::workflow::WorkflowExecutionOutcome,
    },
    /// A validated structural Loop result committed. This is not business success.
    WorkflowLoopExited {
        node: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
        iterations: u32,
        status: rustx_transcript::runtime::workflow::WorkflowLoopExit,
    },
    /// Private locals retired after all accepted native children settled.
    WorkflowBlockSettled {
        instance: rustx_transcript::runtime::workflow::WorkflowBlockInstance,
        outcome: rustx_transcript::runtime::workflow::WorkflowExecutionOutcome,
    },
    /// A node crossed the cancellation/count admission frontier.
    WorkflowNodeStarted {
        instance: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
    },
    /// Original input scope of one admitted node. Large bodies are explicitly omitted.
    WorkflowNodeInputRecorded {
        instance: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
        kind: rustx_transcript::runtime::workflow::read_model::WorkflowNodeKind,
        value: Option<String>,
    },
    /// The actual node completion, never a reconstruction from the program.
    WorkflowNodeOutputRecorded {
        instance: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
        value: Option<String>,
    },
    /// A node entered a native wait; this audit fact releases its read-model cut.
    /// A reserved Auxiliary identity does not claim provider dispatch or settlement.
    WorkflowNodeWaiting {
        instance: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
        reason: rustx_transcript::runtime::workflow::read_model::WorkflowWait,
        auxiliary_call_id: Option<AuxiliaryCallId>,
    },
    /// A sealed manifest committed independently by one direct Workflow present invocation.
    WorkflowDeliveryCommitted {
        invocation: rustx_transcript::tools::types::ToolInvocationId,
        after_nodes: usize,
        files: Vec<rustx_transcript::tools::session_files::SessionFileReference>,
    },
    /// A node completed, failed or drained cancellation exactly once.
    WorkflowNodeSettled {
        instance: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
        outcome: rustx_transcript::runtime::workflow::WorkflowExecutionOutcome,
    },
    /// One named Subagent child was admitted to a Workflow Agent node.
    WorkflowAgentAdmitted {
        /// The configured Workflow identity.
        workflow_id: WorkflowId,
        /// The bounded identity of this foreground invocation.
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
        /// The stable Workflow node identity.
        node_id: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
        /// The native child identity.
        subagent_id: SubagentId,
        /// The frozen named profile selected by the program.
        profile: SubagentName,
    },
    /// A Workflow Agent child committed its frozen `workflow_output` value.
    WorkflowAgentOutputCommitted {
        /// The configured Workflow identity.
        workflow_id: WorkflowId,
        /// The bounded identity of this foreground invocation.
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
        /// The stable Workflow node identity.
        node_id: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
        /// The native child identity.
        subagent_id: SubagentId,
        /// The validated structured value committed by the child terminal
        /// protocol. It is durable execution evidence, not canonical parent
        /// conversation content and not a resume instruction.
        output: serde_json::Value,
    },
    /// A Branch consumed its committed boolean and selected one successor.
    WorkflowBranchSelected {
        /// The configured Workflow identity.
        workflow_id: WorkflowId,
        /// The bounded identity of this foreground invocation.
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
        /// The stable Branch node identity.
        node_id: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
        /// The deterministic selected port.
        port: WorkflowPort,
        /// The selected successor node identity.
        successor: String,
    },
    /// A `WorkflowRun` committed its one successful result.
    WorkflowCompleted {
        /// The configured Workflow identity.
        workflow_id: WorkflowId,
        /// The bounded identity of this foreground invocation.
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
    },
    /// A `WorkflowRun` failed without producing a result.
    WorkflowFailed {
        /// The configured Workflow identity.
        workflow_id: WorkflowId,
        /// The bounded identity of this foreground invocation.
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
        /// A bounded runtime diagnostic; it never contains child transcript.
        diagnostic: String,
        /// Native execution certainty, independent of business findings.
        status: rustx_transcript::tools::types::ToolExecutionStatus,
    },
    /// A `WorkflowRun` was cancelled after its owned children drained.
    WorkflowCancelled {
        /// The configured Workflow identity.
        workflow_id: WorkflowId,
        /// The bounded identity of this foreground invocation.
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
        /// The native cancellation cause.
        reason: CancellationReason,
    },

    /// One human interaction was requested (Issue #109).
    ///
    /// This is the **requested** half of the durable interaction audit. It
    /// commits strictly before rustX releases the prompt to a user-facing
    /// client, so no user can be shown a Questionnaire or Approval without durable
    /// evidence that the interaction existed, which attempt/turn owned it, and
    /// exactly what was asked.
    ///
    /// The fact opens the `interaction:{interaction_id}` durable lifecycle;
    /// [`RuntimeEvent::InteractionSettled`] closes it exactly once. An
    /// interaction that stays open across a process death is durable evidence
    /// of an unanswered prompt — never an instruction to recreate the waiter.
    InteractionRequested {
        /// The runtime-owned, non-reused interaction identity.
        interaction_id: InteractionId,
        /// The bounded by-value audit subject.
        subject: InteractionSubject,
    },
    /// One human interaction reached its single terminal settlement
    /// (Issue #109).
    ///
    /// For Approval this commits strictly before execution authority
    /// proceeds, so the durable order is always
    ///
    /// ```text
    /// InteractionSettled(Approved) -> ToolExecutionStarted -> external side effect
    /// ```
    ///
    /// The settled fact is audit evidence and nothing more. A historical
    /// `Approved` never grants execution authority to a later process: after a
    /// restart the current runtime must reach a new live approval under
    /// current semantics.
    InteractionSettled {
        /// The interaction whose one terminal transition this fact records.
        interaction_id: InteractionId,
        /// The bounded terminal settlement.
        settlement: InteractionSettlement,
    },
    /// The Session's configuration changed: native committed a prepared
    /// candidate at its safe boundary, between Attempts.
    ///
    /// This is a Session-level fact, owned by no Attempt and never canonical
    /// conversation content. It records the actual commit, not preparation or
    /// a source notification, and only when future work observes a change.
    /// Which request first used the committed generation is that request's
    /// own snapshot evidence, never inferred from this fact.
    ConfigurationApplied {
        /// The bounded semantic summary of what changed.
        change: rustx_transcript::runtime::configuration_commit::ConfigurationChange,
    },
}

/// A replay of the same visit and retry must address the same manifest even if
/// the observed node frontier or the file contents have since changed.
#[must_use]
pub fn workflow_delivery_event_id(
    invocation: &rustx_transcript::tools::types::ToolInvocationId,
) -> EventId {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(serde_json::to_vec(invocation).expect("serializable invocation"));
    EventId::new(format!("workflow-delivery:{digest:x}"))
}

impl RuntimeEvent {
    /// Returns the authoritative owner repeated by a model-request fact.
    #[must_use]
    pub fn model_request_owner(&self) -> Option<&ModelRequestOwner> {
        match self {
            Self::ModelRequestStarted { owner, .. }
            | Self::ModelRequestCompleted { owner, .. }
            | Self::ModelRequestFailed { owner, .. } => Some(owner),
            _ => None,
        }
    }

    /// Returns the explicit auxiliary Call named by a Call or request fact.
    #[must_use]
    pub fn auxiliary_call_id(&self) -> Option<&AuxiliaryCallId> {
        match self {
            Self::AuxiliaryCallStarted { call_id, .. }
            | Self::AuxiliaryCallSettled { call_id, .. }
            | Self::AuxiliaryRetryScheduled { call_id, .. } => Some(call_id),
            Self::ModelRequestStarted { owner, .. }
            | Self::ModelRequestCompleted { owner, .. }
            | Self::ModelRequestFailed { owner, .. } => match owner {
                ModelRequestOwner::Auxiliary { call_id, .. } => Some(call_id),
                ModelRequestOwner::Agent { .. } => None,
            },
            _ => None,
        }
    }

    /// Classifies an explicit auxiliary model-request fact.
    #[must_use]
    pub fn is_auxiliary_model_request(&self) -> bool {
        matches!(
            self.model_request_owner(),
            Some(ModelRequestOwner::Auxiliary { .. })
        )
    }

    /// Returns this fact with request-owned generation timing evidence
    /// removed.
    ///
    /// Generation evidence is a *measurement*: the millisecond offsets one
    /// physical generation actually produced. Two runs of the same scripted
    /// scenario record the same semantics and different measurements, so
    /// comparing facts for semantic equality — which recorded traces do —
    /// must compare them without it. The evidence's own correctness is
    /// asserted by the regressions that are about timing.
    #[must_use]
    pub fn without_generation_evidence(&self) -> Self {
        let mut fact = self.clone();
        match &mut fact {
            Self::ModelRequestCompleted { generation, .. }
            | Self::ModelRequestFailed { generation, .. } => *generation = None,
            _ => {}
        }
        fact
    }
}

/// Derives the deterministic Event Journal identity of one Agent Status
/// emission settled by a request start.
#[must_use]
pub fn contribution_emission_event_id(
    request_id: &RequestId,
    producer: &rustx_identity::ContextContributorIdentity,
    emission: &ContributionEmission,
) -> EventId {
    let owner = producer.durable_key();
    EventId::new(format!(
        "context-contribution-emitted:{}:{request_id}:{}:{owner}:{}:{}",
        request_id.as_str().len(),
        owner.len(),
        emission.key.len(),
        emission.key
    ))
}

/// Durable precommit physical-staging boundary for one Agent activation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentActivationAdmissionPhase {
    Reserved,
    RolledBack { physical_settlement_proven: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubagentTerminalState {
    /// The child completed and its bounded answer was durably accepted by
    /// the parent conversation with `UserSource::Agent(child)` provenance.
    Succeeded,
    /// The child produced a known semantic failure or the process/control
    /// settlement failed to prove required physical authority.
    Failed,
    /// The child attempt exhausted its time budget.
    TimedOut,
    /// The child attempt exhausted its execution limit.
    LimitExceeded,
    /// Cancellation intent won settlement (explicit cancel or runtime
    /// drain).
    Cancelled,
    /// The child process/IPC plane disappeared without a valid semantic
    /// terminal, whether observed live or during restart recovery. Its
    /// actual outcome is **unknown**. This is never provider retry, never an
    /// automatic relaunch, and never converted into a known model failure.
    Interrupted,
}

/// The durable terminal outcome of a detached background execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundTerminalState {
    /// The executor completed successfully.
    Succeeded,
    /// The executor failed.
    Failed,
    /// Invocation was denied by policy or approval authority.
    Denied,
    /// Cancellation intent won settlement.
    Cancelled,
    /// The execution's deadline expired and the executor proved the
    /// terminal settlement, exactly as
    /// [`ToolExecutionStatus::TimedOut`](rustx_transcript::tools::types::ToolExecutionStatus::TimedOut)
    /// requires.
    TimedOut,
    /// The execution's actual external outcome is **unknown**: either the
    /// executor returned without proving it (for example an unconfirmed
    /// remote termination), or the owning process restarted while the
    /// execution was non-terminal and the detached task/process did not
    /// survive the restart (Issue #12, M9a). Nothing is relaunched.
    ///
    /// This is deliberately distinct from [`BackgroundTerminalState::Failed`],
    /// exactly as [`ToolExecutionStatus::OutcomeUnknown`] is distinct from
    /// `Failed`: recovery never converts an unknown outcome into a known
    /// failure, and it never re-launches the execution.
    ///
    /// [`ToolExecutionStatus::OutcomeUnknown`]: rustx_transcript::tools::types::ToolExecutionStatus::OutcomeUnknown
    OutcomeUnknown,
}

/// The normalized failure of an attempt.
///
/// An attempt that fails because a model request exhausted its retry policy
/// preserves the normalized [`ModelError`]; other failures are runtime
/// failures. This keeps provider failure information intact without creating
/// a runtime-to-model dependency: the model layer remains below this event
/// layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttemptFailure {
    /// A model request exhausted its retry policy.
    Model {
        /// The normalized model error, preserved for diagnostics and
        /// retry/termination reasoning.
        error: ModelError,
    },
    /// A runtime failure.
    Runtime {
        /// The runtime error.
        error: RuntimeError,
    },
}

/// The platform-level outcome of an attempt.
///
/// Provider finish reasons, runtime cancellation, timeout, limit exhaustion,
/// and runtime failure are distinct and are never collapsed into one string.
/// When a terminal runtime event is durably committed, it maps one-to-one to
/// an [`AttemptOutcome`] variant via
/// [`AttemptOutcome::from_terminal_event`], and no non-terminal event maps to
/// an outcome. The Agent Loop (M3) also reports an execution settlement
/// candidate separately when the required terminal append fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttemptOutcome {
    /// The attempt completed; the provider finish reason explains the stop.
    Completed {
        /// The normalized provider finish reason.
        finish_reason: ModelFinishReason,
    },
    /// The attempt was cancelled.
    Cancelled {
        /// Why the attempt was cancelled.
        reason: CancellationReason,
    },
    /// The attempt exceeded its runtime time budget.
    TimedOut,
    /// The attempt exceeded one of its execution limits.
    LimitExceeded {
        /// Which limit was exceeded.
        limit: AttemptLimit,
    },
    /// The attempt failed.
    Failed {
        /// The normalized failure.
        error: AttemptFailure,
    },
}

impl AttemptOutcome {
    /// Maps a terminal attempt event to its one-to-one platform outcome.
    ///
    /// The mapping is total on the five terminal events and returns `None`
    /// for every non-terminal event, freezing the invariant that exactly one
    /// terminal event settles an attempt with exactly one outcome.
    #[must_use]
    pub fn from_terminal_event(event: &RuntimeEvent) -> Option<AttemptOutcome> {
        match event {
            RuntimeEvent::AttemptCompleted { finish_reason, .. } => {
                Some(AttemptOutcome::Completed {
                    finish_reason: finish_reason.clone(),
                })
            }
            RuntimeEvent::AttemptCancelled { reason, .. } => {
                Some(AttemptOutcome::Cancelled { reason: *reason })
            }
            RuntimeEvent::AttemptTimedOut { .. } => Some(AttemptOutcome::TimedOut),
            RuntimeEvent::AttemptLimitExceeded { limit, .. } => {
                Some(AttemptOutcome::LimitExceeded { limit: *limit })
            }
            RuntimeEvent::AttemptFailed { error, .. } => Some(AttemptOutcome::Failed {
                error: error.clone(),
            }),
            _ => None,
        }
    }
}

/// Which attempt execution limit was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum AttemptLimit {
    /// The maximum turn count was exceeded.
    MaxTurns,
    /// The maximum tool-call count was exceeded.
    MaxToolCalls,
    /// The maximum runtime duration was exceeded.
    MaxRuntimeSeconds,
}

#[cfg(test)]
mod tests {
    use super::{
        AttemptFailure, AttemptLimit, AttemptOutcome, EphemeralObservation, RuntimeEvent,
        RuntimeEventEnvelope,
    };
    use chrono::{DateTime, TimeZone, Utc};
    use rustx_identity::{AttemptId, ConversationId, EventId, ToolCallId, ToolId};
    use rustx_model::error::{ModelError, ModelErrorKind};
    use rustx_transcript::model::finish::ModelFinishReason;
    use rustx_transcript::runtime::types::{
        CancellationReason, TokenMeasurement, TokenMeasurementSource,
    };
    use rustx_transcript::tools::types::{ToolExecutionResult, ToolExecutionStatus};

    fn example_envelope() -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new("evt-1"),
            sequence: 1,
            conversation_id: ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
            attempt_id: Some(AttemptId::new("attempt-1")),
            turn_id: None,
            timestamp: Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0).unwrap(),
            event: RuntimeEvent::AttemptStarted {
                attempt_id: AttemptId::new("attempt-1"),
            },
        }
    }

    #[test]
    fn request_started_round_trips_explicit_tagged_owners() {
        use rustx_identity::{AuxiliaryCallId, RequestId, TurnId};
        use rustx_model::snapshot::{ModelRequestOwner, RequestIdentity};

        let identity = RequestIdentity {
            attempt_id: AttemptId::new("attempt-1"),
            turn: TurnId::new("2"),
            retry_number: 1,
        };
        let owners = [
            (
                ModelRequestOwner::Agent {
                    identity: identity.clone(),
                },
                serde_json::json!({"type": "agent", "identity": {
                    "attempt_id": "attempt-1", "turn": "2", "retry_number": 1
                }}),
            ),
            (
                ModelRequestOwner::Auxiliary {
                    call_id: AuxiliaryCallId::new("aux_36524fd8-f674-7fc2-8125-06d01fee0e18"),
                    ordinal: 2,
                },
                serde_json::json!({"type": "auxiliary", "call_id": "aux_36524fd8-f674-7fc2-8125-06d01fee0e18", "ordinal": 2}),
            ),
        ];
        for (owner, expected) in owners {
            let event = RuntimeEvent::ModelRequestStarted {
                request_id: RequestId::new("physical-request"),
                owner,
                model: "model".into(),
            };
            let value = serde_json::to_value(&event).unwrap();
            assert_eq!(value["owner"], expected);
            assert_eq!(
                serde_json::from_value::<RuntimeEvent>(value).unwrap(),
                event
            );
        }
    }

    #[test]
    fn request_started_rejects_missing_or_invalid_owner() {
        let base = serde_json::json!({
            "type": "model_request_started", "request_id": "request", "model": "model"
        });
        assert!(serde_json::from_value::<RuntimeEvent>(base.clone()).is_err());
        for owner in [
            serde_json::json!({"type": "unknown"}),
            serde_json::json!({"identity": {"attempt_id": "attempt", "turn": "1", "retry_number": 0}}),
            serde_json::json!({"type": "agent"}),
            serde_json::json!({"type": "agent", "identity": {"attempt_id": "attempt", "turn": "1", "retry_number": 0, "extra": true}}),
            serde_json::json!({"type": "agent", "identity": {"attempt_id": "attempt", "turn": "1", "retry_number": 0}, "extra": true}),
            serde_json::json!({"type": "auxiliary", "call_id": "aux_36524fd8-f674-7fc2-8125-06d01fee0e18"}),
            serde_json::json!({"type": "auxiliary", "call_id": "aux_36524fd8-f674-7fc2-8125-06d01fee0e18", "ordinal": 0, "extra": true}),
        ] {
            let mut value = base.clone();
            value["owner"] = owner;
            assert!(serde_json::from_value::<RuntimeEvent>(value).is_err());
        }
    }

    #[test]
    fn request_terminal_owner_is_explicit_and_classifies_auxiliary_facts() {
        use rustx_identity::{AuxiliaryCallId, RequestId, TurnId};
        use rustx_model::auxiliary::AuxiliaryFingerprint;
        use rustx_model::snapshot::{ModelRequestOwner, RequestIdentity};

        let call_id = AuxiliaryCallId::new("aux_36524fd8-f674-7fc2-8125-06d01fee0e18");
        let owner = ModelRequestOwner::Auxiliary {
            call_id: call_id.clone(),
            ordinal: 1,
        };
        let completed = RuntimeEvent::ModelRequestCompleted {
            owner: owner.clone(),
            request_id: RequestId::new("request"),
            finish_reason: rustx_transcript::model::finish::ModelFinishReason::Stop,
            usage: None,
            generation: None,
        };
        assert_eq!(completed.model_request_owner(), Some(&owner));
        assert_eq!(completed.auxiliary_call_id(), Some(&call_id));
        assert!(completed.is_auxiliary_model_request());
        let value = serde_json::to_value(&completed).unwrap();
        assert_eq!(value["owner"]["type"], "auxiliary");
        assert_eq!(value["owner"]["call_id"], call_id.as_str());
        assert_eq!(
            serde_json::from_value::<RuntimeEvent>(value).unwrap(),
            completed
        );

        let agent = RuntimeEvent::ModelRequestFailed {
            owner: ModelRequestOwner::Agent {
                identity: RequestIdentity {
                    attempt_id: AttemptId::new("attempt"),
                    turn: TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("agent-request"),
            error: rustx_model::error::ModelError::timeout(
                rustx_model::deadline::ModelTimeoutPhase::ResponseStart,
            ),
            usage: None,
            generation: None,
        };
        assert!(!agent.is_auxiliary_model_request());
        assert_eq!(agent.auxiliary_call_id(), None);

        let fingerprint = AuxiliaryFingerprint::new("a".repeat(64)).unwrap();
        let call_started = RuntimeEvent::AuxiliaryCallStarted {
            call_id: call_id.clone(),
            purpose: rustx_model::auxiliary::AuxiliaryAttribution::new("summary").unwrap(),
            trigger: rustx_model::auxiliary::AuxiliaryAttribution::new("automatic").unwrap(),
            business_source: rustx_model::auxiliary::AuxiliaryBusinessSource::Independent,
            input: rustx_model::auxiliary::AuxiliaryInputEvidence::Temporary,
            semantic_input_fingerprint: fingerprint.clone(),
            invocation_fingerprint: fingerprint,
            selected_message_ids: Vec::new(),
        };
        assert_eq!(call_started.auxiliary_call_id(), Some(&call_id));
        assert_eq!(call_started.model_request_owner(), None);
        assert!(!call_started.is_auxiliary_model_request());
        assert_eq!(
            serde_json::from_value::<RuntimeEvent>(serde_json::to_value(&call_started).unwrap())
                .unwrap(),
            call_started
        );
    }

    #[test]
    fn envelope_round_trip() {
        let envelope = example_envelope();
        let first = serde_json::to_string(&envelope).expect("serialize envelope");
        let second = serde_json::to_string(&envelope).expect("serialize envelope again");
        assert_eq!(first, second, "serialization must be deterministic");
        let decoded: RuntimeEventEnvelope =
            serde_json::from_str(&first).expect("deserialize envelope");
        assert_eq!(decoded, envelope);
    }

    #[test]
    fn envelope_carries_sequence_and_event() {
        let value = serde_json::to_value(example_envelope()).expect("serialize envelope");
        assert_eq!(value["sequence"], 1);
        assert_eq!(value["event"]["type"], "attempt_started");
    }

    #[test]
    fn envelope_timestamp_is_utc_rfc3339() {
        let envelope = example_envelope();
        let value = serde_json::to_value(&envelope).expect("serialize envelope");
        let text = value["timestamp"].as_str().expect("timestamp string");
        assert_eq!(text, "2026-08-07T12:00:00Z");
        let parsed: DateTime<Utc> =
            serde_json::from_value(value["timestamp"].clone()).expect("parse timestamp");
        assert_eq!(parsed, envelope.timestamp);
    }

    #[test]
    fn attempt_outcome_round_trip() {
        let outcomes = [
            AttemptOutcome::Completed {
                finish_reason: ModelFinishReason::Stop,
            },
            AttemptOutcome::Cancelled {
                reason: CancellationReason::UserRequested,
            },
            AttemptOutcome::TimedOut,
            AttemptOutcome::LimitExceeded {
                limit: AttemptLimit::MaxTurns,
            },
            AttemptOutcome::Failed {
                error: AttemptFailure::Model {
                    error: ModelError {
                        kind: ModelErrorKind::RateLimit,
                        message: "retries exhausted".to_owned(),
                        retry_disposition: rustx_model::error::ModelRetryDisposition::Transient,
                        retry_after_ms: None,
                        provider_code: None,
                        context_overflow: None,
                        malformed_tool_proposal: None,
                        timeout_phase: None,
                        generation: None,
                    },
                },
            },
        ];
        for outcome in outcomes {
            let json = serde_json::to_string(&outcome).expect("serialize outcome");
            let decoded: AttemptOutcome = serde_json::from_str(&json).expect("deserialize outcome");
            assert_eq!(decoded, outcome);
        }
    }

    #[test]
    fn event_discriminators_are_stable() {
        let event = RuntimeEvent::ToolExecutionCompleted {
            tool_call_id: ToolCallId::new("call_01"),
            tool_id: ToolId::new("tool-list"),
            result: ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: Vec::new(),
                duration_ms: 5,
                exit_code: Some(0),
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        };
        let value = serde_json::to_value(event).expect("serialize event");
        assert_eq!(value["type"], "tool_execution_completed");
    }

    #[test]
    fn terminal_events_map_one_to_one_to_outcomes() {
        let attempt_id = AttemptId::new("attempt-1");
        let pairs = [
            (
                RuntimeEvent::AttemptCompleted {
                    attempt_id: attempt_id.clone(),
                    finish_reason: ModelFinishReason::Stop,
                },
                AttemptOutcome::Completed {
                    finish_reason: ModelFinishReason::Stop,
                },
            ),
            (
                RuntimeEvent::AttemptCancelled {
                    attempt_id: attempt_id.clone(),
                    reason: CancellationReason::UserRequested,
                },
                AttemptOutcome::Cancelled {
                    reason: CancellationReason::UserRequested,
                },
            ),
            (
                RuntimeEvent::AttemptTimedOut {
                    attempt_id: attempt_id.clone(),
                },
                AttemptOutcome::TimedOut,
            ),
            (
                RuntimeEvent::AttemptLimitExceeded {
                    attempt_id: attempt_id.clone(),
                    limit: AttemptLimit::MaxToolCalls,
                },
                AttemptOutcome::LimitExceeded {
                    limit: AttemptLimit::MaxToolCalls,
                },
            ),
            (
                RuntimeEvent::AttemptFailed {
                    attempt_id: attempt_id.clone(),
                    error: AttemptFailure::Runtime {
                        error: rustx_transcript::runtime::types::RuntimeError::Internal {
                            message: "boom".to_owned(),
                        },
                    },
                },
                AttemptOutcome::Failed {
                    error: AttemptFailure::Runtime {
                        error: rustx_transcript::runtime::types::RuntimeError::Internal {
                            message: "boom".to_owned(),
                        },
                    },
                },
            ),
        ];
        for (event, expected) in pairs {
            assert_eq!(
                AttemptOutcome::from_terminal_event(&event),
                Some(expected),
                "terminal event must map to its outcome"
            );
        }
    }

    #[test]
    fn non_terminal_events_map_to_no_outcome() {
        let non_terminal = [
            RuntimeEvent::AttemptStarted {
                attempt_id: AttemptId::new("attempt-1"),
            },
            RuntimeEvent::TurnStarted,
            RuntimeEvent::AssistantMessageCommitted {
                aborted: false,
                message_id: rustx_identity::MessageId::new("msg-1"),
            },
            RuntimeEvent::CompactionCompleted {
                operation_id: rustx_identity::CompactionOperationId::new("fixture-compaction"),
                generation: 1,
                checkpoint_id: rustx_identity::CheckpointId::new(
                    "conv_bf9336db-1fdc-769c-91d4-5e2675927a3c",
                ),
                activation_id: rustx_model::context::checkpoint::ProjectionActivationId(4),
                tokens_before: TokenMeasurement {
                    input_tokens: 100,
                    source: TokenMeasurementSource::Estimated,
                },
                estimated_tokens_after: 50,
                occupancy: None,
            },
        ];
        for event in non_terminal {
            assert_eq!(
                AttemptOutcome::from_terminal_event(&event),
                None,
                "non-terminal event must not map to an outcome"
            );
        }
    }

    #[test]
    fn contradictory_terminal_encodings_are_impossible() {
        let event = RuntimeEvent::AttemptCompleted {
            attempt_id: AttemptId::new("attempt-1"),
            finish_reason: ModelFinishReason::Stop,
        };
        let value = serde_json::to_value(&event).expect("serialize event");
        assert_eq!(value["type"], "attempt_completed");
        assert_eq!(value["finish_reason"], serde_json::json!({"type": "stop"}));
        assert!(
            value.get("outcome").is_none(),
            "AttemptCompleted must not carry an outcome payload"
        );

        let contradictory = r#"{
            "type": "attempt_completed",
            "attempt_id": "attempt-1",
            "outcome": {"type": "failed", "error": {"type": "internal", "message": "boom"}}
        }"#;
        assert!(
            serde_json::from_str::<RuntimeEvent>(contradictory).is_err(),
            "outcome-bearing completion must be rejected"
        );
    }

    #[test]
    fn attempt_failure_preserves_model_error() {
        let error = ModelError {
            kind: ModelErrorKind::RateLimit,
            message: "retries exhausted".to_owned(),
            retry_disposition: rustx_model::error::ModelRetryDisposition::Transient,
            retry_after_ms: Some(5_000),
            provider_code: Some("rate_limit_exceeded".to_owned()),
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        };
        let event = RuntimeEvent::AttemptFailed {
            attempt_id: AttemptId::new("attempt-1"),
            error: AttemptFailure::Model {
                error: error.clone(),
            },
        };
        let json = serde_json::to_string(&event).expect("serialize event");
        let decoded: RuntimeEvent = serde_json::from_str(&json).expect("deserialize event");
        assert_eq!(decoded, event);
        assert!(matches!(
            AttemptOutcome::from_terminal_event(&decoded),
            Some(AttemptOutcome::Failed {
                error: AttemptFailure::Model { error: ref model_error }
            }) if model_error == &error
        ));
    }

    #[test]
    fn parallel_tool_completions_remain_attributable() {
        let call_a = ToolCallId::new("call_a");
        let call_b = ToolCallId::new("call_b");
        let tool_a = ToolId::new("tool-alpha");
        let tool_b = ToolId::new("tool-beta");

        let events = [
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call_a.clone(),
                tool_id: tool_a.clone(),
            },
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: call_b.clone(),
                tool_id: tool_b.clone(),
            },
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: call_b.clone(),
                tool_id: tool_b.clone(),
                result: ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Success,
                    content: Vec::new(),
                    duration_ms: 20,
                    exit_code: Some(0),
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
                .into(),
            },
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id: call_a.clone(),
                tool_id: tool_a.clone(),
                result: ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Success,
                    content: Vec::new(),
                    duration_ms: 40,
                    exit_code: Some(0),
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
                .into(),
            },
        ];
        let mut completed: Vec<(ToolCallId, u64)> = Vec::new();
        for event in &events {
            if let RuntimeEvent::ToolExecutionCompleted {
                tool_call_id,
                tool_id,
                result,
            } = event
            {
                let expected_tool = if tool_call_id == &call_a {
                    &tool_a
                } else {
                    &tool_b
                };
                assert_eq!(tool_id, expected_tool, "tool identity must match the call");
                completed.push((tool_call_id.clone(), result.duration_ms));
            }
        }
        assert_eq!(
            completed,
            vec![(call_b, 20), (call_a, 40)],
            "completions remain attributable despite reversed order"
        );
    }

    #[test]
    fn ephemeral_observation_make_mut_updates_shared_receipts_copy_on_write() {
        #[derive(Clone, Debug, PartialEq)]
        struct Receipt {
            pending: u64,
        }

        let mut observation =
            EphemeralObservation::new(std::sync::Arc::new(Receipt { pending: 1 }));
        let shared = observation.clone();
        observation
            .make_mut::<Receipt>()
            .expect("the packed receipt is present")
            .pending = 2;
        assert_eq!(observation.get::<Receipt>().map(|r| r.pending), Some(2));
        assert_eq!(
            shared.get::<Receipt>().map(|r| r.pending),
            Some(1),
            "other holders keep observing the pre-update receipt"
        );
    }
}

//! Durable startup recovery (Issue #12, M9a).
//!
//! One process restart reconstructs **one** coherent conversation from rustX's
//! own durable authority, classifies the crash-time non-terminal work
//! deterministically, reconciles only what can be stated honestly, and permits
//! only the continuation that follows from durable evidence.
//!
//! ```text
//! durable facts
//!     -> reconstruct        (read only; no new durable fact, no external call)
//!     -> classify           (pure; same facts -> same classification)
//!     -> reconcile          (bounded atomic durable transitions)
//!     -> recovered runtime state
//!     -> resume only proven-safe work
//! ```
//!
//! The four phases are distinct types and distinct calls, never one opaque
//! `recover()` whose behavior falls out of incidental control flow:
//!
//! ```text
//! RecoveryEvidence::reconstruct(&store)   phase 1
//! RecoveryPlan::classify(&evidence)       phase 2
//! plan.reconcile(&store, clock)           phase 3
//! RecoveryReport::resume                  phase 4 (a permission, consumed by
//!                                                  ConversationRuntime)
//! ```
//!
//! # The governing invariant
//!
//! > Recovery reconstructs what durably happened. It never invents success,
//! > never silently replays an ambiguous external side effect, and never
//! > regenerates historical request/context from current configuration.
//!
//! and therefore, three times over:
//!
//! ```text
//! exact historical reconstruction  !=  safe replay permission
//! external outcome unknown         !=  retry
//! external outcome known           !=  never externally started
//! ```
//!
//! In particular, a structurally settled canonical `ToolResult` does not
//! grant permission to continue the dead attempt. The earlier durable
//! `ToolExecutionStarted` fact remains evidence of an irreversible external
//! side effect, so recovery intentionally blocks that attempt rather than
//! replaying its next model step. Any `PostToolBatch` eligibility that lived
//! in the dead process is attempt-local and is never reconstructed.
//!
//! The evidence model keeps the **external execution lifecycle** and the
//! **canonical structure lifecycle** on separate axes. A committed canonical
//! `ToolResult` means the Surface no longer needs that repair; it never
//! means the historical `ToolExecutionStarted` is forgotten. A durably
//! known provider outcome means the request definitely executed; it never
//! means "nothing started". Only an attempt with **zero** durable
//! external-start evidence — no `ModelRequestStarted`, no
//! `ToolExecutionStarted`, ever — may be classified as the safe Class-B
//! continuation case.
//!
//! # The recovery-prefix invariant
//!
//! > Every successfully committed prefix of recovery reconciliation is
//! > itself a valid, truth-preserving input to a subsequent recovery.
//!
//! Reconciliation commits repair, attempt terminal, and background
//! publication as **separate** atomic transitions on purpose. A crash
//! between any two of them must leave a durable state that the next startup
//! classifies exactly as truthfully as the first did — in particular a
//! `ToolMessageCommitted` committed by a repair must not erase the
//! external-start evidence of the still-non-terminal owning attempt.
//!
//! # Ownership
//!
//! Recovery **policy** belongs to the `ConversationRuntime` and consumes
//! [`ConversationStore`] evidence. The store exposes semantic durable facts
//! and semantic transactions; it never decides whether an ambiguous request is
//! safe to replay. Nothing here reads a Runtime Client snapshot, a TUI cache,
//! an attachment state, current Skill discovery, current `rustx.toml`, or a
//! regenerated dynamic context: current configuration configures **future**
//! work and may never fill a hole in **historical** work. The evidence fold
//! itself never reads the current filesystem, and settling an orphaned child
//! never inspects or disposes the shared Session workspace.
//!

//!
//! # Bounded working set
//!
//! The evidence fold starts at the durable [`RecoveryFrontier`] — the same
//! fold through one Journal sequence, advanced by every Journal append in its
//! own transaction — and pages only the Journal facts after it
//! ([`JournalStore::read_events`](crate::JournalStore::read_events)), retaining only the *unresolved* state.
//! Reads are O(facts after the frontier + unresolved work), normally
//! O(unresolved work); hot memory is O(unresolved work):
//!
//! ```text
//! recovery hot memory =
//!     O(nonterminal attempt summaries)      (<= 1 by the admission invariant)
//!   + O(canonical tool repairs outstanding) (only while a ToolResult is missing)
//!   + O(unpublished background executions)  (bounded by background policy)
//!   + O(unresolved Assistant attribution)   (read from the native index)
//! ```
//!
//! The tool plane is split across two owners on purpose. `AttemptEvidence`
//! owns a **bounded summary** of the attempt's foreground-tool external
//! history (did execution happen; is any outcome unknown) that survives the
//! release of every detailed entry — a fully canonicalized tool call never
//! regresses the attempt to "never externally started". The per-call
//! **repair map** owns the exact `ToolExecutionResult` needed to rebuild a
//! missing canonical `ToolResult`, and only while that repair is outstanding:
//! a committed `ToolMessageCommitted` releases the entry, so a long attempt
//! with 10,000 previously settled tool calls retains zero detailed results.
//! A resolved entry is dropped from the fold the moment its resolving fact is
//! read, so complete history is never materialized as `Vec<RuntimeEvent>` or
//! `Vec<RequestSnapshot>`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};

use crate::{ConversationStore, ConversationStoreError, PendingInboundItem};
use rustx_publication::PublicationStreamRecord;
use rustx_types::events::types::{
    AttemptFailure, RuntimeEvent, RuntimeEventEnvelope, SubagentOwnershipKind,
    SubagentTerminalState,
};
use rustx_types::message::types::{AssistantContentBlock, MessageBlock, ToolMessageBlock};
use rustx_types::runtime::identity::{
    AttemptId, ConversationId, EventId, MessageId, PublicationStreamId, RequestId, SubagentId,
    ToolCallId, ToolExecutionId, ToolId,
};

use rustx_types::runtime::types::{CancellationReason, RuntimeClock, RuntimeError};
use rustx_types::tools::types::{ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus};

#[cfg(any(test, feature = "test-hooks"))]
mod oracle;

pub use crate::recovery_frontier::RecoveryFrontier;
#[cfg(any(test, feature = "test-hooks"))]
pub use oracle::suspend_frontier_oracle;

const RECOVERY_PAGE: usize = 256;

/// A startup recovery failure.
///
/// Every variant leaves the conversation runtime unconstructed: a failed
/// recovery never yields a runtime that could admit work as though recovery
/// had completed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryError {
    /// A durable read or a reconciliation transaction failed.
    Durable(String),
    /// The durable state remains incoherent after reconciliation: recovery
    /// could not honestly repair it, so no runtime is produced.
    Unrecoverable(String),
}

impl core::fmt::Display for RecoveryError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Durable(detail) => write!(f, "durable recovery failed: {detail}"),
            Self::Unrecoverable(detail) => {
                write!(f, "the durable conversation cannot be recovered: {detail}")
            }
        }
    }
}

impl std::error::Error for RecoveryError {}

impl From<ConversationStoreError> for RecoveryError {
    fn from(error: ConversationStoreError) -> Self {
        Self::Durable(error.to_string())
    }
}

use crate::recovery_frontier as frontier;
/// The durable lifecycle of the model request(s) of one attempt.
///
/// The transition is **monotonic**: `NeverStarted` can move to
/// `StartedOutcomeUnknown` and then to `StartedOutcomeKnown`, but a resolved
/// outcome can never move back to `NeverStarted`. A later turn of the same
/// attempt starts its own request by re-entering `StartedOutcomeUnknown`
/// with the new request identity; the earlier request's durable outcome
/// remains in the Event Journal.
pub use crate::recovery_frontier::{
    AttemptEvidence, BackgroundEvidence, ExternalRequestLifecycle, RequestOutcome,
    SubagentEvidence, ToolExternalLifecycle, ToolExternalSummary, ToolRepairEvidence,
};

/// The complete durable evidence of one conversation at process startup.
///
/// Every field comes from the durable authority alone. Nothing is derived from
/// current configuration, current plugin/Skill discovery, a Runtime Client
/// snapshot, or the current filesystem. Physical isolated-workspace facts are
/// collected only later by reconciliation, after this semantic evidence has
/// been classified.
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveryEvidence {
    preparing_request: Option<(AttemptId, u32)>,
    resumable: Option<RecoveredToolBatch>,
    stop_boundary: Option<crate::hooks::StopBoundary>,
    conversation_id: ConversationId,
    active: Vec<MessageBlock>,
    unsettled_canonical_calls:
        std::collections::BTreeSet<rustx_types::message::types::ToolCallOccurrenceRef>,
    pending: Vec<PendingInboundItem>,
    unsettled_attempts: BTreeMap<AttemptId, AttemptEvidence>,
    tool_repairs: BTreeMap<(AttemptId, ToolCallId), ToolRepairEvidence>,
    assistant_attempts: BTreeMap<MessageId, AttemptId>,
    active_ids: std::collections::BTreeSet<MessageId>,
    unsettled_background: Vec<BackgroundEvidence>,
    unsettled_subagents: Vec<SubagentEvidence>,
    highest_attempt_ordinal: Option<u64>,
    highest_subagent_ordinal: u64,
    latest_primary_request: Option<RequestId>,
    continuation_task_message: Option<MessageId>,
    saw_any_attempt: bool,
    unanswered_adopted_turn: Option<(MessageId, Option<rustx_types::goal::GoalRef>)>,
    unadopted_goal_round: Option<(MessageId, rustx_types::goal::GoalRef)>,
    unsettled_publications: Vec<PublicationStreamRecord>,
    #[cfg(any(test, feature = "test-hooks"))]
    test_journal: Vec<RuntimeEventEnvelope>,
}

impl RecoveryEvidence {
    /// **Phase 1.** Reads every durable fact recovery is allowed to consume.
    ///
    /// This phase commits nothing, invokes no provider, starts no tool or
    /// process, fabricates no observation, and executes no context
    /// contributor.
    ///
    /// The Journal fold starts at the durable [`RecoveryFrontier`], which the
    /// Journal append transaction advances atomically with every fact, so
    /// only the facts after it are read (normally none). The frontier is
    /// verified against the Journal rows it names before it is trusted.
    ///
    /// # Errors
    ///
    /// Returns [`RecoveryError::Durable`] when the durable authority cannot be
    /// read coherently, including a frontier that disagrees with the Journal.
    /// Recovery then fails closed.
    pub fn reconstruct(store: &dyn ConversationStore) -> Result<Self, RecoveryError> {
        let conversation_id = store.conversation_id().clone();
        let unsettled = store.unsettled_canonical_tool_calls(None)?;
        let mut active = Vec::new();
        let missing = unsettled
            .iter()
            .map(|(occurrence, _)| occurrence.assistant_message_id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        let ordered = if missing.is_empty() {
            store.validate_head()?;
            Vec::new()
        } else {
            store.recovery_order(missing)?
        };
        for ids in ordered.chunks(64) {
            active.extend(store.load_messages(ids)?);
        }
        let pending = store.load_pending()?;
        let frontier = Self::fold_journal(store, &conversation_id, store.recovery_frontier()?)?;
        #[cfg(any(test, feature = "test-hooks"))]
        let checked = frontier.clone();
        let mut evidence = Self::from_frontier(
            conversation_id.clone(),
            frontier,
            active,
            unsettled.into_iter().map(|(o, _)| o).collect(),
            pending,
            store.load_unsettled_publication_streams()?,
            |sequence| Self::journal_fact(store, sequence),
            |id| store.verified_fleet(id),
            |message_id| {
                store
                    .load_messages(std::slice::from_ref(message_id))?
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        RecoveryError::Durable(format!("adoption task {message_id} is missing"))
                    })
            },
        )?;
        #[cfg(any(test, feature = "test-hooks"))]
        oracle::assert_matches_full_fold(store, &conversation_id, &checked);
        for id in evidence.active_ids.clone() {
            if let Some(attempt) = store.canonical_assistant_owner(&id)? {
                evidence.assistant_attempts.insert(id, attempt);
            }
        }
        Ok(evidence)
    }

    fn handed_over_batch(
        &self,
        store: &dyn ConversationStore,
        principal: &rustx_types::runtime::identity::AgentId,
    ) -> Result<Option<RecoveredToolBatch>, RecoveryError> {
        if self.unsettled_attempts.is_empty()
            || self.stop_boundary.is_some()
            || !self.unsettled_publications.is_empty()
        {
            return Ok(None);
        }
        let Some(receipt) = store.script_handover()? else {
            return Ok(None);
        };
        let Some(open) = self.unsettled_attempts.get(&receipt.attempt) else {
            return Ok(None);
        };
        if &receipt.principal != principal
            || open.last_accepted_assistant.as_ref() != Some(&receipt.assistant)
            || open.tools == ToolExternalSummary::UnknownIrreversible
            || !matches!(
                open.request,
                ExternalRequestLifecycle::StartedOutcomeKnown {
                    request_id: Some(_),
                    outcome: RequestOutcome::Completed
                }
            )
            || !store
                .read_events(Some(receipt.sequence), 1)?
                .events
                .is_empty()
        {
            return Ok(None);
        }
        let key = format!("{}:post", receipt.assistant);
        if store.read_hook_occurrence(&key)?.is_some()
            && store.read_hook_runs(&key)?.iter().any(|run| {
                !matches!(
                    run.state,
                    crate::hooks::HookRunState::Pending | crate::hooks::HookRunState::Settled
                )
            })
        {
            return Ok(None);
        }
        let next = Self::journal_fact(store, receipt.sequence)?;
        if next.attempt_id.as_ref() != Some(&receipt.attempt)
            || !matches!(next.event, RuntimeEvent::TurnStarted)
        {
            return Err(RecoveryError::Durable(
                "invalid script handover receipt".into(),
            ));
        }
        Ok(Some(RecoveredToolBatch {
            attempt_id: receipt.attempt,
            assistant: receipt.assistant,
            turn: receipt.turn,
            phase: RecoveredToolPhase::HandedOver {
                binding: receipt.binding,
            },
        }))
    }

    fn resumable_batch(
        &self,
        store: &dyn ConversationStore,
        principal: &rustx_types::runtime::identity::AgentId,
    ) -> Result<Option<RecoveredToolBatch>, RecoveryError> {
        use rustx_types::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
        if self.active.is_empty() {
            return self.handed_over_batch(store, principal);
        }
        let [MessageBlock::Assistant(assistant)] = self.active.as_slice() else {
            return Ok(None);
        };
        let Some(attempt) = self.assistant_attempts.get(&assistant.id) else {
            return Ok(None);
        };
        let Some(open) = self.unsettled_attempts.get(attempt) else {
            return Ok(None);
        };
        if !matches!(
            open.request,
            ExternalRequestLifecycle::StartedOutcomeKnown {
                request_id: Some(_),
                outcome: RequestOutcome::Completed
            }
        ) || open.last_accepted_assistant.as_ref() != Some(&assistant.id)
            || open.tools == ToolExternalSummary::UnknownIrreversible
            || !self.unsettled_publications.is_empty()
            || self.stop_boundary.is_some()
        {
            return Ok(None);
        }
        let mut completed = BTreeMap::new();
        let mut turn = None;
        let mut post = None;
        for (index, block) in assistant.content.iter().enumerate() {
            let AssistantContentBlock::ToolCall(call) = block else {
                continue;
            };
            let owner = ToolCallOccurrenceRef::new(
                assistant.id.clone(),
                ContentBlockIndex::new(u32::try_from(index).expect("block index")),
            );
            if !self.unsettled_canonical_calls.contains(&owner) {
                return Ok(None);
            }
            let Some(repair) = self.tool_repair_for(&call.id, Some(attempt)) else {
                return Ok(None);
            };
            if repair.tool_id != call.tool_id {
                return Ok(None);
            }
            if let ToolExternalLifecycle::OutcomeKnown(result) = &repair.lifecycle {
                if matches!(result.status, ToolExecutionStatus::OutcomeUnknown { .. }) {
                    return Ok(None);
                }
                completed.insert(call.id.clone(), (**result).clone());
                continue;
            }
            let Some(body) = store.script_transition(&owner, 1)? else {
                return Ok(None);
            };
            let admission: crate::script::Admission =
                serde_json::from_str(&body).map_err(|e| RecoveryError::Durable(e.to_string()))?;
            if admission.attempt != *attempt
                || admission.principal != *principal
                || post
                    .replace(admission.post.clone())
                    .is_some_and(|previous| previous != admission.post)
                || admission.invocation.id.canonical_call_id() != Some(&call.id)
                || admission.invocation.tool_id != call.tool_id
                || turn
                    .replace(admission.turn)
                    .is_some_and(|t| t != admission.turn)
            {
                return Ok(None);
            }
            if call.tool_id.as_str() != rustx_types::tools::types::CODE_MODE_TOOL_ID
                && !store.has_native_wait(&crate::wait::WaitOwner {
                    attempt: attempt.clone(),
                    invocation: admission.invocation.id,
                    direct: Some(owner),
                })?
            {
                return Ok(None);
            }
        }
        Ok(turn.map(|turn| RecoveredToolBatch {
            attempt_id: attempt.clone(),
            assistant: assistant.id.clone(),
            turn,
            phase: RecoveredToolPhase::Open(std::sync::Arc::new(completed), post.flatten()),
        }))
    }

    fn fold_journal(
        store: &dyn ConversationStore,
        conversation_id: &ConversationId,
        mut frontier: RecoveryFrontier,
    ) -> Result<RecoveryFrontier, RecoveryError> {
        let mut cursor = Some(frontier.through());
        loop {
            let page = store.read_events(cursor, RECOVERY_PAGE)?;
            if page.events.is_empty() {
                break;
            }
            for envelope in &page.events {
                let owner = match RecoveryFrontier::owner_query(envelope) {
                    Some((message, call)) => {
                        store.recovery_tool_result_owner(message, call, envelope.sequence)?
                    }
                    None => None,
                };
                frontier.fold(conversation_id, envelope, owner.as_ref());
                if let RuntimeEvent::InboundTurnAdopted { message_ids } = &envelope.event {
                    let adopted = store.load_messages(message_ids)?;
                    frontier.reduce_adoption_task(envelope.sequence, &adopted, |id| {
                        store.verified_fleet(id)
                    })?;
                }
            }
            cursor = page.next_sequence;
            if cursor.is_none() {
                break;
            }
        }
        Ok(frontier)
    }

    fn journal_fact(
        store: &dyn ConversationStore,
        sequence: u64,
    ) -> Result<RuntimeEventEnvelope, RecoveryError> {
        let page = store.read_events(sequence.checked_sub(1), 1)?;
        page.events
            .into_iter()
            .next()
            .filter(|event| event.sequence == sequence)
            .ok_or_else(|| {
                RecoveryError::Durable(format!(
                    "recovery frontier names missing Journal fact {sequence}"
                ))
            })
    }

    fn pointer_in_fold(
        frontier: &RecoveryFrontier,
        source_sequence: u64,
    ) -> Result<(), RecoveryError> {
        if source_sequence == 0 || source_sequence > frontier.through {
            return Err(RecoveryError::Durable(
                "recovery frontier pointer is outside the authenticated fold".into(),
            ));
        }
        Ok(())
    }

    fn authenticate_primary_request(
        frontier: &RecoveryFrontier,
        fact: &mut impl FnMut(u64) -> Result<RuntimeEventEnvelope, RecoveryError>,
    ) -> Result<Option<RequestId>, RecoveryError> {
        let Some(sequence) = frontier.latest_primary_request else {
            return Ok(None);
        };
        Self::pointer_in_fold(frontier, sequence)?;
        let row = fact(sequence)?;
        match row.event {
            RuntimeEvent::ModelRequestStarted {
                owner: rustx_types::model::snapshot::ModelRequestOwner::Agent { identity },
                request_id,
                ..
            } if row.sequence == sequence && identity.request_id() == request_id => {
                Ok(Some(request_id))
            }
            _ => Err(RecoveryError::Durable(
                "recovery frontier primary request pointer does not match its Journal row".into(),
            )),
        }
    }

    fn authenticate_continuation_task(
        frontier: &RecoveryFrontier,
        fact: &mut impl FnMut(u64) -> Result<RuntimeEventEnvelope, RecoveryError>,
        verified_fleet: impl FnOnce(&MessageId) -> Result<bool, ConversationStoreError>,
        message: &mut impl FnMut(&MessageId) -> Result<MessageBlock, RecoveryError>,
    ) -> Result<Option<MessageId>, RecoveryError> {
        let Some(pointer) = &frontier.continuation_task else {
            return Ok(None);
        };
        if frontier.unanswered_adopted_turn.is_none() {
            return Err(RecoveryError::Durable(
                "recovery frontier adoption task has no unresolved obligation".into(),
            ));
        }
        Self::pointer_in_fold(frontier, pointer.source_sequence)?;
        let row = fact(pointer.source_sequence)?;
        let named = matches!(
            &row.event,
            RuntimeEvent::InboundTurnAdopted { message_ids }
                if row.sequence == pointer.source_sequence
                    && message_ids.contains(&pointer.message_id)
        );
        if !named {
            return Err(RecoveryError::Durable(
                "recovery frontier adoption task pointer does not match its Journal row".into(),
            ));
        }
        let loaded = message(&pointer.message_id)?;
        let kind = match loaded {
            MessageBlock::User(user) if user.id == pointer.message_id => {
                frontier::message_task_kind(&user, verified_fleet)?
            }
            _ => None,
        };
        if kind != Some(pointer.kind) {
            return Err(RecoveryError::Durable(
                "recovery frontier adoption task provenance does not match its canonical message"
                    .into(),
            ));
        }
        Ok(Some(pointer.message_id.clone()))
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn from_frontier(
        conversation_id: ConversationId,
        frontier: RecoveryFrontier,
        active: Vec<MessageBlock>,
        unsettled_canonical_calls: std::collections::BTreeSet<
            rustx_types::message::types::ToolCallOccurrenceRef,
        >,
        pending: Vec<PendingInboundItem>,
        unsettled_publications: Vec<PublicationStreamRecord>,
        mut fact: impl FnMut(u64) -> Result<RuntimeEventEnvelope, RecoveryError>,
        verified_fleet: impl FnOnce(&MessageId) -> Result<bool, ConversationStoreError>,
        mut message: impl FnMut(&MessageId) -> Result<MessageBlock, RecoveryError>,
    ) -> Result<Self, RecoveryError> {
        let latest_primary_request = Self::authenticate_primary_request(&frontier, &mut fact)?;
        let continuation_task_message = Self::authenticate_continuation_task(
            &frontier,
            &mut fact,
            verified_fleet,
            &mut message,
        )?;
        let disagrees = |what: &str| {
            RecoveryError::Durable(format!(
                "recovery frontier disagrees with the Journal: {what}"
            ))
        };
        let mut unsettled_attempts = BTreeMap::new();
        for (attempt_id, open) in frontier.attempts {
            let started = fact(open.started)?;
            if !matches!(&started.event, RuntimeEvent::AttemptStarted { attempt_id: id } if *id == attempt_id)
            {
                return Err(disagrees("open attempt start"));
            }
            unsettled_attempts.insert(attempt_id, open.evidence);
        }
        let mut tool_repairs = BTreeMap::new();
        for repair in frontier.repairs {
            let lifecycle = match repair.outcome {
                None => ToolExternalLifecycle::StartedOutcomeUnknown,
                Some(sequence) => {
                    let outcome = fact(sequence)?;
                    if outcome.attempt_id.as_ref() != Some(&repair.attempt) {
                        return Err(disagrees("tool outcome owner"));
                    }
                    let result = match outcome.event {
                        RuntimeEvent::ToolExecutionCompleted {
                            tool_call_id,
                            tool_id,
                            result,
                        } if tool_call_id == repair.call && tool_id == repair.tool_id => {
                            result.as_ref().clone()
                        }
                        RuntimeEvent::ToolExecutionFailed {
                            tool_call_id,
                            tool_id,
                            error,
                        } if tool_call_id == repair.call && tool_id == repair.tool_id => {
                            ToolExecutionResult {
                                todo_effects: Vec::new(),
                                deliveries: Vec::new(),
                                status: ToolExecutionStatus::Failed { error },
                                content: Vec::new(),
                                duration_ms: 0,
                                exit_code: None,
                                artifacts: Vec::new(),
                                truncation: None,
                                workflow: None,
                                managed_output: None,
                            }
                        }
                        _ => return Err(disagrees("tool outcome")),
                    };
                    ToolExternalLifecycle::OutcomeKnown(Box::new(result))
                }
            };
            tool_repairs.insert(
                (repair.attempt, repair.call),
                ToolRepairEvidence {
                    tool_id: repair.tool_id,
                    lifecycle,
                },
            );
        }
        let mut unsettled_background = Vec::with_capacity(frontier.background.len());
        for (execution_id, background) in frontier.background {
            let committed = fact(background.sequence)?;
            if background.execution_id != execution_id
                || !matches!(&committed.event, RuntimeEvent::BackgroundExecutionCommitted {
                    execution_id: id, job_id, invocation_id, tool_id, tool_name, intent,
                } if *id == execution_id
                    && *intent == background.intent
                    && *job_id == background.job_id
                    && *invocation_id == background.invocation_id
                    && *tool_id == background.tool_id
                    && *tool_name == background.tool_name)
            {
                return Err(disagrees("background execution"));
            }
            unsettled_background.push(background);
        }
        unsettled_background.sort_by_key(|entry| entry.sequence);
        let active_ids = active
            .iter()
            .map(rustx_conversation::ledger::message_id_of)
            .collect();
        Ok(Self {
            preparing_request: None,
            resumable: None,
            conversation_id,
            active,
            unsettled_canonical_calls,
            pending,
            unsettled_attempts,
            tool_repairs,
            assistant_attempts: BTreeMap::new(),
            active_ids,
            unsettled_background,
            unsettled_subagents: frontier.subagents.into_values().collect(),
            stop_boundary: frontier.stop_boundary,
            highest_attempt_ordinal: frontier.highest_attempt_ordinal,
            highest_subagent_ordinal: frontier.highest_subagent_ordinal,
            saw_any_attempt: frontier.saw_any_attempt,
            latest_primary_request,
            continuation_task_message,
            unanswered_adopted_turn: frontier.unanswered_adopted_turn,
            unadopted_goal_round: frontier.unadopted_goal_round,
            unsettled_publications,
            #[cfg(any(test, feature = "test-hooks"))]
            test_journal: Vec::new(),
        })
    }

    fn tool_repair_for(
        &self,
        call_id: &ToolCallId,
        owning_attempt: Option<&AttemptId>,
    ) -> Option<&ToolRepairEvidence> {
        let attempt = owning_attempt?;
        self.tool_repairs.get(&(attempt.clone(), call_id.clone()))
    }

    /// Canonical Assistants whose physical Tool calls still need repair.
    #[must_use]
    pub fn tool_repair_messages(&self) -> &[MessageBlock] {
        &self.active
    }

    /// The accepted-but-not-yet-adopted durable inbound.
    #[must_use]
    pub fn pending_inbound(&self) -> &[PendingInboundItem] {
        &self.pending
    }

    /// The next free conversation-scoped attempt ordinal.
    ///
    /// Never an ordinal that already entered durable authority.
    #[must_use]
    pub fn next_attempt_ordinal(&self) -> u64 {
        self.highest_attempt_ordinal
            .map_or(0, |seen| seen.saturating_add(1))
    }
}

/// The deterministic classification of the crash-time attempt plane.
///
/// The classification is a pure function of the durable evidence. It never
/// depends on wall-clock timing, current provider availability, current
/// plugin/config state, whether a Runtime Client is attached, or any random
/// retry decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptRecoveryClass {
    PreparingRequest {
        attempt_id: AttemptId,
        turn: u32,
    },
    ResumableToolBatch {
        attempt_id: AttemptId,
    },
    StopBoundaryOpen {
        attempt_id: AttemptId,
        state: crate::hooks::StopBoundary,
    },
    /// **Class A.** No durable attempt evidence exists at all. Accepted
    /// Pending Inbound (if any) remains authoritative and is ordinary
    /// admissible work.
    ///
    /// The class says nothing about continuation on its own: canonical
    /// adoption commits **before** the admitted attempt publishes its
    /// `AttemptStarted` fact, so a process that dies in that window leaves an
    /// adopted-but-unanswered canonical turn with zero attempt evidence. What
    /// continues is decided by the durable answer obligation of the adoption
    /// transaction (see [`ResumeDisposition::ContinueAdoptedTurn`]), which
    /// this class neither creates nor cancels.
    NotStarted,
    /// **Class B.** An attempt was admitted and its inbound was already
    /// canonicalized, but no external side effect ever crossed a start
    /// commit: no `ModelRequestStarted`, no `ToolExecutionStarted`. The
    /// process-local execution state is gone, so the old attempt receives an
    /// explicit interrupted recovery terminal — and because nothing external
    /// happened, the already-canonical turn may safely continue through a
    /// **new** attempt without re-adopting or duplicating the `UserMessage`.
    AdmittedWithoutExternalStart {
        /// The interrupted attempt.
        attempt_id: AttemptId,
    },
    /// **Class C.** A model request and/or a tool execution crossed its
    /// durable start commit and no outcome is durably known.
    ///
    /// This is the critical class: the provider may have received and executed
    /// the request; the tool may have completed its external effect. The
    /// ambiguity is preserved as a first-class fact. There is **no** automatic
    /// resend and **no** automatic re-execution. Unknown dominates mixed
    /// states: a known result elsewhere never hides one started side effect
    /// whose outcome is unknown.
    ///
    /// `tool_calls` names the calls whose unknown outcome is still repairable;
    /// a call whose canonical result already committed (the recovery
    /// `OutcomeUnknown` shape) is no longer named — its external outcome
    /// remains unknowable and still blocks continuation, but the call identity
    /// is released with the repair evidence.
    IndeterminateExternalOutcome {
        /// The interrupted attempt.
        attempt_id: AttemptId,
        /// The started request whose provider outcome is unknown, if any.
        model_request: Option<RequestId>,
        /// The started tool calls whose external outcome is unknown and
        /// whose canonical `ToolResult` is still outstanding.
        tool_calls: Vec<ToolCallId>,
    },
    /// **Class D.** Every durable attempt already carries its one terminal
    /// fact. The state is absorbing: recovery adds no second terminal, and
    /// repeated restarts change nothing.
    AlreadyTerminal,
    /// **Class E.** External work crossed a durable start commit and its
    /// outcome is **durably known**, but the canonical/attempt settlement
    /// did not commit before the crash.
    ///
    /// The known outcome is preserved (the exact durable tool result is
    /// repaired into the canonical Surface; the provider outcome stays a
    /// durable fact), the dead attempt is terminalized honestly, and —
    /// critically — this is **never** described as "no external start": no
    /// automatic resend and no automatic re-execution. A known request
    /// completion also never fabricates the Assistant response body, which
    /// never became canonical.
    ///
    /// `tool_calls` names the calls whose known outcome is still repairable;
    /// a call whose canonical result already committed is no longer named.
    ExternalOutcomeKnown {
        /// The interrupted attempt.
        attempt_id: AttemptId,
        /// The started model request whose outcome is durably known, if
        /// any. Carries the outcome so the recovery terminal can state the
        /// strongest honest fact.
        model_request: Option<KnownModelOutcome>,
        /// The started tool calls whose outcome is durably known and whose
        /// canonical `ToolResult` is still outstanding.
        tool_calls: Vec<ToolCallId>,
    },
}

/// The durably known outcome of the one started model request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownModelOutcome {
    /// The request, when its start fact committed durably.
    pub request_id: Option<RequestId>,
    /// What the provider outcome was.
    pub outcome: RequestOutcome,
}

/// The recovery classification of one detached background execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundRecoveryClass {
    /// The durably owned execution.
    pub evidence: BackgroundEvidence,
}

/// The recovery classification of one owned subagent child (Issue #60).
///
/// A v1 child is one-shot and process-local: the only honest nonterminal
/// recovery outcome is interruption. There is no reattach and no replay
/// classification by construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRecoveryClass {
    /// The durably owned child.
    pub evidence: SubagentEvidence,
}

/// Rejoin this exact open turn, preserving the results of settled siblings.
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveredToolBatch {
    pub attempt_id: AttemptId,
    pub assistant: MessageId,
    pub turn: u32,
    pub phase: RecoveredToolPhase,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RecoveredToolPhase {
    Open(
        std::sync::Arc<BTreeMap<ToolCallId, ToolExecutionResult>>,
        Option<Box<crate::hooks::HookOccurrence>>,
    ),
    HandedOver {
        binding: String,
    },
}

/// What the recovered runtime is permitted to continue.
///
/// A permission, never an obligation to replay: the conversation runtime
/// consumes it at activation.
#[derive(Debug, Clone, PartialEq)]
pub enum ResumeDisposition {
    ResumeRequest {
        attempt_id: AttemptId,
        turn: u32,
    },
    ResumeToolBatch(RecoveredToolBatch),
    ResumeStopBoundary {
        attempt_id: AttemptId,
        state: crate::hooks::StopBoundary,
    },
    /// Only ordinary Pending Inbound admission. Nothing else is outstanding.
    PendingInboundOnly,
    /// The adopted-but-unanswered canonical turn may continue through one new
    /// attempt. The `UserMessage` is already canonical and is never
    /// re-adopted.
    ///
    /// The permission is the durable **answer obligation** of
    /// [`RuntimeEvent::InboundTurnAdopted`]:
    /// an adoption transaction committed the turn and neither a
    /// `ModelRequestStarted` nor a *decided* attempt terminal has consumed it
    /// since — a recovery's own `RestartInterrupted` terminal transfers the
    /// obligation onward instead of consuming it, so repeating this recovery
    /// yields the same permission.
    ///
    /// It is therefore reached from every attempt class except the
    /// indeterminate one — no attempt at all (death inside the
    /// adoption/attempt-start window), an attempt that started nothing, a durably terminal attempt
    /// whose successor turn was adopted after it, and a live attempt that
    /// drained new inbound at a safe boundary and died before its next request
    /// start. Deciding it from canonical shape instead would strand every one
    /// of those turns the runtime had already accepted.
    ContinueAdoptedTurn {
        /// Exact post-accounting authority of the adopted autonomous round,
        /// correlated by durable message identity; never today's Goal state.
        goal: Option<rustx_types::goal::GoalRef>,
    },
    /// Continuation is blocked because an external outcome is indeterminate
    /// (Class C). Pending Inbound remains admissible — that is new
    /// user/producer-driven work, not a replay of the ambiguous request — but
    /// recovery itself starts nothing. A canonical `ToolResult` that settled
    /// before death does not change this: its owning `ToolExecutionStarted`
    /// evidence still makes the abandoned continuation unsafe to replay, and
    /// its dead attempt-local `PostToolBatch` marker is never restored.
    BlockedIndeterminate,
}

/// The deterministic plan produced by classification.
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveryPlan {
    conversation_id: ConversationId,
    attempt: AttemptRecoveryClass,
    background: Vec<BackgroundRecoveryClass>,
    subagents: Vec<SubagentRecoveryClass>,
    tool_repairs: Vec<ToolTurnRepair>,
    resume: ResumeDisposition,
    next_attempt_ordinal: u64,
    highest_subagent_ordinal: u64,
    latest_primary_request: Option<RequestId>,
    continuation_task_message: Option<MessageId>,
    pending_inbound: usize,
    unsettled_attempts: Vec<AttemptId>,
    tool_summary: Option<ToolExternalSummary>,
    publications: Vec<rustx_publication::PublicationStreamStart>,
}

#[derive(Debug, Clone, PartialEq)]
struct ToolTurnRepair {
    attempt_id: Option<AttemptId>,
    assistant_message_id: MessageId,
    missing: Vec<MissingToolResult>,
}

#[derive(Debug, Clone, PartialEq)]
struct MissingToolResult {
    /// Exact position in the owning canonical Assistant.
    pub block_index: rustx_types::message::types::ContentBlockIndex,
    call_id: ToolCallId,
    tool_id: ToolId,
    result: ToolExecutionResult,
}

impl RecoveryPlan {
    /// **Phase 2.** Classifies the durable evidence deterministically.
    ///
    /// Pure: the same evidence always yields the same plan.
    #[must_use]
    pub fn classify(evidence: &RecoveryEvidence) -> Self {
        let tool_repairs = if evidence.resumable.is_some() {
            Vec::new()
        } else {
            Self::plan_tool_repairs(evidence)
        };
        let mut attempt = Self::classify_attempt(evidence);
        if let Some(stop) = &evidence.stop_boundary
            && evidence.unsettled_attempts.contains_key(&stop.attempt_id)
            && !matches!(
                attempt,
                AttemptRecoveryClass::IndeterminateExternalOutcome { .. }
            )
            && stop.state != crate::hooks::StopBoundaryState::Spent
        {
            attempt = AttemptRecoveryClass::StopBoundaryOpen {
                attempt_id: stop.attempt_id.clone(),
                state: stop.clone(),
            };
        }
        // Continuation follows from two independent durable questions, and
        // from nothing else — no canonical-shape inference, no attempt class
        // special case, no bootstrap-prefix probe:
        //
        // ```text
        // is any external outcome indeterminate?   -> nothing may continue
        // is an adopted turn still unanswered?     -> that turn continues
        // ```
        //
        // The obligation is what the adoption transaction durably recorded, so
        // every attempt class can carry one: none at all (the process died
        // between adoption and `AttemptStarted`), an attempt that started
        // nothing (Class B), a durably terminal attempt whose successor turn
        // was adopted after it (Class D), and an attempt whose *previous*
        // request outcome is known while the turn adopted after it never
        // reached a request start (Class E). Indeterminacy dominates: Pending
        // Inbound stays admissible, but recovery itself starts nothing.
        let resume = if let Some(batch) = &evidence.resumable {
            attempt = AttemptRecoveryClass::ResumableToolBatch {
                attempt_id: batch.attempt_id.clone(),
            };
            ResumeDisposition::ResumeToolBatch(batch.clone())
        } else if matches!(
            &attempt,
            AttemptRecoveryClass::IndeterminateExternalOutcome { .. }
        ) {
            ResumeDisposition::BlockedIndeterminate
        } else if let AttemptRecoveryClass::StopBoundaryOpen { attempt_id, state } = &attempt {
            ResumeDisposition::ResumeStopBoundary {
                attempt_id: attempt_id.clone(),
                state: state.clone(),
            }
        } else if let Some((attempt_id, turn)) = &evidence.preparing_request
            && evidence.unsettled_attempts.contains_key(attempt_id)
        {
            attempt = AttemptRecoveryClass::PreparingRequest {
                attempt_id: attempt_id.clone(),
                turn: *turn,
            };
            ResumeDisposition::ResumeRequest {
                attempt_id: attempt_id.clone(),
                turn: *turn,
            }
        } else if let Some((_, goal)) = &evidence.unanswered_adopted_turn {
            ResumeDisposition::ContinueAdoptedTurn { goal: goal.clone() }
        } else {
            ResumeDisposition::PendingInboundOnly
        };
        let continuation_task_message = match &resume {
            ResumeDisposition::ContinueAdoptedTurn { .. }
            | ResumeDisposition::ResumeRequest { .. } => evidence.continuation_task_message.clone(),
            _ => None,
        };
        Self {
            conversation_id: evidence.conversation_id.clone(),
            attempt,
            background: evidence
                .unsettled_background
                .iter()
                .map(|evidence| BackgroundRecoveryClass {
                    evidence: evidence.clone(),
                })
                .collect(),
            subagents: evidence
                .unsettled_subagents
                .iter()
                .map(|evidence| SubagentRecoveryClass {
                    evidence: evidence.clone(),
                })
                .collect(),
            tool_repairs,
            resume,
            next_attempt_ordinal: evidence.next_attempt_ordinal(),
            highest_subagent_ordinal: evidence.highest_subagent_ordinal,
            latest_primary_request: evidence.latest_primary_request.clone(),
            continuation_task_message,
            pending_inbound: evidence.pending.len(),
            unsettled_attempts: evidence.unsettled_attempts.keys().cloned().collect(),
            tool_summary: evidence.unsettled_attempts.values().next().map(|a| a.tools),
            publications: evidence
                .unsettled_publications
                .iter()
                .map(|record| record.start.clone())
                .collect(),
        }
    }

    fn classify_attempt(evidence: &RecoveryEvidence) -> AttemptRecoveryClass {
        let Some((attempt_id, attempt)) = evidence.unsettled_attempts.iter().next() else {
            return if evidence.saw_any_attempt {
                AttemptRecoveryClass::AlreadyTerminal
            } else {
                AttemptRecoveryClass::NotStarted
            };
        };
        let summary = &attempt.tools;
        let mut indeterminate_tools = Vec::new();
        let mut known_tools = Vec::new();
        for ((owning, call), repair) in &evidence.tool_repairs {
            if owning != attempt_id {
                continue;
            }
            match &repair.lifecycle {
                ToolExternalLifecycle::StartedOutcomeUnknown => {
                    indeterminate_tools.push(call.clone());
                }
                ToolExternalLifecycle::OutcomeKnown(_) => {
                    known_tools.push(call.clone());
                }
            }
        }
        match &attempt.request {
            ExternalRequestLifecycle::StartedOutcomeUnknown { request_id } => {
                AttemptRecoveryClass::IndeterminateExternalOutcome {
                    attempt_id: attempt_id.clone(),
                    model_request: Some(request_id.clone()),
                    tool_calls: indeterminate_tools,
                }
            }
            ExternalRequestLifecycle::NeverStarted
            | ExternalRequestLifecycle::StartedOutcomeKnown { .. }
                if matches!(
                    summary,
                    ToolExternalSummary::UnknownOutstanding
                        | ToolExternalSummary::UnknownIrreversible
                ) =>
            {
                AttemptRecoveryClass::IndeterminateExternalOutcome {
                    attempt_id: attempt_id.clone(),
                    model_request: None,
                    tool_calls: indeterminate_tools,
                }
            }
            ExternalRequestLifecycle::NeverStarted
                if *summary == ToolExternalSummary::NeverStarted
                    && !evidence
                        .tool_repairs
                        .keys()
                        .any(|(owning, _)| owning == attempt_id) =>
            {
                AttemptRecoveryClass::AdmittedWithoutExternalStart {
                    attempt_id: attempt_id.clone(),
                }
            }
            _ => {
                let model_request = match &attempt.request {
                    ExternalRequestLifecycle::StartedOutcomeKnown {
                        request_id,
                        outcome,
                    } => Some(KnownModelOutcome {
                        request_id: request_id.clone(),
                        outcome: *outcome,
                    }),
                    _ => None,
                };
                AttemptRecoveryClass::ExternalOutcomeKnown {
                    attempt_id: attempt_id.clone(),
                    model_request,
                    tool_calls: known_tools,
                }
            }
        }
    }

    fn plan_tool_repairs(evidence: &RecoveryEvidence) -> Vec<ToolTurnRepair> {
        let mut repairs = Vec::new();
        for message in &evidence.active {
            let MessageBlock::Assistant(assistant) = message else {
                continue;
            };
            let mut missing = Vec::new();
            for (index, block) in assistant.content.iter().enumerate() {
                let AssistantContentBlock::ToolCall(call) = block else {
                    continue;
                };
                let block_index = rustx_types::message::types::ContentBlockIndex::new(
                    u32::try_from(index).expect("canonical block index"),
                );
                if !evidence.unsettled_canonical_calls.contains(
                    &rustx_types::message::types::ToolCallOccurrenceRef::new(
                        assistant.id.clone(),
                        block_index,
                    ),
                ) {
                    continue;
                }
                let owning = evidence
                    .assistant_attempts
                    .get(&rustx_conversation::ledger::message_id_of(message));
                let repair = evidence.tool_repair_for(&call.id, owning);
                missing.push(match repair {
                    Some(ToolRepairEvidence {
                        lifecycle: ToolExternalLifecycle::StartedOutcomeUnknown,
                        tool_id,
                    }) => MissingToolResult {
                        block_index,
                        call_id: call.id.clone(),
                        tool_id: tool_id.clone(),
                        result: unknown_outcome_result(tool_id),
                    },
                    Some(ToolRepairEvidence {
                        lifecycle: ToolExternalLifecycle::OutcomeKnown(result),
                        tool_id,
                    }) => MissingToolResult {
                        block_index,
                        call_id: call.id.clone(),
                        tool_id: tool_id.clone(),
                        result: (**result).clone(),
                    },
                    None => MissingToolResult {
                        block_index,
                        call_id: call.id.clone(),
                        tool_id: call.tool_id.clone(),
                        result: ToolExecutionResult {
                            todo_effects: Vec::new(),
                            deliveries: Vec::new(),
                            status: ToolExecutionStatus::Cancelled {
                                reason: CancellationReason::ParentCancelled,
                                phase: ToolCancellationPhase::BeforeStart,
                            },
                            content: Vec::new(),
                            duration_ms: 0,
                            exit_code: None,
                            artifacts: Vec::new(),
                            truncation: None,
                            workflow: None,
                            managed_output: None,
                        },
                    },
                });
            }
            if !missing.is_empty() {
                repairs.push(ToolTurnRepair {
                    attempt_id: evidence.assistant_attempts.get(message.id()).cloned(),
                    assistant_message_id: rustx_conversation::ledger::message_id_of(message),
                    missing,
                });
            }
        }
        repairs
    }

    /// The classified attempt plane.
    #[must_use]
    pub fn attempt_class(&self) -> &AttemptRecoveryClass {
        &self.attempt
    }

    /// The classified background plane.
    #[must_use]
    pub fn background_classes(&self) -> &[BackgroundRecoveryClass] {
        &self.background
    }

    /// The classified subagent plane (Issue #60).
    #[must_use]
    pub fn subagent_classes(&self) -> &[SubagentRecoveryClass] {
        &self.subagents
    }

    /// The publication streams classified as needing audit terminalization.
    #[must_use]
    pub fn publication_classes(&self) -> &[rustx_publication::PublicationStreamStart] {
        &self.publications
    }

    /// What the recovered runtime is permitted to continue.
    #[must_use]
    pub fn resume(&self) -> ResumeDisposition {
        self.resume.clone()
    }

    /// **Phase 3.** Commits every required recovery fact, each as one atomic
    /// durable transition with an explicit linearization point.
    ///
    /// The order is fixed and load-bearing:
    ///
    /// ```text
    /// 1. publication retirement     -> no old stream remains open
    /// 2. canonical tool-turn repair   -> the Surface can form a valid model request again
    /// 3. attempt recovery terminal    -> the interrupted attempt settles exactly once
    /// 4. background/subagent terminal publication -> model-visible notifications, exactly once
    /// ```
    ///
    /// Repairing the structure before terminalizing the attempt is what keeps
    /// the repair legal: an attempt lifecycle that is already terminal accepts
    /// no further attempt-scoped fact. Recovery-generated canonical facts
    /// therefore carry **no** attempt identity — they are facts of the startup
    /// recovery phase, not of the attempt that died.
    ///
    /// Every transition is prepared in memory, committed atomically, and only
    /// then reflected in the returned report. A failure aborts recovery: no
    /// runtime is produced and no success is published.
    ///
    /// # Errors
    ///
    /// Returns [`RecoveryError::Durable`] when a reconciliation transaction
    /// fails, and [`RecoveryError::Unrecoverable`] when the durable authority
    /// contradicts the one-active-attempt invariant.
    pub fn reconcile(
        self,
        store: &dyn ConversationStore,
        clock: &dyn RuntimeClock,
    ) -> Result<RecoveryReport, RecoveryError> {
        if self.unsettled_attempts.len() > 1 {
            return Err(RecoveryError::Unrecoverable(format!(
                "the durable authority holds {} concurrently non-terminal attempts ({}), \
                 but a conversation admits at most one attempt at a time",
                self.unsettled_attempts.len(),
                self.unsettled_attempts
                    .iter()
                    .map(AttemptId::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        let mut committed = RecoveryReconciliation::default();
        self.abort_publications(store, clock, &mut committed)?;
        self.repair_tool_turns(store, clock, &mut committed)?;
        crate::process_death::reach("after:repair_tool_turns");
        self.settle_interrupted_attempt(store, clock, &mut committed)?;
        self.publish_background_terminals(store, clock, &mut committed)?;
        self.publish_subagent_terminals(store, clock, &mut committed)?;
        Ok(RecoveryReport {
            attempt: self.attempt,
            background: self.background,
            subagents: self.subagents,
            publications: self.publications,
            resume: self.resume,
            reconciliation: committed,
            next_attempt_ordinal: self.next_attempt_ordinal,
            highest_subagent_ordinal: self.highest_subagent_ordinal,
            latest_primary_request: self.latest_primary_request.clone(),
            continuation_task_message: self.continuation_task_message,
            pending_inbound: self.pending_inbound,
        })
    }

    fn abort_publications(
        &self,
        store: &dyn ConversationStore,
        clock: &dyn RuntimeClock,
        committed: &mut RecoveryReconciliation,
    ) -> Result<(), RecoveryError> {
        for start in &self.publications {
            store.abort_publication(start, clock.now())?;
            committed
                .discarded_publications
                .push(start.stream_id.clone());
        }
        Ok(())
    }

    fn repair_tool_turns(
        &self,
        store: &dyn ConversationStore,
        clock: &dyn RuntimeClock,
        committed: &mut RecoveryReconciliation,
    ) -> Result<(), RecoveryError> {
        for repair in &self.tool_repairs {
            let mut blocks = Vec::with_capacity(repair.missing.len());
            let mut events = Vec::with_capacity(repair.missing.len());
            for missing in &repair.missing {
                let message_id = MessageId::new(format!(
                    "{}-recovered-tool-{}",
                    repair.assistant_message_id, missing.call_id
                ));
                blocks.push(MessageBlock::Tool(ToolMessageBlock {
                    id: message_id.clone(),
                    occurrence: rustx_types::message::types::ToolCallOccurrenceRef::new(
                        repair.assistant_message_id.clone(),
                        missing.block_index,
                    ),
                    tool_call_id: missing.call_id.clone(),
                    tool_id: missing.tool_id.clone(),
                    result: missing.result.clone().into(),
                }));
                events.push(self.recovery_envelope(
                    EventId::new(format!("recovery-tool-committed:{message_id}")),
                    RuntimeEvent::ToolMessageCommitted {
                        message_id,
                        tool_call_id: missing.call_id.clone(),
                    },
                    clock.now(),
                ));
            }
            let hooks = repair
                .attempt_id
                .as_ref()
                .map_or(crate::hooks::ToolBatchHooks::None, |attempt| {
                    crate::hooks::ToolBatchHooks::Repair(attempt.clone())
                });
            let _ = store.commit_tool_result_batch(&blocks, &events, hooks, None)?;
            committed
                .repaired_tool_results
                .extend(repair.missing.iter().map(|missing| missing.call_id.clone()));
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn settle_interrupted_attempt(
        &self,
        store: &dyn ConversationStore,
        clock: &dyn RuntimeClock,
        committed: &mut RecoveryReconciliation,
    ) -> Result<(), RecoveryError> {
        let (attempt_id, diagnostic) = match &self.attempt {
            AttemptRecoveryClass::AdmittedWithoutExternalStart { attempt_id } => (
                attempt_id,
                format!(
                    "the runtime restarted while attempt {attempt_id} was durably non-terminal; \
                     no model request and no tool execution had crossed a durable start commit, \
                     so no external side effect is outstanding"
                ),
            ),
            AttemptRecoveryClass::IndeterminateExternalOutcome {
                attempt_id,
                model_request,
                tool_calls,
            } => {
                let request = model_request.as_ref().map_or_else(
                    || "no model request outcome was unknown".to_owned(),
                    |request| {
                        format!(
                            "model request {request} started and its provider outcome is unknown"
                        )
                    },
                );
                let tools = if tool_calls.is_empty() {
                    if self.tool_summary.is_some_and(|summary| {
                        matches!(
                            summary,
                            ToolExternalSummary::UnknownOutstanding
                                | ToolExternalSummary::UnknownIrreversible
                        )
                    }) {
                        "a started tool execution's external outcome remains unknown".to_owned()
                    } else {
                        "no tool execution outcome is indeterminate".to_owned()
                    }
                } else {
                    format!(
                        "the external outcome of tool call(s) {} is unknown",
                        tool_calls
                            .iter()
                            .map(ToolCallId::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                (
                    attempt_id,
                    format!(
                        "the runtime restarted while attempt {attempt_id} was durably \
                         non-terminal; {request}; {tools}. Nothing was resent and nothing was \
                         re-executed"
                    ),
                )
            }
            AttemptRecoveryClass::ExternalOutcomeKnown {
                attempt_id,
                model_request,
                tool_calls,
            } => {
                let request = model_request.as_ref().map_or_else(
                    || "no model request outcome was pending".to_owned(),
                    |known| match known.outcome {
                        RequestOutcome::Completed => format!(
                            "model request {} completed durably; its Assistant message \
                             never became canonical, so no response body is fabricated",
                            known
                                .request_id
                                .as_ref()
                                .map_or_else(|| "(identity not durable)", RequestId::as_str)
                        ),
                        RequestOutcome::Failed => format!(
                            "model request {} failed durably; the historical failure is \
                             preserved and was not retried",
                            known
                                .request_id
                                .as_ref()
                                .map_or_else(|| "(identity not durable)", RequestId::as_str)
                        ),
                    },
                );
                let tools = if tool_calls.is_empty() {
                    if self
                        .tool_summary
                        .is_some_and(|summary| summary != ToolExternalSummary::NeverStarted)
                    {
                        "the durably known outcome of a started tool execution is preserved"
                            .to_owned()
                    } else {
                        "no tool execution outcome was pending".to_owned()
                    }
                } else {
                    format!(
                        "the durably known outcome of tool call(s) {} is preserved",
                        tool_calls
                            .iter()
                            .map(ToolCallId::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                (
                    attempt_id,
                    format!(
                        "the runtime restarted while attempt {attempt_id} was durably \
                         non-terminal; {request}; {tools}. Nothing was resent and nothing \
                         was re-executed"
                    ),
                )
            }
            AttemptRecoveryClass::ResumableToolBatch { .. }
            | AttemptRecoveryClass::PreparingRequest { .. }
            | AttemptRecoveryClass::StopBoundaryOpen { .. }
            | AttemptRecoveryClass::NotStarted
            | AttemptRecoveryClass::AlreadyTerminal => {
                return Ok(());
            }
        };
        self.terminalize(store, attempt_id, clock.now(), &diagnostic)?;
        committed.attempt_terminal = Some(attempt_id.clone());
        Ok(())
    }

    fn publish_background_terminals(
        &self,
        store: &dyn ConversationStore,
        clock: &dyn RuntimeClock,
        committed: &mut RecoveryReconciliation,
    ) -> Result<(), RecoveryError> {
        for class in &self.background {
            let (draft, event) = crate::background_facts::recovery_terminal_publication(
                &self.conversation_id,
                &class.evidence.execution_id,
                class.evidence.job_id,
                &class.evidence.tool_name,
                class.evidence.intent,
                clock.now(),
            );
            store.accept_inbound_with_event(draft, event, None)?;
            committed
                .background_terminals
                .push(class.evidence.execution_id.clone());
        }
        Ok(())
    }

    fn publish_subagent_terminals(
        &self,
        store: &dyn ConversationStore,
        clock: &dyn RuntimeClock,
        committed: &mut RecoveryReconciliation,
    ) -> Result<(), RecoveryError> {
        for class in &self.subagents {
            let timestamp = clock.now();
            match class.evidence.ownership {
                SubagentOwnershipKind::Normal => {
                    let (draft, event) = crate::subagent_facts::recovery_terminal_publication(
                        &self.conversation_id,
                        &class.evidence.subagent_id,
                        &class.evidence.child_agent_id,
                        &class.evidence.agent,
                        &class.evidence.definition_digest,
                        timestamp,
                    );
                    store.accept_subagent_terminal(draft, event)?;
                }
                SubagentOwnershipKind::Workflow => {
                    let event = crate::subagent_facts::terminal_settlement(
                        &self.conversation_id,
                        &class.evidence.subagent_id,
                        &class.evidence.child_agent_id,
                        SubagentTerminalState::Interrupted,
                        false,
                        timestamp,
                    );
                    store.commit_subagent_terminal(event)?;
                }
            }
            committed
                .subagent_terminals
                .push(class.evidence.subagent_id.clone());
        }
        Ok(())
    }

    fn terminalize(
        &self,
        store: &dyn ConversationStore,
        attempt_id: &AttemptId,
        timestamp: DateTime<Utc>,
        diagnostic: &str,
    ) -> Result<(), RecoveryError> {
        let envelope = RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(format!("recovery-attempt-terminal:{attempt_id}")),
            sequence: 0,
            conversation_id: self.conversation_id.clone(),
            attempt_id: Some(attempt_id.clone()),
            turn_id: None,
            timestamp,
            event: RuntimeEvent::AttemptFailed {
                attempt_id: attempt_id.clone(),
                error: AttemptFailure::Runtime {
                    error: RuntimeError::RestartInterrupted {
                        message: diagnostic.to_owned(),
                    },
                },
            },
        };
        store.append_event(envelope)?;
        Ok(())
    }

    fn recovery_envelope(
        &self,
        event_id: EventId,
        event: RuntimeEvent,
        timestamp: DateTime<Utc>,
    ) -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id,
            sequence: 0,
            conversation_id: self.conversation_id.clone(),
            attempt_id: None,
            turn_id: None,
            timestamp,
            event,
        }
    }
}

/// Exactly which new durable facts this recovery committed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryReconciliation {
    /// Tool calls whose missing canonical `ToolResult` was committed.
    pub repaired_tool_results: Vec<ToolCallId>,
    /// The attempt that received an interrupted recovery terminal.
    pub attempt_terminal: Option<AttemptId>,
    /// Background executions whose terminal notification was published.
    pub background_terminals: Vec<ToolExecutionId>,
    /// Subagent children whose interrupted terminal notice was published
    /// (Issue #60).
    pub subagent_terminals: Vec<SubagentId>,
    /// Publication streams terminalized as bounded immutable audits, with the
    /// settlement each one reached (Issue #108).
    pub discarded_publications: Vec<PublicationStreamId>,
}

impl RecoveryReconciliation {
    /// Whether this recovery committed no new durable fact at all.
    ///
    /// A second restart after a successful recovery is exactly this: durable
    /// state stops changing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.repaired_tool_results.is_empty()
            && self.attempt_terminal.is_none()
            && self.background_terminals.is_empty()
            && self.subagent_terminals.is_empty()
            && self.discarded_publications.is_empty()
    }
}

/// The observable result of one startup recovery.
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveryReport {
    attempt: AttemptRecoveryClass,
    background: Vec<BackgroundRecoveryClass>,
    subagents: Vec<SubagentRecoveryClass>,
    publications: Vec<rustx_publication::PublicationStreamStart>,
    resume: ResumeDisposition,
    reconciliation: RecoveryReconciliation,
    next_attempt_ordinal: u64,
    highest_subagent_ordinal: u64,
    latest_primary_request: Option<RequestId>,
    continuation_task_message: Option<MessageId>,
    pending_inbound: usize,
}

impl RecoveryReport {
    /// Exact unanswered adoption that recovery permits a new Attempt to resume.
    #[must_use]
    pub fn continuation_task_message(&self) -> Option<&MessageId> {
        self.continuation_task_message.as_ref()
    }

    /// Exact latest Agent request-start authority, excluding Auxiliary calls.
    #[must_use]
    pub fn latest_primary_request(&self) -> Option<&RequestId> {
        self.latest_primary_request.as_ref()
    }

    /// The deterministic attempt-plane classification.
    #[must_use]
    pub fn attempt_class(&self) -> &AttemptRecoveryClass {
        &self.attempt
    }

    /// The deterministic background-plane classification.
    #[must_use]
    pub fn background_classes(&self) -> &[BackgroundRecoveryClass] {
        &self.background
    }

    /// The deterministic subagent-plane classification (Issue #60).
    #[must_use]
    pub fn subagent_classes(&self) -> &[SubagentRecoveryClass] {
        &self.subagents
    }

    /// The publication streams classified as needing audit terminalization.
    #[must_use]
    pub fn publication_classes(&self) -> &[rustx_publication::PublicationStreamStart] {
        &self.publications
    }

    /// What the recovered runtime is permitted to continue.
    #[must_use]
    pub fn resume(&self) -> ResumeDisposition {
        self.resume.clone()
    }

    /// The new durable facts this recovery committed.
    #[must_use]
    pub fn reconciliation(&self) -> &RecoveryReconciliation {
        &self.reconciliation
    }

    /// The next free conversation-scoped attempt ordinal.
    #[must_use]
    pub fn next_attempt_ordinal(&self) -> u64 {
        self.next_attempt_ordinal
    }

    /// The highest subagent ordinal already in durable authority (Issue #60).
    #[must_use]
    pub fn highest_subagent_ordinal(&self) -> u64 {
        self.highest_subagent_ordinal
    }

    /// How many accepted-but-not-yet-adopted inbound items were recovered.
    #[must_use]
    pub fn pending_inbound(&self) -> usize {
        self.pending_inbound
    }
}

/// Runs the complete startup recovery of one durable conversation.
///
/// This is the composition of the four phases, in order, and it is the only
/// entry point the conversation runtime uses. The phases remain separate
/// functions so each can be exercised — and reviewed — on its own.
///
/// The post-condition is checked, not assumed: after reconciliation the
/// canonical occurrence index must contain no unsettled Tool call. If it does not, recovery
/// could not honestly repair the conversation and fails closed rather than
/// producing a runtime that would later trip the live admission guard.
///
/// # Errors
///
/// Returns [`RecoveryError::Durable`] on a durable read/commit failure and
/// [`RecoveryError::Unrecoverable`] when the reconciled state is still not at
/// a safe boundary.
pub fn recover(
    store: &dyn ConversationStore,
    clock: &dyn RuntimeClock,
) -> Result<RecoveryReport, RecoveryError> {
    recover_with_supervised_jobs(store, clock, &[])
}

/// Recover a reactivated Conversation while its live supervisor still owns listed jobs.
///
/// # Errors
/// Returns the same storage and reconciliation errors as [`recover`].
pub fn recover_with_supervised_jobs(
    store: &dyn ConversationStore,
    clock: &dyn RuntimeClock,
    supervised: &[ToolExecutionId],
) -> Result<RecoveryReport, RecoveryError> {
    recover_owned(store, clock, supervised, None)
}

/// Only a live root owner may accept the original foreground batch.
pub fn recover_owned(
    store: &dyn ConversationStore,
    clock: &dyn RuntimeClock,
    supervised: &[ToolExecutionId],
    root: Option<&rustx_types::runtime::identity::AgentId>,
) -> Result<RecoveryReport, RecoveryError> {
    let mut evidence = RecoveryEvidence::reconstruct(store)?;
    if let Some(principal) = root {
        evidence.resumable = evidence.resumable_batch(store, principal)?;
        if !evidence.unsettled_attempts.is_empty()
            && let Some(plan) = store.unfinished_request_hook()?
        {
            let attempt = plan
                .attempt_id
                .ok_or_else(|| RecoveryError::Durable("missing request hook attempt".into()))?;
            let turn = plan
                .turn_id
                .and_then(|id| id.as_str().parse::<u32>().ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| RecoveryError::Durable("invalid request hook turn".into()))?;
            evidence.preparing_request = Some((attempt, turn));
        }
    }
    let mut plan = RecoveryPlan::classify(&evidence);
    plan.background
        .retain(|job| !supervised.contains(&job.evidence.execution_id));
    let report = plan.reconcile(store, clock)?;
    if !matches!(report.resume, ResumeDisposition::ResumeToolBatch(_))
        && let Some((_, tool_call_id)) = store
            .unsettled_canonical_tool_calls(Some(1))?
            .into_iter()
            .next()
    {
        return Err(RecoveryError::Unrecoverable(format!(
            "the reconciled Surface still ends inside an incomplete tool turn: tool call \
             {tool_call_id} has no committed ToolResult"
        )));
    }
    Ok(report)
}

fn unknown_outcome_result(tool_id: &ToolId) -> ToolExecutionResult {
    let detail = if tool_id.as_str() == rustx_types::tools::types::CODE_MODE_TOOL_ID {
        "The runtime restarted before the script committed. Store changes were discarded. External actions may have completed and were not rolled back."
    } else {
        "execution started, then the runtime restarted before a durable outcome was committed"
    };
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::OutcomeUnknown {
            detail: detail.to_owned(),
        },
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_types::model::finish::ModelFinishReason;
    use rustx_types::runtime::identity::{
        AttemptId, ConversationId, EventId, MessageId, RequestId, ToolCallId, ToolId,
    };

    fn conversation() -> ConversationId {
        ConversationId::new("conv_b4bf36b3-fe89-7282-83a6-4765bd5a7016")
    }

    fn attempt(ordinal: u64) -> AttemptId {
        AttemptId::for_conversation(&conversation(), ordinal)
    }

    fn envelope(event: RuntimeEvent, attempt_id: Option<AttemptId>) -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new("evt"),
            sequence: 0,
            conversation_id: conversation(),
            attempt_id,
            turn_id: None,
            timestamp: Utc::now(),
            event,
        }
    }

    fn base_evidence() -> RecoveryEvidence {
        RecoveryEvidence {
            preparing_request: None,
            resumable: None,
            stop_boundary: None,
            conversation_id: conversation(),
            active: Vec::new(),
            unsettled_canonical_calls: std::collections::BTreeSet::new(),
            pending: Vec::new(),
            unsettled_attempts: BTreeMap::new(),
            tool_repairs: BTreeMap::new(),
            unsettled_background: Vec::new(),
            unsettled_subagents: Vec::new(),
            assistant_attempts: BTreeMap::new(),
            active_ids: std::collections::BTreeSet::new(),
            highest_attempt_ordinal: None,
            highest_subagent_ordinal: 0,
            saw_any_attempt: false,
            latest_primary_request: None,
            continuation_task_message: None,
            unanswered_adopted_turn: None,
            unadopted_goal_round: None,
            unsettled_publications: Vec::new(),
            test_journal: Vec::new(),
        }
    }

    fn fold_all(evidence: &mut RecoveryEvidence, events: &[RuntimeEventEnvelope]) {
        let events: Vec<_> = evidence
            .test_journal
            .iter()
            .chain(events)
            .zip(1..)
            .map(|(envelope, sequence)| {
                let mut envelope = envelope.clone();
                envelope.sequence = sequence;
                envelope
            })
            .collect();
        let mut owners: BTreeMap<MessageId, AttemptId> = BTreeMap::new();
        let mut frontier = RecoveryFrontier::default();
        for envelope in &events {
            if let (Some(attempt), RuntimeEvent::AssistantMessageCommitted { message_id, .. }) =
                (&envelope.attempt_id, &envelope.event)
            {
                owners.insert(message_id.clone(), attempt.clone());
            }
            let owner = RecoveryFrontier::owner_query(envelope).and_then(|(message, call)| {
                owners
                    .iter()
                    .find(|(assistant, _)| {
                        message.as_str() == format!("{assistant}-recovered-tool-{call}")
                    })
                    .map(
                        |(assistant, attempt)| crate::store::canonical::CanonicalToolResultOwner {
                            assistant_message_id: assistant.clone(),
                            attempt_id: attempt.clone(),
                        },
                    )
            });
            frontier.fold(&evidence.conversation_id, envelope, owner.as_ref());
        }
        let previous = std::mem::replace(evidence, base_evidence());
        *evidence = RecoveryEvidence::from_frontier(
            previous.conversation_id,
            frontier,
            previous.active,
            previous.unsettled_canonical_calls,
            previous.pending,
            previous.unsettled_publications,
            |sequence| Ok(events[usize::try_from(sequence).unwrap() - 1].clone()),
            |_| Ok(false),
            |_| {
                Err(RecoveryError::Durable(
                    "test frontier named an adoption task without a message fixture".into(),
                ))
            },
        )
        .unwrap();
        evidence.test_journal = events;
        for id in evidence.active_ids.clone() {
            if let Some(attempt) = owners.get(&id) {
                evidence.assistant_attempts.insert(id, attempt.clone());
            }
        }
    }

    #[test]
    fn a_workflow_terminal_settlement_closes_recovery_lifecycle_without_notification() {
        let mut evidence = base_evidence();
        let subagent_id = SubagentId::for_conversation(&conversation(), 1);
        let child_agent_id = rustx_types::runtime::identity::AgentId::new("agent-child");
        let ownership = envelope(
            RuntimeEvent::SubagentOwnershipCommitted {
                parent_agent_id: rustx_types::runtime::identity::AgentId::new("agent-parent"),
                admitted_authority: None,
                expires_at: chrono::Utc::now() + chrono::TimeDelta::hours(1),
                subagent_id: subagent_id.clone(),
                child_agent_id: child_agent_id.clone(),
                child_conversation_id: crate::sqlite::test_support::child_conversation_id(
                    subagent_id.as_str(),
                ),
                origin: rustx_types::runtime::subagent::AgentActivationOrigin::CreationTool {
                    delivery: None,
                    invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                        call_id: ToolCallId::new("call-child"),
                    },
                },
                agent: "worker".to_owned(),
                definition_digest: "sha256:definition".to_owned(),
                profile_digest: "sha256:profile".to_owned(),
                task_name: None,
                ownership: SubagentOwnershipKind::Workflow,
                workspace: std::path::PathBuf::from("/tmp/workspace"),
            },
            None,
        );
        let terminal = envelope(
            RuntimeEvent::SubagentTerminalSettled {
                subagent_id: subagent_id.clone(),
                child_agent_id,
                state: SubagentTerminalState::Succeeded,
                physical_settlement_proven: true,
            },
            None,
        );

        fold_all(&mut evidence, &[ownership, terminal]);
        assert_eq!(
            evidence.unsettled_subagents,
            [] as [crate::recovery::SubagentEvidence; 0]
        );
    }

    fn trailing_human(id: &str) -> MessageBlock {
        MessageBlock::User(rustx_types::message::types::UserMessageBlock {
            id: MessageId::new(id),
            content: vec![rustx_types::message::types::UserContentBlock::Text(
                rustx_types::message::content::TextBlock {
                    text: "unanswered".to_owned(),
                },
            )],
            source: rustx_types::message::types::UserSource::Human,
            kind: rustx_types::message::types::InboundKind::Message,
            timestamp: None,
        })
    }

    fn adopted(ids: &[&str]) -> RuntimeEventEnvelope {
        envelope(
            RuntimeEvent::InboundTurnAdopted {
                message_ids: ids.iter().map(|id| MessageId::new(*id)).collect(),
            },
            None,
        )
    }

    #[test]
    fn goal350_recovery_correlates_only_the_unanswered_adopted_message() {
        use rustx_types::goal::{GoalFact, GoalRef};
        let round = |id: &str, revision| {
            envelope(
                RuntimeEvent::Goal {
                    fact: GoalFact::RoundAdmitted {
                        previous: GoalRef {
                            id: "goal-history".into(),
                            revision: revision - 1,
                        },
                        current: GoalRef {
                            id: "goal-history".into(),
                            revision,
                        },
                        round: 1,
                        message_id: MessageId::new(id),
                    },
                },
                None,
            )
        };
        let mut evidence = base_evidence();
        for revision in 2..1026 {
            let id = format!("goal-{revision}");
            fold_all(
                &mut evidence,
                &[
                    round(&id, revision),
                    adopted(&[&id]),
                    request_started(attempt(0)),
                ],
            );
            assert!(evidence.unadopted_goal_round.is_none());
            assert!(evidence.unanswered_adopted_turn.is_none());
        }
        fold_all(
            &mut evidence,
            &[
                round("goal-outstanding", 1026),
                adopted(&["goal-outstanding"]),
            ],
        );
        let expected = ResumeDisposition::ContinueAdoptedTurn {
            goal: Some(GoalRef {
                id: "goal-history".into(),
                revision: 1026,
            }),
        };
        assert_eq!(RecoveryPlan::classify(&evidence).resume(), expected);
        fold_all(&mut evidence, &[round("goal-next-pending", 1027)]);
        assert_eq!(RecoveryPlan::classify(&evidence).resume(), expected);
        fold_all(&mut evidence, &[adopted(&["human"])]);
        assert_eq!(
            RecoveryPlan::classify(&evidence).resume(),
            ResumeDisposition::ContinueAdoptedTurn { goal: None }
        );
        fold_all(
            &mut evidence,
            &[adopted(&["goal-next-pending", "native-result"])],
        );
        assert_eq!(
            RecoveryPlan::classify(&evidence).resume(),
            ResumeDisposition::ContinueAdoptedTurn {
                goal: Some(GoalRef {
                    id: "goal-history".into(),
                    revision: 1027
                }),
            }
        );
    }

    fn adopted_by(attempt_id: AttemptId, ids: &[&str]) -> RuntimeEventEnvelope {
        envelope(
            RuntimeEvent::InboundTurnAdopted {
                message_ids: ids.iter().map(|id| MessageId::new(*id)).collect(),
            },
            Some(attempt_id),
        )
    }

    #[test]
    fn an_adopted_unanswered_turn_without_attempt_evidence_continues() {
        let mut evidence = base_evidence();
        evidence.active = vec![trailing_human("msg-adopted")];
        fold_all(&mut evidence, &[adopted(&["msg-adopted"])]);
        let plan = RecoveryPlan::classify(&evidence);
        assert_eq!(plan.attempt_class(), &AttemptRecoveryClass::NotStarted);
        assert_eq!(
            plan.resume(),
            ResumeDisposition::ContinueAdoptedTurn { goal: None }
        );
    }

    #[test]
    fn a_trailing_human_message_without_an_adoption_is_not_an_adopted_turn() {
        let mut evidence = base_evidence();
        evidence.active = vec![trailing_human("msg-seed")];
        let plan = RecoveryPlan::classify(&evidence);
        assert_eq!(plan.attempt_class(), &AttemptRecoveryClass::NotStarted);
        assert_eq!(plan.resume(), ResumeDisposition::PendingInboundOnly);
    }

    #[test]
    fn a_turn_adopted_after_a_settled_attempt_continues() {
        let mut evidence = base_evidence();
        evidence.active = vec![trailing_human("msg-2")];
        fold_all(
            &mut evidence,
            &[
                adopted(&["msg-1"]),
                started(attempt(0)),
                request_started(attempt(0)),
                request_completed(attempt(0)),
                completed(attempt(0)),
                adopted(&["msg-2"]),
            ],
        );
        let plan = RecoveryPlan::classify(&evidence);
        assert_eq!(plan.attempt_class(), &AttemptRecoveryClass::AlreadyTerminal);
        assert_eq!(
            plan.resume(),
            ResumeDisposition::ContinueAdoptedTurn { goal: None }
        );
    }

    #[test]
    fn a_turn_drained_into_a_live_attempt_continues() {
        let mut evidence = base_evidence();
        evidence.active = vec![trailing_human("msg-2")];
        fold_all(
            &mut evidence,
            &[
                adopted(&["msg-1"]),
                started(attempt(0)),
                request_started(attempt(0)),
                request_completed(attempt(0)),
                adopted_by(attempt(0), &["msg-2"]),
            ],
        );
        assert!(matches!(
            plan_class(&evidence),
            AttemptRecoveryClass::ExternalOutcomeKnown { .. }
        ));
        assert_eq!(
            RecoveryPlan::classify(&evidence).resume(),
            ResumeDisposition::ContinueAdoptedTurn { goal: None }
        );
    }

    #[test]
    fn a_request_start_consumes_the_obligation() {
        let mut evidence = base_evidence();
        evidence.active = vec![trailing_human("msg-1")];
        fold_all(
            &mut evidence,
            &[
                adopted(&["msg-1"]),
                started(attempt(0)),
                request_started(attempt(0)),
                request_completed(attempt(0)),
                completed(attempt(0)),
            ],
        );
        assert_eq!(
            RecoveryPlan::classify(&evidence).resume(),
            ResumeDisposition::PendingInboundOnly
        );
    }

    #[test]
    fn an_attempt_terminal_consumes_the_obligation() {
        let mut evidence = base_evidence();
        evidence.active = vec![trailing_human("msg-1")];
        fold_all(
            &mut evidence,
            &[
                adopted(&["msg-1"]),
                started(attempt(0)),
                cancelled(attempt(0)),
            ],
        );
        assert_eq!(plan_class(&evidence), AttemptRecoveryClass::AlreadyTerminal);
        assert_eq!(
            RecoveryPlan::classify(&evidence).resume(),
            ResumeDisposition::PendingInboundOnly
        );
    }

    #[test]
    fn an_indeterminate_outcome_blocks_an_open_obligation() {
        let mut evidence = base_evidence();
        evidence.active = vec![trailing_human("msg-2")];
        fold_all(
            &mut evidence,
            &[
                adopted(&["msg-1"]),
                started(attempt(0)),
                request_started(attempt(0)),
                request_completed(attempt(0)),
                adopted_by(attempt(0), &["msg-2"]),
                tool_started(attempt(0), "call-1"),
            ],
        );
        assert_eq!(
            RecoveryPlan::classify(&evidence).resume(),
            ResumeDisposition::BlockedIndeterminate
        );
    }

    fn started(attempt_id: AttemptId) -> RuntimeEventEnvelope {
        envelope(
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt_id.clone(),
            },
            Some(attempt_id),
        )
    }

    fn request_identity(attempt_id: &AttemptId) -> rustx_types::model::snapshot::RequestIdentity {
        rustx_types::model::snapshot::RequestIdentity {
            attempt_id: attempt_id.clone(),
            turn: rustx_types::runtime::identity::TurnId::new("1"),
            retry_number: 0,
        }
    }

    fn request_started(attempt_id: AttemptId) -> RuntimeEventEnvelope {
        envelope(
            RuntimeEvent::ModelRequestStarted {
                owner: rustx_types::model::snapshot::ModelRequestOwner::Agent {
                    identity: rustx_types::model::snapshot::RequestIdentity {
                        attempt_id: attempt_id.clone(),
                        turn: rustx_types::runtime::identity::TurnId::new("1"),
                        retry_number: 0,
                    },
                },
                request_id: request_identity(&attempt_id).request_id(),
                model: "model-x".to_owned(),
            },
            Some(attempt_id),
        )
    }

    fn request_completed(attempt_id: AttemptId) -> RuntimeEventEnvelope {
        envelope(
            RuntimeEvent::ModelRequestCompleted {
                owner: rustx_types::model::snapshot::ModelRequestOwner::Agent {
                    identity: rustx_types::model::snapshot::RequestIdentity {
                        attempt_id: attempt_id.clone(),
                        turn: rustx_types::runtime::identity::TurnId::new("1"),
                        retry_number: 0,
                    },
                },
                request_id: request_identity(&attempt_id).request_id(),
                finish_reason: ModelFinishReason::Stop,
                usage: None,
                generation: None,
            },
            Some(attempt_id),
        )
    }

    fn auxiliary_owner() -> rustx_types::model::snapshot::ModelRequestOwner {
        rustx_types::model::snapshot::ModelRequestOwner::Auxiliary {
            call_id: rustx_types::runtime::identity::AuxiliaryCallId::new(
                "aux_36524fd8-f674-7fc2-8125-06d01fee0e18",
            ),
            ordinal: 0,
        }
    }

    fn auxiliary_fact(event: RuntimeEvent) -> RuntimeEventEnvelope {
        envelope(event, None)
    }

    fn completed(attempt_id: AttemptId) -> RuntimeEventEnvelope {
        envelope(
            RuntimeEvent::AttemptCompleted {
                attempt_id: attempt_id.clone(),
                finish_reason: ModelFinishReason::Stop,
            },
            Some(attempt_id),
        )
    }

    #[test]
    fn auxiliary_start_and_terminal_do_not_consume_the_adopted_answer_obligation() {
        let fingerprint =
            rustx_types::model::auxiliary::AuxiliaryFingerprint::new("a".repeat(64)).unwrap();
        let call_id = match auxiliary_owner() {
            rustx_types::model::snapshot::ModelRequestOwner::Auxiliary { call_id, .. } => call_id,
            rustx_types::model::snapshot::ModelRequestOwner::Agent { .. } => unreachable!(),
        };
        let request_id = RequestId::new("aux-physical-request");
        let mut evidence = base_evidence();
        fold_all(
            &mut evidence,
            &[
                adopted(&["msg-aux-obligation"]),
                auxiliary_fact(RuntimeEvent::AuxiliaryCallStarted {
                    call_id: call_id.clone(),
                    purpose: rustx_types::model::auxiliary::AuxiliaryAttribution::new("summary")
                        .unwrap(),
                    trigger: rustx_types::model::auxiliary::AuxiliaryAttribution::new("automatic")
                        .unwrap(),
                    semantic_input_fingerprint: fingerprint.clone(),
                    invocation_fingerprint: fingerprint,
                    business_source:
                        rustx_types::model::auxiliary::AuxiliaryBusinessSource::Independent,
                    input: rustx_types::model::auxiliary::AuxiliaryInputEvidence::Temporary,
                    selected_message_ids: Vec::new(),
                }),
                auxiliary_fact(RuntimeEvent::ModelRequestStarted {
                    owner: auxiliary_owner(),
                    request_id: request_id.clone(),
                    model: "aux-model".into(),
                }),
                auxiliary_fact(RuntimeEvent::ModelRequestCompleted {
                    owner: auxiliary_owner(),
                    request_id,
                    finish_reason: ModelFinishReason::Stop,
                    usage: None,
                    generation: None,
                }),
            ],
        );
        assert_eq!(
            evidence.unanswered_adopted_turn,
            Some((MessageId::new("msg-aux-obligation"), None))
        );
        assert!(evidence.unsettled_attempts.is_empty());
        assert_eq!(
            RecoveryPlan::classify(&evidence).resume(),
            ResumeDisposition::ContinueAdoptedTurn { goal: None }
        );
    }

    #[test]
    fn auxiliary_facts_do_not_change_an_admitted_agents_external_lifecycle() {
        let attempt_id = attempt(0);
        let mut evidence = base_evidence();
        fold_all(
            &mut evidence,
            &[
                started(attempt_id.clone()),
                adopted(&["msg-live-obligation"]),
                auxiliary_fact(RuntimeEvent::ModelRequestStarted {
                    owner: auxiliary_owner(),
                    request_id: RequestId::new("aux-live-request"),
                    model: "aux-model".into(),
                }),
            ],
        );
        assert_eq!(
            evidence.unanswered_adopted_turn,
            Some((MessageId::new("msg-live-obligation"), None))
        );
        assert_eq!(
            evidence.unsettled_attempts[&attempt_id].request,
            ExternalRequestLifecycle::NeverStarted
        );
        assert_eq!(
            RecoveryPlan::classify(&evidence).attempt_class(),
            &AttemptRecoveryClass::AdmittedWithoutExternalStart {
                attempt_id: attempt_id.clone(),
            }
        );
    }

    fn cancelled(attempt_id: AttemptId) -> RuntimeEventEnvelope {
        envelope(
            RuntimeEvent::AttemptCancelled {
                attempt_id: attempt_id.clone(),
                reason: CancellationReason::UserRequested,
            },
            Some(attempt_id),
        )
    }

    fn plan_class(evidence: &RecoveryEvidence) -> AttemptRecoveryClass {
        RecoveryPlan::classify(evidence).attempt_class().clone()
    }

    fn tool_started(attempt_id: AttemptId, call: &str) -> RuntimeEventEnvelope {
        envelope(
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id: ToolCallId::new(call),
                tool_id: ToolId::new("tool-a"),
            },
            Some(attempt_id),
        )
    }

    #[test]
    fn a_settled_tool_lifecycle_leaves_no_evidence() {
        let a = attempt(0);
        let mut evidence = base_evidence();
        fold_all(
            &mut evidence,
            &[
                started(a.clone()),
                tool_started(a.clone(), "call-1"),
                envelope(
                    RuntimeEvent::ToolExecutionCompleted {
                        tool_call_id: ToolCallId::new("call-1"),
                        tool_id: ToolId::new("tool-a"),
                        result: unknown_outcome_result(&ToolId::new("tool-a")).into(),
                    },
                    Some(a.clone()),
                ),
                envelope(
                    RuntimeEvent::ToolMessageCommitted {
                        message_id: MessageId::new("a-tool-call-1"),
                        tool_call_id: ToolCallId::new("call-1"),
                    },
                    Some(a.clone()),
                ),
                envelope(
                    RuntimeEvent::AttemptCompleted {
                        attempt_id: a.clone(),
                        finish_reason: ModelFinishReason::Stop,
                    },
                    Some(a),
                ),
            ],
        );
        assert!(
            evidence.unsettled_attempts.is_empty(),
            "no unsettled attempt"
        );
        assert!(
            evidence.tool_repairs.is_empty(),
            "no retained tool repair evidence"
        );
    }

    #[test]
    fn recovery_repair_keeps_external_evidence_for_nonterminal_attempt() {
        let a = attempt(0);
        let assistant_id = MessageId::new("assistant-1");
        let mut evidence = base_evidence();
        evidence.active = vec![rustx_types::message::types::MessageBlock::Assistant(
            rustx_types::message::types::AssistantMessageBlock {
                aborted: false,
                id: assistant_id.clone(),
                content: Vec::new(),
            },
        )];
        evidence.active_ids.insert(assistant_id.clone());
        fold_all(
            &mut evidence,
            &[
                started(a.clone()),
                envelope(
                    RuntimeEvent::AssistantMessageCommitted {
                        aborted: false,
                        message_id: assistant_id.clone(),
                    },
                    Some(a.clone()),
                ),
                tool_started(a.clone(), "call-1"),
                envelope(
                    RuntimeEvent::ToolMessageCommitted {
                        message_id: MessageId::new("assistant-1-recovered-tool-call-1"),
                        tool_call_id: ToolCallId::new("call-1"),
                    },
                    None,
                ),
            ],
        );
        assert_eq!(
            evidence.unsettled_attempts.len(),
            1,
            "attempt still non-terminal"
        );
        let entry = evidence
            .unsettled_attempts
            .get(&a)
            .expect("the attempt summary survives the canonical repair");
        assert!(
            entry.tools == ToolExternalSummary::UnknownIrreversible,
            "the summary still proves external execution started with an unknown outcome"
        );
        assert!(
            evidence.tool_repairs.is_empty(),
            "the canonical repair released the per-call repair evidence"
        );
    }

    #[test]
    fn a_resolved_request_never_returns_to_never_started() {
        let a = attempt(0);
        let request_id = request_identity(&a).request_id();
        let mut evidence = base_evidence();
        fold_all(
            &mut evidence,
            &[
                started(a.clone()),
                envelope(
                    RuntimeEvent::ModelRequestStarted {
                        owner: rustx_types::model::snapshot::ModelRequestOwner::Agent {
                            identity: rustx_types::model::snapshot::RequestIdentity {
                                attempt_id: a.clone(),
                                turn: rustx_types::runtime::identity::TurnId::new("1"),
                                retry_number: 0,
                            },
                        },
                        request_id: request_id.clone(),
                        model: "model-x".to_owned(),
                    },
                    Some(a.clone()),
                ),
                envelope(
                    RuntimeEvent::ModelRequestCompleted {
                        owner: rustx_types::model::snapshot::ModelRequestOwner::Agent {
                            identity: rustx_types::model::snapshot::RequestIdentity {
                                attempt_id: a.clone(),
                                turn: rustx_types::runtime::identity::TurnId::new("1"),
                                retry_number: 0,
                            },
                        },
                        request_id: request_id.clone(),
                        finish_reason: ModelFinishReason::Stop,
                        usage: None,
                        generation: None,
                    },
                    Some(a),
                ),
            ],
        );
        let attempt = evidence
            .unsettled_attempts
            .values()
            .next()
            .expect("the attempt is still unresolved");
        assert_eq!(
            attempt.request,
            ExternalRequestLifecycle::StartedOutcomeKnown {
                request_id: Some(request_id),
                outcome: RequestOutcome::Completed,
            }
        );
        assert_ne!(
            attempt.request,
            ExternalRequestLifecycle::NeverStarted,
            "resolved outcome is never 'never started'"
        );
    }

    #[test]
    fn a_long_settled_fold_retains_bounded_repair_evidence() {
        const CALLS: usize = 1000;
        let a = attempt(0);
        let mut evidence = base_evidence();
        let mut events = vec![started(a.clone())];
        for call in 0..CALLS {
            events.push(envelope(
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id: ToolCallId::new(format!("call-{call}")),
                    tool_id: ToolId::new("tool-a"),
                },
                Some(a.clone()),
            ));
            events.push(envelope(
                RuntimeEvent::ToolExecutionCompleted {
                    tool_call_id: ToolCallId::new(format!("call-{call}")),
                    tool_id: ToolId::new("tool-a"),
                    result: unknown_outcome_result(&ToolId::new("tool-a")).into(),
                },
                Some(a.clone()),
            ));
            events.push(envelope(
                RuntimeEvent::ToolMessageCommitted {
                    message_id: MessageId::new(format!("assistant-{call}-tool-{call}")),
                    tool_call_id: ToolCallId::new(format!("call-{call}")),
                },
                Some(a.clone()),
            ));
        }
        fold_all(&mut evidence, &events);
        assert_eq!(
            evidence.unsettled_attempts.len(),
            1,
            "1000 settled calls still leave exactly one bounded attempt summary"
        );
        assert!(
            evidence.tool_repairs.is_empty(),
            "1000 fully canonicalized calls retain zero detailed repair evidence"
        );
        let summary = &evidence
            .unsettled_attempts
            .get(&a)
            .expect("the attempt summary")
            .tools;
        assert!(
            summary == &ToolExternalSummary::AllOutcomesKnown,
            "the summary proves external tool work happened with all outcomes known"
        );
    }

    #[test]
    fn attempt_terminal_keeps_class_d_evidence_then_drops_it_on_repair() {
        let a = attempt(0);
        let mut evidence = base_evidence();
        fold_all(
            &mut evidence,
            &[
                started(a.clone()),
                tool_started(a.clone(), "call-1"),
                envelope(
                    RuntimeEvent::AttemptFailed {
                        attempt_id: a.clone(),
                        error: AttemptFailure::Runtime {
                            error: RuntimeError::Internal {
                                message: "batch commit failed".to_owned(),
                            },
                        },
                    },
                    Some(a.clone()),
                ),
            ],
        );
        assert!(
            evidence
                .tool_repairs
                .contains_key(&(a.clone(), ToolCallId::new("call-1"))),
            "a started call of a terminal attempt stays repairable (Class D)"
        );
        fold_all(
            &mut evidence,
            &[envelope(
                RuntimeEvent::ToolMessageCommitted {
                    message_id: MessageId::new("assistant-1-recovered-tool-call-1"),
                    tool_call_id: ToolCallId::new("call-1"),
                },
                Some(a.clone()),
            )],
        );
        assert!(
            evidence.tool_repairs.is_empty(),
            "resolved tool evidence of a settled attempt is dropped"
        );
    }

    fn user_message(id: &str, source: rustx_types::message::types::UserSource) -> MessageBlock {
        MessageBlock::User(rustx_types::message::types::UserMessageBlock {
            id: MessageId::new(id),
            content: vec![rustx_types::message::types::UserContentBlock::Text(
                rustx_types::message::content::TextBlock {
                    text: id.to_owned(),
                },
            )],
            source,
            kind: rustx_types::message::types::InboundKind::Message,
            timestamp: None,
        })
    }

    fn at(
        sequence: u64,
        event: RuntimeEvent,
        attempt_id: Option<AttemptId>,
    ) -> RuntimeEventEnvelope {
        let mut envelope = envelope(event, attempt_id);
        envelope.sequence = sequence;
        envelope.event_id = EventId::new(format!("evt-{sequence}"));
        envelope
    }

    fn primary_identity() -> rustx_types::model::snapshot::RequestIdentity {
        rustx_types::model::snapshot::RequestIdentity {
            attempt_id: attempt(1),
            turn: rustx_types::runtime::identity::TurnId::new("1"),
            retry_number: 0,
        }
    }

    fn primary_start(sequence: u64) -> RuntimeEventEnvelope {
        let identity = primary_identity();
        at(
            sequence,
            RuntimeEvent::ModelRequestStarted {
                owner: rustx_types::model::snapshot::ModelRequestOwner::Agent {
                    identity: identity.clone(),
                },
                request_id: identity.request_id(),
                model: "test".to_owned(),
            },
            Some(attempt(1)),
        )
    }

    fn materialize(
        frontier: &RecoveryFrontier,
        rows: &[RuntimeEventEnvelope],
        messages: &[MessageBlock],
    ) -> Result<RecoveryEvidence, RecoveryError> {
        RecoveryEvidence::from_frontier(
            conversation(),
            frontier.clone(),
            Vec::new(),
            std::collections::BTreeSet::new(),
            Vec::new(),
            Vec::new(),
            |sequence| {
                rows.iter()
                    .find(|row| row.sequence == sequence)
                    .cloned()
                    .ok_or_else(|| {
                        RecoveryError::Durable(format!("missing journal row {sequence}"))
                    })
            },
            |_| Ok(false),
            |message_id| {
                messages
                    .iter()
                    .find(|message| {
                        rustx_conversation::ledger::message_id_of(message) == *message_id
                    })
                    .cloned()
                    .ok_or_else(|| RecoveryError::Durable(format!("missing message {message_id}")))
            },
        )
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn reopen_keeps_settled_request_and_exact_unresolved_adoption_task() {
        use rustx_types::message::types::UserSource;
        let mut frontier = RecoveryFrontier::default();
        let started = primary_start(1);
        let completed = at(
            2,
            RuntimeEvent::AttemptCompleted {
                attempt_id: attempt(1),
                finish_reason: ModelFinishReason::Stop,
            },
            Some(attempt(1)),
        );
        frontier.fold(&conversation(), &started, None);
        frontier.fold(&conversation(), &completed, None);
        let delegated = user_message(
            "delegated-first",
            UserSource::Agent {
                agent_id: rustx_types::runtime::identity::AgentId::new("delegate"),
            },
        );
        let human = user_message("human-later", UserSource::Human);
        let notice = user_message("notice", UserSource::Runtime);
        let later_delegated = user_message(
            "delegated-later",
            UserSource::Agent {
                agent_id: rustx_types::runtime::identity::AgentId::new("other"),
            },
        );
        frontier
            .reduce_adoption_task(3, &[delegated.clone(), notice.clone()], |_| Ok(false))
            .unwrap();
        frontier
            .reduce_adoption_task(4, std::slice::from_ref(&notice), |_| Ok(false))
            .unwrap();
        frontier
            .reduce_adoption_task(5, std::slice::from_ref(&later_delegated), |_| Ok(false))
            .unwrap();
        assert_eq!(
            frontier
                .continuation_task
                .as_ref()
                .map(|task| task.message_id.as_str()),
            Some("delegated-first"),
            "a later delegated or notice-only batch must not replace the first delegated task"
        );
        let adopted = at(
            6,
            RuntimeEvent::InboundTurnAdopted {
                message_ids: vec![MessageId::new("notice"), MessageId::new("human-later")],
            },
            None,
        );
        frontier.fold(&conversation(), &adopted, None);
        frontier
            .reduce_adoption_task(6, &[notice.clone(), human.clone()], |_| Ok(false))
            .unwrap();
        assert_eq!(
            frontier.continuation_task.as_ref().map(|task| (
                task.message_id.as_str(),
                task.kind,
                task.source_sequence,
            )),
            Some(("human-later", super::frontier::TaskProvenanceKind::Human, 6)),
        );
        let rows = [started.clone(), completed, adopted];
        let messages = [human, notice];
        let restored = RecoveryFrontier::decode(&frontier.encode().unwrap()).unwrap();
        let evidence = materialize(&restored, &rows, &messages).unwrap();
        assert_eq!(
            evidence
                .latest_primary_request
                .as_ref()
                .map(RequestId::as_str),
            Some(primary_identity().request_id().as_str())
        );
        assert_eq!(
            evidence
                .continuation_task_message
                .as_ref()
                .map(MessageId::as_str),
            Some("human-later")
        );
        let mut outside = restored.clone();
        outside.latest_primary_request = Some(0);
        let error = materialize(&outside, &rows, &messages)
            .unwrap_err()
            .to_string();
        assert!(error.contains("outside the authenticated fold"), "{error}");
        let mut corrupted = restored.clone();
        corrupted.latest_primary_request = Some(2);
        let error = materialize(&corrupted, &rows, &messages)
            .unwrap_err()
            .to_string();
        assert!(error.contains("primary request pointer"), "{error}");
        let mut wrong_request_rows = rows.clone();
        if let RuntimeEvent::ModelRequestStarted { request_id, .. } =
            &mut wrong_request_rows[0].event
        {
            *request_id = RequestId::new("wrong");
        }
        let error = materialize(&restored, &wrong_request_rows, &messages)
            .unwrap_err()
            .to_string();
        assert!(error.contains("primary request pointer"), "{error}");
        let mut wrong_owner_rows = rows.clone();
        if let RuntimeEvent::ModelRequestStarted {
            owner: rustx_types::model::snapshot::ModelRequestOwner::Agent { identity },
            ..
        } = &mut wrong_owner_rows[0].event
        {
            identity.retry_number += 1;
        }
        let error = materialize(&restored, &wrong_owner_rows, &messages)
            .unwrap_err()
            .to_string();
        assert!(error.contains("primary request pointer"), "{error}");
        let mut consumed = restored.clone();
        consumed.unanswered_adopted_turn = None;
        let error = materialize(&consumed, &rows, &messages)
            .unwrap_err()
            .to_string();
        assert!(error.contains("unresolved obligation"), "{error}");
        let mut wrong_kind = restored;
        wrong_kind.continuation_task.as_mut().unwrap().kind =
            super::frontier::TaskProvenanceKind::Delegated;
        let error = materialize(&wrong_kind, &rows, &messages)
            .unwrap_err()
            .to_string();
        assert!(error.contains("provenance"), "{error}");
    }
}

//! The Pending Inbound Inbox domain of the native durable conversation store.
//!
//! This module owns the Pending Inbound and Goal vocabulary, the
//! [`InboxStore`] contract, the composition-time [`ConversationStoreBinding`],
//! and the narrow capabilities derived from the full store: the inbound
//! producer capability and the interaction audit capability. There is
//! deliberately no generic repository, queue, CRUD, or storage strategy trait:
//! the operations are the rustX semantic transitions a `PostgreSQL` backend
//! must reproduce exactly.

use crate::inbound::InboundSequence;
use chrono::{DateTime, Utc};
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::message::types::{
    InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_types::runtime::identity::{AttemptId, ConversationId, EventId, MessageId};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::{ConversationStore, ConversationStoreError, TranscriptCommitReceipt, TranscriptCursor};

/// Public input IDs are bounded ASCII tokens supplied by an app-server client.
#[must_use]
pub fn valid_public_input_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

/// A producer-supplied draft of one inbound item, before acceptance.
///
/// The producer supplies destination content/provenance/correlation and, for
/// producers that own their message identity (for example a background
/// execution terminal notification), an explicit [`MessageId`]. When the
/// producer owns no stable identity, the acceptance owner allocates a
/// deterministic message id from the allocated [`InboundSequence`].
#[derive(Debug, Clone)]
pub struct InboundDraft {
    /// The producer-supplied stable message identity, when the producer owns
    /// one. `None` means the acceptance owner allocates a deterministic id.
    pub message_id: Option<MessageId>,
    /// Provenance of the inbound work.
    pub source: UserSource,
    /// The producer intent, retained for idempotent correlation retries.
    pub kind: InboundKind,
    /// The bounded canonical content.
    pub content: Vec<UserContentBlock>,
    /// The persisted producer timestamp. Never fabricated by the owner.
    pub timestamp: DateTime<Utc>,
    /// Producer correlation/idempotency identity. When present, a retry with
    /// the same correlation returns the same acceptance exactly once.
    pub correlation: Option<String>,
}

/// Finite source evidence of one native pending transition, never canonical content.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingObservationReceipt {
    /// A shared native family owns publication at this final Journal member.
    /// The mailbox callback still runs for independent observers in owner order.
    pub native_release_sequence: Option<u64>,
    pub read_cut: super::reading::ConversationReadCut,
    pub total: u64,
    pub pending_through: u64,
    pub head: Vec<super::observation::PendingHeader>,
    pub followups: Vec<super::observation::PendingHeader>,
    pub followup_total: u64,
    pub selected: Option<super::observation::PendingHeader>,
    pub removed_sequence: Option<u64>,
    pub adopted_through: Option<u64>,
    pub adopted_count: Option<u64>,
}

/// One finite Goal installation and its exact native transaction evidence.
#[derive(Debug, Clone)]
pub struct GoalObservationReceipt {
    pub view: rustx_types::observation::goal::RuntimeClientGoalView,
    /// Missing derived evidence fences observation without refusing the Goal write.
    pub native: Option<std::sync::Arc<super::observation::NativeObservationBatch>>,
    pub pending: Option<std::sync::Arc<PendingObservationReceipt>>,
}

impl PartialEq for GoalObservationReceipt {
    fn eq(&self, other: &Self) -> bool {
        self.view == other.view
            && self.pending == other.pending
            && match (&self.native, &other.native) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    a.read_cut == b.read_cut
                        && a.journal_range == b.journal_range
                        && a.source_unavailable == b.source_unavailable
                }
                _ => false,
            }
    }
}

/// The committed result of one successful acceptance.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptedInbound {
    pub goal_observation: Option<std::sync::Arc<GoalObservationReceipt>>,
    pub pending_observation: Option<std::sync::Arc<PendingObservationReceipt>>,
    /// Native cut captured inside the acceptance transaction, before its commit.
    pub read_cut: super::reading::ConversationReadCut,
    /// The durable per-conversation inbound sequence allocated by the owner.
    pub sequence: InboundSequence,
    /// The stable message identity the item becomes canonical under.
    pub message_id: MessageId,
    /// The persisted canonical inbound message.
    pub message: UserMessageBlock,
    /// The durable transcript cursor when the message has already been
    /// adopted into the Ledger (on an idempotent retry); `None` while pending.
    pub transcript_cursor: Option<TranscriptCursor>,
    /// Whether this acceptance was an idempotent correlation retry of an
    /// already-committed acceptance (no new sequence was allocated).
    pub retried: bool,
}

/// Exact durable pending occurrence and compare-and-set revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PendingInboundRef {
    /// Durable sequence; never reused.
    pub sequence: InboundSequence,
    /// Expected native content revision.
    pub revision: u64,
}

/// One running-turn promotion of queued rows into steering.
///
/// `Row` is compare-and-set on one occurrence. `All` reclassifies every
/// eligible queued row through the observed sequence. Neither mints an identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PendingSteerScope {
    /// Reclassify one exact queued occurrence.
    Row { expected: PendingInboundRef },
    /// Reclassify eligible occurrences through the queue observed by the caller.
    All { through: InboundSequence },
}

/// Typed pending mutation disposition; uncertainty requires authoritative reread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum PendingMutationOutcome {
    /// Storage acknowledgement or post-commit readback failed; never replay.
    DurabilityUncertain,
    /// The transition committed; clients reread authority.
    Applied {
        #[serde(skip)]
        #[schemars(skip)]
        pending_observation: Option<std::sync::Arc<PendingObservationReceipt>>,
        /// Exact native mutation cut; never a later Store head.
        read_cut: super::reading::ConversationReadCut,
    },
    /// This occurrence was removed or adopted.
    NotPending,
    /// Another mutation replaced the expected version.
    Conflict,
    /// Content or provenance cannot be edited by this user control.
    InvalidItem,
}

/// Durable acceptance evidence for a caller-owned input correlation. Lookup
/// never replays a submission and remains valid after adoption or removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InboundAcceptance {
    pub message_id: MessageId,
    pub inbound_sequence: InboundSequence,
}

/// A committed peer submission. Steering may become a follow-up on closure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerReceipt {
    pub message_id: MessageId,
    pub inbound_sequence: InboundSequence,
    pub steering: bool,
}

/// Terminal text. The caller must minimize author metadata before disclosure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerAnswer {
    pub text: String,
    pub at: i64,
    pub author: Option<UserSource>,
    pub truncated: bool,
}

/// One accepted-but-not-yet-adopted durable pending item.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingInboundItem {
    pub delivery: Option<rustx_types::message::types::ProducerDelivery>,
    /// Monotonic compare-and-set content revision.
    pub revision: u64,
    /// The durable inbound sequence.
    pub sequence: InboundSequence,
    /// The stable message identity.
    pub message_id: MessageId,
    /// The persisted canonical inbound message.
    pub message: UserMessageBlock,
    /// The canonical transcript position, populated on adoption for visible input.
    pub transcript_cursor: Option<TranscriptCursor>,
    /// The producer correlation, when one was supplied.
    pub correlation: Option<String>,
}

impl PendingInboundItem {
    pub(crate) fn is_user_mutable(&self) -> bool {
        self.message.source == UserSource::Human
            && matches!(
                self.message.kind,
                InboundKind::Message | InboundKind::QueuedMessage
            )
            && self
                .correlation
                .as_deref()
                .is_none_or(|id| id.starts_with("app-server:"))
    }

    /// Whether a user can replace this pending item's body with plain text.
    #[must_use]
    pub fn can_edit_text(&self, text: &str) -> bool {
        self.is_user_mutable()
            && !text.trim().is_empty()
            && !self.message.content.is_empty()
            && self
                .message
                .content
                .iter()
                .all(|block| matches!(block, UserContentBlock::Text(_)))
    }
}

/// One finite watermark-bounded pending batch.
///
/// A batch is non-empty, its items are in model delivery order, and its
/// watermark equals the highest selected acceptance sequence. Items accepted
/// after the watermark belong to the next batch.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingBatch {
    /// The conversation the batch belongs to.
    pub conversation_id: ConversationId,
    /// The watermark: the highest selected inbound sequence.
    pub watermark: InboundSequence,
    /// The selected items in model delivery order.
    pub items: Vec<PendingInboundItem>,
}

impl PendingBatch {
    /// Select steering work or one independent followup, coalescing adjacent Job receipts.
    #[must_use]
    pub fn for_idle(self) -> Option<Self> {
        self.select(false)
    }

    /// Passive inputs may join a request already owned by a running attempt.
    #[must_use]
    pub fn for_step(self) -> Option<Self> {
        self.select(true)
    }

    fn select(mut self, active: bool) -> Option<Self> {
        select_lane(&mut self.items, active);
        self.watermark = self.items.iter().map(|item| item.sequence).max()?;
        Some(self)
    }
}

pub(crate) fn select_lane(
    items: &mut Vec<PendingInboundItem>,
    active: bool,
) -> Vec<(InboundSequence, String)> {
    let steering = items.iter().any(|item| {
        matches!(
            item.message.kind,
            InboundKind::Message | InboundKind::GoalContinuation(_)
        )
    });
    let head = items
        .iter()
        .find(|item| item.message.kind == InboundKind::QueuedMessage);
    if !active && !steering && head.is_none() {
        items.clear();
        return Vec::new();
    }
    let human = items.iter().any(|item| {
        item.message.kind == InboundKind::Message && item.message.source == UserSource::Human
    });
    let mut join_jobs = !active && (human || (!steering && head.is_some_and(is_job)));
    let first = head
        .filter(|_| !active && !steering)
        .map(|item| item.sequence);
    items.retain_mut(|item| {
        if item.message.kind != InboundKind::QueuedMessage {
            return true;
        }
        if join_jobs && is_job(item) {
            // The human owns this turn. Keep the producer trigger but show
            // these receipts as context instead of separate turn starters.
            if human {
                item.message.kind = InboundKind::Inject;
            }
            return true;
        }
        join_jobs = false;
        Some(item.sequence) == first
    });
    budget_job_output(items)
}

pub(crate) fn is_job(item: &PendingInboundItem) -> bool {
    item.message.source == UserSource::Runtime
        && item
            .correlation
            .as_deref()
            .is_some_and(|key| key.starts_with("background-terminal:"))
}

// Selection, request validation and transactional adoption all use this same
// projection. Reserve room for failure diagnostics without reordering messages.
fn budget_job_output(items: &mut [PendingInboundItem]) -> Vec<(InboundSequence, String)> {
    use rustx_types::message::types::ProducerTrigger;
    let mut remaining = 8192;
    let mut shortened = Vec::new();
    for urgent in [true, false] {
        for item in items.iter_mut().filter(|item| is_job(item)) {
            if item
                .delivery
                .as_ref()
                .is_some_and(|d| d.trigger == ProducerTrigger::Actionable)
                != urgent
            {
                continue;
            }
            let Some(UserContentBlock::Text(block)) = item.message.content.first_mut() else {
                continue;
            };
            let Some((id, _)) = block
                .text
                .strip_prefix("Job ")
                .and_then(|s| s.split_once(" (bash) settled: "))
            else {
                continue;
            };
            let Some((header, body)) = ["\nOutput:\n", "\nOutput tail (truncated):\n"]
                .into_iter()
                .filter_map(|marker| block.text.split_once(marker))
                .min_by_key(|(head, _)| head.len())
            else {
                continue;
            };
            if body.len() <= remaining {
                remaining -= body.len();
            } else {
                shortened.push((
                    item.sequence,
                    blake3::hash(block.text.as_bytes()).to_string(),
                ));
                block.text = if header.contains("\nRead with job_output(") {
                    header.to_owned()
                } else {
                    format!("{header}\nRead with job_output({{job_id:\"{id}\"}}).")
                };
            }
        }
    }
    shortened
}

/// The committed result of one adoption transaction.
///
/// `adoption` is present exactly when `items` is non-empty: an adoption that
/// consumed nothing commits no fact, so there is nothing to publish.
#[derive(Debug, Clone, PartialEq)]
pub struct AdoptedBatch {
    pub pending_observation: Option<std::sync::Arc<PendingObservationReceipt>>,
    pub canonical_receipts: Vec<TranscriptCommitReceipt>,
    /// Exact pending/adoption cut captured inside the atomic claim transaction.
    pub read_cut: super::reading::ConversationReadCut,
    /// The adopted items, in canonical delivery order.
    pub items: Vec<PendingInboundItem>,
    /// The committed `InboundTurnAdopted` fact, with its Journal sequence.
    pub adoption: Option<RuntimeEventEnvelope>,
}

#[cfg(test)]
pub(crate) mod adoption_time {
    use chrono::{DateTime, Utc};
    use std::cell::Cell;
    use std::marker::PhantomData;
    use std::rc::Rc;

    thread_local! {
        static FIXED: Cell<Option<DateTime<Utc>>> = const { Cell::new(None) };
    }

    #[must_use]
    pub(crate) struct Guard {
        previous: Option<DateTime<Utc>>,
        _thread: PhantomData<Rc<()>>,
    }

    pub(crate) fn scoped(at: DateTime<Utc>) -> Guard {
        Guard {
            previous: FIXED.with(|fixed| fixed.replace(Some(at))),
            _thread: PhantomData,
        }
    }

    pub(super) fn now() -> DateTime<Utc> {
        FIXED.with(Cell::get).unwrap_or_else(Utc::now)
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            FIXED.with(|fixed| fixed.set(self.previous));
        }
    }

    #[test]
    fn adoption_time_scope_restores_nested_unwind_and_does_not_cross_threads() {
        let first = DateTime::from_timestamp(1_786_104_000, 123_456_789).unwrap();
        let second = first + chrono::Duration::seconds(1);
        let outer = scoped(first);
        let other_thread = std::thread::spawn(|| FIXED.with(Cell::get));
        assert_eq!(other_thread.join().unwrap(), None);
        let unwound = std::panic::catch_unwind(|| {
            let _inner = scoped(second);
            assert_eq!(now(), second);
            panic!("fixture unwind");
        });
        assert!(unwound.is_err());
        assert_eq!(now(), first);
        drop(outer);
        assert_eq!(FIXED.with(Cell::get), None);
    }
}

/// Builds the [`RuntimeEvent::InboundTurnAdopted`] fact of one adoption.
///
/// The adoption transaction commits this fact with the canonical messages it
/// names, so the durable authority can never hold an adopted turn without the
/// obligation to answer it, nor an obligation naming messages it did not adopt.
#[must_use]
pub fn inbound_adoption_event(
    conversation_id: &ConversationId,
    attempt_id: Option<AttemptId>,
    message_ids: Vec<MessageId>,
) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(""),
        sequence: 0,
        conversation_id: conversation_id.clone(),
        attempt_id,
        turn_id: None,
        #[cfg(test)]
        timestamp: adoption_time::now(),
        #[cfg(not(test))]
        timestamp: Utc::now(),
        event: RuntimeEvent::InboundTurnAdopted { message_ids },
    }
}

/// The one composition-time binding of a conversation's durable authority.
///
/// A binding owns the full store handle and is the only
/// production composition object from which the narrow inbound capability is
/// derived. Keeping those handles together means a mailbox cannot be selected
/// independently from the full store used by the conversation runtime.
#[derive(Clone)]
pub struct ConversationStoreBinding {
    store: Arc<crate::sqlite::SqliteConversationStore>,
}

impl std::fmt::Debug for ConversationStoreBinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ConversationStoreBinding")
            .field(
                "conversation_id",
                ConversationStore::conversation_id(self.store.as_ref()),
            )
            .finish_non_exhaustive()
    }
}

impl ConversationStoreBinding {
    /// Binds one full durable authority for composition.
    #[must_use]
    pub fn new(store: Arc<crate::sqlite::SqliteConversationStore>) -> Self {
        Self { store }
    }

    /// The conversation identity enforced by the bound store.
    #[must_use]
    pub fn conversation_id(&self) -> &ConversationId {
        ConversationStore::conversation_id(self.store.as_ref())
    }

    /// Returns the full authority to the owning conversation runtime.
    #[must_use]
    pub fn full_store(&self) -> Arc<crate::sqlite::SqliteConversationStore> {
        Arc::clone(&self.store)
    }

    /// Derives the narrow producer capability from this same authority.
    #[must_use]
    pub fn inbound_capability(&self) -> Arc<dyn ConversationInboundCapability> {
        Arc::new(StoreInboundCapability {
            store: self.store.clone(),
        })
    }
}

fn commit_background_ownership_through(
    store: &(impl ConversationStore + ?Sized),
    ownership: crate::store::journal::BackgroundOwnership,
) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
    store.append_background_ownership(ownership)
}

fn accept_subagent_terminal_through(
    store: &(impl ConversationStore + ?Sized),
    draft: InboundDraft,
    event: RuntimeEventEnvelope,
) -> Result<(AcceptedInbound, RuntimeEventEnvelope), ConversationStoreError> {
    if !matches!(
        event.event,
        rustx_types::events::types::RuntimeEvent::SubagentTerminalPublished { .. }
    ) {
        return Err(ConversationStoreError::InvalidReference(
            "the subagent terminal transition requires a subagent terminal fact".to_owned(),
        ));
    }
    store.accept_subagent_terminal(draft, event)
}

fn commit_agent_activation_admission_through(
    store: &(impl ConversationStore + ?Sized),
    event: RuntimeEventEnvelope,
) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
    if !matches!(event.event, RuntimeEvent::AgentActivationAdmission { .. }) {
        return Err(ConversationStoreError::InvalidReference(
            "Agent admission capability commits only exact staging facts".into(),
        ));
    }
    store.append_event(event)
}

fn commit_subagent_ownership_through(
    store: &(impl ConversationStore + ?Sized),
    event: RuntimeEventEnvelope,
    authority: Option<&crate::store::journal::PrivateAgentAuthority>,
) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
    if !matches!(
        event.event,
        rustx_types::events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
    ) {
        return Err(ConversationStoreError::InvalidReference(
            "the subagent capability commits only a subagent ownership fact".to_owned(),
        ));
    }
    match authority {
        Some(authority) => store.append_agent_admission(event, authority),
        None => store.append_event(event),
    }
}

fn commit_subagent_physical_settlement_through(
    store: &(impl ConversationStore + ?Sized),
    event: RuntimeEventEnvelope,
) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
    if !matches!(
        event.event,
        rustx_types::events::types::RuntimeEvent::SubagentPhysicalSettlementProven { .. }
            | rustx_types::events::types::RuntimeEvent::AgentActivationAdmission {
                phase: rustx_types::events::types::AgentActivationAdmissionPhase::RolledBack {
                    physical_settlement_proven: true
                },
                ..
            }
    ) {
        return Err(ConversationStoreError::InvalidReference(
            "expected physical settlement proof".into(),
        ));
    }
    store.append_event(event)
}

fn commit_subagent_terminal_through(
    store: &(impl ConversationStore + ?Sized),
    event: RuntimeEventEnvelope,
) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
    let successful = matches!(
        &event.event,
        rustx_types::events::types::RuntimeEvent::SubagentTerminalSettled {
            state: rustx_types::events::types::SubagentTerminalState::Succeeded,
            ..
        }
    );
    if successful {
        return Err(ConversationStoreError::InvalidReference(
            "a successful Workflow terminal must commit its value with the native child terminal fact".to_owned(),
        ));
    }
    if !matches!(
        event.event,
        rustx_types::events::types::RuntimeEvent::SubagentTerminalSettled { .. }
    ) {
        return Err(ConversationStoreError::InvalidReference(
            "the subagent capability commits only a Workflow terminal-settlement fact".to_owned(),
        ));
    }
    store.commit_subagent_terminal(event)
}

fn commit_workflow_agent_terminal_through(
    store: &(impl ConversationStore + ?Sized),
    terminal: RuntimeEventEnvelope,
    output: RuntimeEventEnvelope,
) -> Result<(RuntimeEventEnvelope, RuntimeEventEnvelope), ConversationStoreError> {
    let valid_pair = matches!(
        (&terminal.event, &output.event),
        (
            rustx_types::events::types::RuntimeEvent::SubagentTerminalSettled {
                subagent_id: terminal_subagent,
                state: rustx_types::events::types::SubagentTerminalState::Succeeded,
                ..
            },
            rustx_types::events::types::RuntimeEvent::WorkflowAgentOutputCommitted {
                subagent_id: output_subagent,
                ..
            }
        ) if terminal_subagent == output_subagent
    );
    if !valid_pair {
        return Err(ConversationStoreError::InvalidReference(
            "the Workflow terminal transition requires one successful SubagentTerminalSettled and its matching WorkflowAgentOutputCommitted fact".to_owned(),
        ));
    }
    store.commit_workflow_agent_terminal(terminal, output)
}

fn commit_interaction_audit_through(
    store: &(impl ConversationStore + ?Sized),
    event: RuntimeEventEnvelope,
) -> Result<(RuntimeEventEnvelope, TranscriptCursor), ConversationStoreError> {
    if !matches!(
        event.event,
        rustx_types::events::types::RuntimeEvent::InteractionRequested { .. }
            | rustx_types::events::types::RuntimeEvent::InteractionSettled { .. }
    ) {
        return Err(ConversationStoreError::InvalidReference(
            "the interaction capability commits only interaction audit facts".to_owned(),
        ));
    }
    store.append_interaction_audit(event)
}

/// The narrow backend-independent audit capability of the native interaction
/// plane (Issue #109).
///
/// The `InteractionCoordinator`
/// owns a pending waiter, which is process-local workflow state, and a pair of
/// durable semantic facts, which are audit evidence. This capability is the
/// only durable authority it receives: no Ledger, no Surface, no Request
/// Snapshot, no publication plane, and no general Event Journal append.
///
/// ```text
/// commit_interaction_requested -> InteractionRequested  (before the prompt is released)
/// commit_interaction_settled   -> InteractionSettled    (before the waiter is released)
/// ```
///
/// Both are typed single-purpose transitions; every other payload is
/// rejected.
#[allow(clippy::missing_errors_doc)]
pub trait ConversationInteractionAudit: Send + Sync + 'static {
    /// The conversation this capability serves.
    fn conversation_id(&self) -> &ConversationId;

    /// Commits the durable requested fact of one interaction.
    ///
    /// The commit happens strictly **before** the prompt is released to a
    /// user-facing client, so no user can be asked without durable evidence
    /// that the interaction existed. The payload must be a
    /// [`RuntimeEvent::InteractionRequested`].
    fn commit_interaction_requested(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), ConversationStoreError>;

    /// Commits the durable settled fact of one interaction.
    ///
    /// The commit happens strictly **before** the semantic waiter is
    /// released, so an approval can never reach the tool-start frontier ahead
    /// of durable evidence that the approval existed. The payload must be a
    /// [`RuntimeEvent::InteractionSettled`].
    fn commit_interaction_settled(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), ConversationStoreError>;
}

/// The narrow backend-independent capability used by the Pending Inbound
/// Inbox and its process-local mailbox.
///
/// This capability deliberately exposes no Ledger, Surface, Request Snapshot,
/// or general Event Journal operation. Background/tool code receives this
/// interface only; the conversation execution plane receives the full
/// [`ConversationStore`] separately.
///
/// Nine — and only nine — Event Journal facts are reachable here, all
/// because they are inseparable from a detached execution's own durable
/// ownership:
///
/// ```text
/// commit_background_ownership  -> BackgroundExecutionCommitted   (background start commit)
/// commit_subagent_ownership    -> SubagentOwnershipCommitted     (subagent start commit)
/// accept_inbound_with_event    -> BackgroundTerminalPublished    (background terminal commit)
/// accept_subagent_terminal     -> SubagentTerminalPublished      (the one normal subagent
///                                  terminal authority, Issue #192)
/// commit_subagent_terminal     -> SubagentTerminalSettled        (Workflow terminal commit)
/// commit_workflow_agent_terminal -> SubagentTerminalSettled + WorkflowAgentOutputCommitted
///                                  (successful Workflow terminal commit)
/// ```
///
/// Each is a typed single-purpose transition, never a generic event append.
#[allow(clippy::missing_errors_doc)]
pub trait ConversationInboundCapability: Send + Sync + 'static {
    /// The conversation this capability serves.
    fn conversation_id(&self) -> &ConversationId;

    fn lookup_inbound(
        &self,
        correlation: &str,
    ) -> Result<Option<InboundAcceptance>, ConversationStoreError>;

    /// Accepts one inbound item durably.
    fn accept_inbound(
        &self,
        draft: InboundDraft,
    ) -> Result<AcceptedInbound, ConversationStoreError>;

    fn agent_answer(
        &self,
        activation: &rustx_types::runtime::identity::SubagentId,
    ) -> Result<Option<crate::wait::AgentAnswer>, ConversationStoreError>;

    fn published_job(
        &self,
        job: rustx_types::runtime::identity::JobId,
        agent: &rustx_types::runtime::identity::AgentId,
    ) -> Result<Option<rustx_types::tools::background::JobOutput>, ConversationStoreError>;

    /// Commits a background fact and returns its inbound item unless the Job is silent.
    ///
    /// This transition owns exactly the detached background terminal domain
    /// (Issue #192): a [`RuntimeEvent::SubagentTerminalPublished`]
    /// payload is rejected — every normal subagent terminal fact commits
    /// through [`ConversationInboundCapability::accept_subagent_terminal`],
    /// the one semantic durable authority for that domain.
    fn accept_inbound_with_event(
        &self,
        draft: InboundDraft,
        event: RuntimeEventEnvelope,
        output: Option<rustx_types::tools::background::JobOutput>,
    ) -> Result<(Option<AcceptedInbound>, RuntimeEventEnvelope), ConversationStoreError>;

    /// Commits the correlated terminal report and its ownership-validated fact atomically.
    fn accept_subagent_terminal(
        &self,
        draft: InboundDraft,
        event: RuntimeEventEnvelope,
    ) -> Result<(AcceptedInbound, RuntimeEventEnvelope), ConversationStoreError>;

    /// Commits the durable background-ownership fact of one detached
    /// execution (Issue #12, M9a).
    ///
    /// The commit happens strictly **before** the detached runner's start
    /// gate is released, so no external background side effect can begin
    /// without durable evidence of the owning `ToolExecutionId`. The store
    /// allocates the Session-wide Job handle in the same transaction and
    /// builds the [`RuntimeEvent::BackgroundExecutionCommitted`] payload for
    /// it; every other payload is rejected.
    fn commit_background_ownership(
        &self,
        ownership: crate::store::journal::BackgroundOwnership,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError>;

    /// Commits only a durable precommit Agent activation staging fact.
    /// Reservation precedes physical staging; rollback records containment.
    fn commit_agent_activation_admission(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError>;

    /// Commits child ownership before delegation can begin semantic work.
    /// The payload must be `SubagentOwnershipCommitted`; initial native
    /// Agent admission also atomically captures private frozen authority.
    fn commit_subagent_ownership(
        &self,
        event: RuntimeEventEnvelope,
        authority: Option<&crate::store::journal::PrivateAgentAuthority>,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError>;

    /// Commits the durable terminal-settlement fact of a Workflow-owned
    /// child without creating a parent inbound notification. The payload
    /// must be a [`RuntimeEvent::SubagentTerminalSettled`].
    fn commit_subagent_terminal(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError>;

    /// Commits only a recovery owner's physical containment proof.
    fn commit_subagent_physical_settlement(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError>;

    /// Commits a successful Workflow Agent's structured value together with
    /// its native child terminal fact in one durable transaction. The payload
    /// pair is validated as a single typed transition; no parent inbound
    /// notification is created.
    fn commit_workflow_agent_terminal(
        &self,
        terminal: RuntimeEventEnvelope,
        output: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, RuntimeEventEnvelope), ConversationStoreError>;

    /// Selects a finite pending batch without consuming it.
    fn select_pending_batch(&self) -> Result<Option<PendingBatch>, ConversationStoreError>;

    /// Adopts the selected pending watermark atomically, together with the
    /// durable answer obligation of the adopted turn.
    ///
    /// The committed adoption fact travels back with the adopted items so
    /// its owner can publish it with its exact Journal sequence. Trace
    /// projects that fact as the ledger's User record, and the observation
    /// queue holds every Trace-affecting receipt until its owner publishes
    /// it; returning the envelope is what lets that publication happen.
    fn adopt_pending_batch(
        &self,
        watermark: InboundSequence,
        attempt_id: Option<AttemptId>,
    ) -> Result<AdoptedBatch, ConversationStoreError>;

    /// Edits exactly one pending text item using native compare-and-set.
    fn edit_pending(
        &self,
        expected: &PendingInboundRef,
        text: &str,
        submission_key: Option<&str>,
    ) -> Result<PendingMutationOutcome, ConversationStoreError>;
    fn consume_job(
        &self,
        job: rustx_types::runtime::identity::JobId,
    ) -> Result<PendingMutationOutcome, ConversationStoreError>;
    /// Removes exactly one pending occurrence without cancelling execution.
    fn remove_pending(
        &self,
        expected: &PendingInboundRef,
    ) -> Result<PendingMutationOutcome, ConversationStoreError>;
    /// Reclassifies queued rows into current-attempt steering without new identities.
    fn steer_pending(
        &self,
        scope: &PendingSteerScope,
    ) -> Result<PendingMutationOutcome, ConversationStoreError>;

    /// Reads all committed pending rows in sequence order for repair/bootstrap.
    fn load_pending(&self) -> Result<Vec<PendingInboundItem>, ConversationStoreError>;
}

impl<T: ConversationStore + ?Sized> ConversationInboundCapability for T {
    fn conversation_id(&self) -> &ConversationId {
        ConversationStore::conversation_id(self)
    }

    fn lookup_inbound(
        &self,
        correlation: &str,
    ) -> Result<Option<InboundAcceptance>, ConversationStoreError> {
        InboxStore::lookup_inbound(self, correlation)
    }

    fn accept_inbound(
        &self,
        draft: InboundDraft,
    ) -> Result<AcceptedInbound, ConversationStoreError> {
        InboxStore::accept_inbound(self, draft)
    }

    fn accept_inbound_with_event(
        &self,
        draft: InboundDraft,
        event: RuntimeEventEnvelope,
        output: Option<rustx_types::tools::background::JobOutput>,
    ) -> Result<(Option<AcceptedInbound>, RuntimeEventEnvelope), ConversationStoreError> {
        InboxStore::accept_inbound_with_event(self, draft, event, output)
    }

    fn agent_answer(
        &self,
        activation: &rustx_types::runtime::identity::SubagentId,
    ) -> Result<Option<crate::wait::AgentAnswer>, ConversationStoreError> {
        crate::wait::NativeWaitStore::agent_answer(self, activation)
    }

    fn published_job(
        &self,
        job: rustx_types::runtime::identity::JobId,
        agent: &rustx_types::runtime::identity::AgentId,
    ) -> Result<Option<rustx_types::tools::background::JobOutput>, ConversationStoreError> {
        crate::wait::NativeWaitStore::published_job(self, job, agent)
    }

    fn accept_subagent_terminal(
        &self,
        draft: InboundDraft,
        event: RuntimeEventEnvelope,
    ) -> Result<(AcceptedInbound, RuntimeEventEnvelope), ConversationStoreError> {
        InboxStore::accept_subagent_terminal(self, draft, event)
    }

    fn commit_background_ownership(
        &self,
        ownership: crate::store::journal::BackgroundOwnership,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
        commit_background_ownership_through(self, ownership)
    }

    fn commit_agent_activation_admission(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
        commit_agent_activation_admission_through(self, event)
    }

    fn commit_subagent_ownership(
        &self,
        event: RuntimeEventEnvelope,
        authority: Option<&crate::store::journal::PrivateAgentAuthority>,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
        commit_subagent_ownership_through(self, event, authority)
    }

    fn commit_subagent_terminal(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
        commit_subagent_terminal_through(self, event)
    }

    fn commit_subagent_physical_settlement(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
        commit_subagent_physical_settlement_through(self, event)
    }

    fn commit_workflow_agent_terminal(
        &self,
        terminal: RuntimeEventEnvelope,
        output: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, RuntimeEventEnvelope), ConversationStoreError> {
        commit_workflow_agent_terminal_through(self, terminal, output)
    }

    fn select_pending_batch(&self) -> Result<Option<PendingBatch>, ConversationStoreError> {
        InboxStore::select_pending_batch(self)
    }

    fn adopt_pending_batch(
        &self,
        watermark: InboundSequence,
        attempt_id: Option<AttemptId>,
    ) -> Result<AdoptedBatch, ConversationStoreError> {
        InboxStore::adopt_pending_batch(self, watermark, attempt_id)
    }

    fn edit_pending(
        &self,
        expected: &PendingInboundRef,
        text: &str,
        submission_key: Option<&str>,
    ) -> Result<PendingMutationOutcome, ConversationStoreError> {
        InboxStore::edit_pending_correlated(self, expected, text, submission_key)
    }
    fn consume_job(
        &self,
        job: rustx_types::runtime::identity::JobId,
    ) -> Result<PendingMutationOutcome, ConversationStoreError> {
        InboxStore::consume_job(self, job)
    }
    fn remove_pending(
        &self,
        expected: &PendingInboundRef,
    ) -> Result<PendingMutationOutcome, ConversationStoreError> {
        InboxStore::remove_pending(self, expected)
    }
    fn steer_pending(
        &self,
        scope: &PendingSteerScope,
    ) -> Result<PendingMutationOutcome, ConversationStoreError> {
        InboxStore::steer_pending(self, scope)
    }

    fn load_pending(&self) -> Result<Vec<PendingInboundItem>, ConversationStoreError> {
        InboxStore::load_pending(self)
    }
}

impl<T: ConversationStore + ?Sized> ConversationInteractionAudit for T {
    fn conversation_id(&self) -> &ConversationId {
        ConversationStore::conversation_id(self)
    }

    fn commit_interaction_requested(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), ConversationStoreError> {
        if !matches!(
            event.event,
            rustx_types::events::types::RuntimeEvent::InteractionRequested { .. }
        ) {
            return Err(ConversationStoreError::InvalidReference(
                "the interaction capability commits a requested fact only".to_owned(),
            ));
        }
        commit_interaction_audit_through(self, event)
    }

    fn commit_interaction_settled(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), ConversationStoreError> {
        if !matches!(
            event.event,
            rustx_types::events::types::RuntimeEvent::InteractionSettled { .. }
        ) {
            return Err(ConversationStoreError::InvalidReference(
                "the interaction capability commits a settled fact only".to_owned(),
            ));
        }
        commit_interaction_audit_through(self, event)
    }
}

/// Erases the full store behind the narrow interaction audit capability.
///
/// The wrapper carries the same store handle; it creates no second durable
/// authority. A `dyn ConversationStore` cannot be re-coerced to another trait
/// object directly, so this is the one place the narrowing happens.
#[must_use]
pub fn interaction_audit_capability(
    store: Arc<dyn ConversationStore>,
) -> Arc<dyn ConversationInteractionAudit> {
    Arc::new(StoreInteractionAudit { store })
}

struct StoreInteractionAudit {
    store: Arc<dyn ConversationStore>,
}

impl ConversationInteractionAudit for StoreInteractionAudit {
    fn conversation_id(&self) -> &ConversationId {
        self.store.conversation_id()
    }

    fn commit_interaction_requested(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), ConversationStoreError> {
        self.store.commit_interaction_requested(event)
    }

    fn commit_interaction_settled(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), ConversationStoreError> {
        self.store.commit_interaction_settled(event)
    }
}

struct StoreInboundCapability {
    store: Arc<dyn ConversationStore>,
}

impl ConversationInboundCapability for StoreInboundCapability {
    fn conversation_id(&self) -> &ConversationId {
        self.store.conversation_id()
    }

    fn lookup_inbound(
        &self,
        correlation: &str,
    ) -> Result<Option<InboundAcceptance>, ConversationStoreError> {
        self.store.lookup_inbound(correlation)
    }

    fn accept_inbound(
        &self,
        draft: InboundDraft,
    ) -> Result<AcceptedInbound, ConversationStoreError> {
        self.store.accept_inbound(draft)
    }

    fn accept_inbound_with_event(
        &self,
        draft: InboundDraft,
        event: RuntimeEventEnvelope,
        output: Option<rustx_types::tools::background::JobOutput>,
    ) -> Result<(Option<AcceptedInbound>, RuntimeEventEnvelope), ConversationStoreError> {
        self.store.accept_inbound_with_event(draft, event, output)
    }

    fn agent_answer(
        &self,
        activation: &rustx_types::runtime::identity::SubagentId,
    ) -> Result<Option<crate::wait::AgentAnswer>, ConversationStoreError> {
        self.store.agent_answer(activation)
    }

    fn published_job(
        &self,
        job: rustx_types::runtime::identity::JobId,
        agent: &rustx_types::runtime::identity::AgentId,
    ) -> Result<Option<rustx_types::tools::background::JobOutput>, ConversationStoreError> {
        self.store.published_job(job, agent)
    }

    fn accept_subagent_terminal(
        &self,
        draft: InboundDraft,
        event: RuntimeEventEnvelope,
    ) -> Result<(AcceptedInbound, RuntimeEventEnvelope), ConversationStoreError> {
        accept_subagent_terminal_through(self.store.as_ref(), draft, event)
    }

    fn commit_background_ownership(
        &self,
        ownership: crate::store::journal::BackgroundOwnership,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
        commit_background_ownership_through(self.store.as_ref(), ownership)
    }

    fn commit_agent_activation_admission(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
        commit_agent_activation_admission_through(self.store.as_ref(), event)
    }

    fn commit_subagent_ownership(
        &self,
        event: RuntimeEventEnvelope,
        authority: Option<&crate::store::journal::PrivateAgentAuthority>,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
        commit_subagent_ownership_through(self.store.as_ref(), event, authority)
    }

    fn commit_subagent_terminal(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
        commit_subagent_terminal_through(self.store.as_ref(), event)
    }

    fn commit_subagent_physical_settlement(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
        commit_subagent_physical_settlement_through(self.store.as_ref(), event)
    }

    fn commit_workflow_agent_terminal(
        &self,
        terminal: RuntimeEventEnvelope,
        output: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, RuntimeEventEnvelope), ConversationStoreError> {
        commit_workflow_agent_terminal_through(self.store.as_ref(), terminal, output)
    }

    fn select_pending_batch(&self) -> Result<Option<PendingBatch>, ConversationStoreError> {
        self.store.select_pending_batch()
    }

    fn adopt_pending_batch(
        &self,
        watermark: InboundSequence,
        attempt_id: Option<AttemptId>,
    ) -> Result<AdoptedBatch, ConversationStoreError> {
        self.store.adopt_pending_batch(watermark, attempt_id)
    }

    fn edit_pending(
        &self,
        expected: &PendingInboundRef,
        text: &str,
        submission_key: Option<&str>,
    ) -> Result<PendingMutationOutcome, ConversationStoreError> {
        self.store
            .edit_pending_correlated(expected, text, submission_key)
    }
    fn consume_job(
        &self,
        job: rustx_types::runtime::identity::JobId,
    ) -> Result<PendingMutationOutcome, ConversationStoreError> {
        self.store.consume_job(job)
    }
    fn remove_pending(
        &self,
        expected: &PendingInboundRef,
    ) -> Result<PendingMutationOutcome, ConversationStoreError> {
        self.store.remove_pending(expected)
    }
    fn steer_pending(
        &self,
        scope: &PendingSteerScope,
    ) -> Result<PendingMutationOutcome, ConversationStoreError> {
        self.store.steer_pending(scope)
    }

    fn load_pending(&self) -> Result<Vec<PendingInboundItem>, ConversationStoreError> {
        self.store.load_pending()
    }
}

/// Convenience: the canonical [`MessageBlock`] for one accepted item.
#[must_use]
pub fn canonical_block(message: &UserMessageBlock) -> MessageBlock {
    let mut message = message.clone();
    if matches!(
        message.kind,
        InboundKind::QueuedMessage | InboundKind::Inject | InboundKind::RequiredResult
    ) {
        message.kind = InboundKind::Message;
    }
    MessageBlock::User(message)
}

/// The pending adoption and journal events produced by a new attempt start.
pub type AttemptStart = (AdoptedBatch, [RuntimeEventEnvelope; 2]);

/// The Pending Inbound Inbox and Goal domain of the conversation Store.
///
/// Implementations must hold the following invariants:
///
/// - [`InboxStore::accept_inbound`] is the acceptance linearization point:
///   sequence allocation, pending persistence, and correlation state commit
///   in one transaction. No success is reported before the commit, and a
///   failed acceptance exposes no sequence, no pending record, and no
///   correlation.
/// - [`InboxStore::select_pending_batch`] is non-destructive: it returns a
///   finite watermark snapshot without removing any pending record.
/// - [`InboxStore::adopt_pending_batch`] is the canonical-adoption
///   linearization point: it appends the selected messages to the durable
///   canonical ledger and removes their pending records in one transaction,
///   so a crash can never observe a pending record whose canonical message is
///   absent, nor a canonical message that remains independently re-adoptable.
/// - [`InboxStore::has_accepted_inbound`] is monotonic: the durable
///   acceptance watermark advances inside the acceptance commit and no later
///   transition — adoption included — ever rewinds it, so once user work has
///   been durably accepted the answer stays `true` forever.
#[allow(clippy::missing_errors_doc)]
pub trait InboxStore: Send + Sync + 'static {
    /// Recover pending obligations before a new runtime starts accepting work.
    fn reconcile_inbound(&self) -> Result<(), ConversationStoreError>;

    fn accept_peer(
        &self,
        draft: InboundDraft,
        expected: Option<AttemptId>,
    ) -> Result<AcceptedInbound, ConversationStoreError>;
    fn lookup_peer(&self, key: &str) -> Result<Option<PeerReceipt>, ConversationStoreError>;
    /// Durable work outstanding even if there is no resident coordinator.
    fn peer_working(&self) -> Result<bool, ConversationStoreError>;
    fn peer_answers(
        &self,
        entries: usize,
        byte_limit: usize,
    ) -> Result<Vec<PeerAnswer>, ConversationStoreError>;
    fn revoke_peer(
        &self,
        expected: &PendingInboundRef,
    ) -> Result<PendingMutationOutcome, ConversationStoreError>;

    /// Trusted Board admission. A retry never starts an attempt, even if still queued.
    fn accept_fleet(
        &self,
        draft: InboundDraft,
        attempt_id: Option<AttemptId>,
    ) -> Result<(AcceptedInbound, Option<AttemptStart>), ConversationStoreError>;
    fn lookup_fleet(
        &self,
        key: &str,
        text: &str,
    ) -> Result<Option<InboundAcceptance>, ConversationStoreError>;
    fn verified_fleet(&self, message_id: &MessageId) -> Result<bool, ConversationStoreError>;
    fn verified_pending_fleet(
        &self,
        message_id: &MessageId,
    ) -> Result<bool, ConversationStoreError>;

    /// Starts immediately unless passive input requires request-time adoption.
    /// Already-adopted retries return their receipt without a new transition.
    fn accept_and_start_attempt(
        &self,
        draft: InboundDraft,
        attempt_id: rustx_types::runtime::identity::AttemptId,
    ) -> Result<(AcceptedInbound, Option<AttemptStart>), ConversationStoreError>;
    /// Current Goal state, independent of history and Event Journal.
    fn load_goal(&self) -> Result<Option<rustx_types::goal::GoalSnapshot>, ConversationStoreError>;
    /// One authoritative Goal mutation, validated and revisioned atomically.
    /// Rejections and successful no-ops have no observation receipt.
    fn write_goal(
        &self,
        write: rustx_types::goal_lifecycle::GoalWrite,
    ) -> Result<
        (
            rustx_types::goal_lifecycle::GoalResult,
            Option<std::sync::Arc<GoalObservationReceipt>>,
        ),
        ConversationStoreError,
    >;
    /// Atomically CAS Goal accounting and accept ordinary pending inbound.
    /// Pending inbound or stale state wins without consuming a round.
    fn accept_goal_round(
        &self,
        expected: &rustx_types::goal::GoalRef,
        draft: InboundDraft,
    ) -> Result<Option<AcceptedInbound>, ConversationStoreError>;
    fn lookup_inbound(
        &self,
        correlation: &str,
    ) -> Result<Option<InboundAcceptance>, ConversationStoreError>;

    /// Accepts one inbound item durably.
    ///
    /// # Errors
    ///
    /// Returns [`ConversationStoreError::EmptyContent`] for empty content,
    /// [`ConversationStoreError::SequenceExhausted`] when the sequence domain is
    /// exhausted, [`ConversationStoreError::DuplicateMessageId`] when a
    /// producer-supplied identity collides, and
    /// [`ConversationStoreError::Storage`] on a backend failure.
    fn accept_inbound(
        &self,
        draft: InboundDraft,
    ) -> Result<AcceptedInbound, ConversationStoreError>;
    /// Atomically accepts one inbound notification and the execution fact
    /// that grants it durable publication ownership. This specialized
    /// transition is used by detached background terminal settlement; the
    /// Event Journal fact references the accepted `MessageId` and is committed
    /// in the same transaction as the inbound row. Silent successes retain the
    /// correlated receipt without a pending delivery. It owns no other
    /// domain (Issue #192): a `SubagentTerminalPublished` payload is
    /// rejected, because every normal subagent terminal fact commits
    /// through [`InboxStore::accept_subagent_terminal`] — the one
    /// semantic durable authority for that domain.
    fn accept_inbound_with_event(
        &self,
        draft: InboundDraft,
        event: RuntimeEventEnvelope,
        output: Option<rustx_types::tools::background::JobOutput>,
    ) -> Result<(Option<AcceptedInbound>, RuntimeEventEnvelope), ConversationStoreError>;
    /// Commits the correlated terminal report and its ownership-validated fact atomically.
    fn accept_subagent_terminal(
        &self,
        draft: InboundDraft,
        event: RuntimeEventEnvelope,
    ) -> Result<(AcceptedInbound, RuntimeEventEnvelope), ConversationStoreError>;
    /// Selects the currently pending items as one finite watermark-bounded
    /// batch, without consuming them.
    ///
    /// # Errors
    ///
    /// Returns [`ConversationStoreError::Storage`] on a backend read failure.
    fn select_pending_batch(&self) -> Result<Option<PendingBatch>, ConversationStoreError>;
    /// Atomically claims current pending rows through the selected watermark.
    /// The transaction constructs the answer obligation from those exact rows,
    /// appends them to Ledger/Surface, removes pending entries, and returns the
    /// committed receipt. Selection supplies only an upper bound: its payload
    /// must never be installed or published. An empty receipt commits no event.
    ///
    /// # Errors
    /// Returns a storage failure if the atomic claim cannot commit.
    fn adopt_pending_batch(
        &self,
        watermark: InboundSequence,
        attempt_id: Option<AttemptId>,
    ) -> Result<AdoptedBatch, ConversationStoreError>;
    /// Edits exactly one pending text item using native compare-and-set.
    fn edit_pending(
        &self,
        expected: &PendingInboundRef,
        text: &str,
    ) -> Result<PendingMutationOutcome, ConversationStoreError> {
        self.edit_pending_correlated(expected, text, None)
    }
    /// Applies the edit and consumes any matching hook approval in the same transaction.
    fn edit_pending_correlated(
        &self,
        expected: &PendingInboundRef,
        text: &str,
        submission_key: Option<&str>,
    ) -> Result<PendingMutationOutcome, ConversationStoreError>;
    fn consume_job(
        &self,
        job: rustx_types::runtime::identity::JobId,
    ) -> Result<PendingMutationOutcome, ConversationStoreError>;
    /// Removes exactly one pending occurrence without cancelling execution.
    fn remove_pending(
        &self,
        expected: &PendingInboundRef,
    ) -> Result<PendingMutationOutcome, ConversationStoreError>;
    /// Reclassifies queued rows into current-attempt steering without new identities.
    fn steer_pending(
        &self,
        scope: &PendingSteerScope,
    ) -> Result<PendingMutationOutcome, ConversationStoreError>;
    /// Reads all committed pending rows in sequence order for repair/bootstrap.
    fn load_pending(&self) -> Result<Vec<PendingInboundItem>, ConversationStoreError>;
    /// Whether this conversation has ever committed one durable inbound
    /// acceptance.
    ///
    /// This is the monotonic usage fact Session lifecycle classification is
    /// built on. The acceptance transaction advances the durable inbound
    /// sequence watermark in the same commit as the pending record, and
    /// nothing ever rewinds it: adoption moves the accepted work from Pending
    /// Inbound into the canonical Ledger without touching the watermark, and
    /// lineage seeding writes canonical/Surface history without any
    /// acceptance at all. One atomic read therefore answers "has user work
    /// been durably accepted here" directly, instead of combining two
    /// independently changing projections (current Surface, current Pending
    /// Inbox) whose interleaved reads could assemble a state that never
    /// existed. A conversation with a pending prompt and the same
    /// conversation one adoption later both answer `true`; once `true`, the
    /// answer never becomes `false` again.
    ///
    /// # Errors
    ///
    /// Returns [`ConversationStoreError::Storage`] on a backend read failure.
    fn has_accepted_inbound(&self) -> Result<bool, ConversationStoreError>;
}

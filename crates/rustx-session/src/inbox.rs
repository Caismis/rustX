//! Pending input, goal admission, and producer capabilities.

use crate::inbound::InboundSequence;
use chrono::{DateTime, Utc};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, ConversationId, EventId, MessageId};
use rustx_transcript::message::types::{
    InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use serde::{Deserialize, Serialize};

use {
    crate::{StoreError, TranscriptCommitReceipt},
    rustx_transcript::durable::canonical::TranscriptCursor,
};

/// Public input IDs are bounded ASCII tokens supplied by an app-server client.
#[must_use]
pub fn valid_public_input_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

/// The same public key identifies hook authorization, acceptance and a lost reply.
#[must_use]
pub fn input_correlation(id: &str) -> Option<String> {
    valid_public_input_id(id).then(|| format!("app-server:{id}"))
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
    pub view: rustx_observation::goal::ViewGoal,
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
    pub delivery: Option<rustx_transcript::message::types::ProducerDelivery>,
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

/// Only the typed runtime trigger identifies an autonomous round. The
/// admission transaction increments its revision before publishing the input.
#[must_use]
pub fn admitted_goal(items: &[PendingInboundItem]) -> Option<rustx_transcript::goal::GoalRef> {
    items.iter().find_map(|item| {
        let InboundKind::GoalContinuation(reference) = &item.message.kind else {
            return None;
        };
        let mut goal = reference.clone();
        goal.revision = goal
            .revision
            .checked_add(1)
            .expect("admitted goal revision");
        Some(goal)
    })
}

impl PendingBatch {
    /// Native producers retain their pending row until the consuming request commits.
    #[must_use]
    pub fn requires_request_commit(&self) -> bool {
        self.items.iter().any(|item| {
            item.delivery.is_some()
                || matches!(
                    item.message.source,
                    rustx_transcript::message::types::UserSource::Session { .. }
                )
        })
    }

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

fn budget_job_output(items: &mut [PendingInboundItem]) -> Vec<(InboundSequence, String)> {
    use rustx_transcript::message::types::ProducerTrigger;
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
    /// The adopted items, in canonical delivery order.
    pub items: Vec<PendingInboundItem>,
    /// The committed `InboundTurnAdopted` fact, with its Journal sequence.
    pub adoption: Option<RuntimeEventEnvelope>,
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

fn commit_interaction_audit_through(
    store: &crate::Session,
    event: RuntimeEventEnvelope,
) -> Result<(RuntimeEventEnvelope, TranscriptCursor), StoreError> {
    if !matches!(
        event.event,
        rustx_events::types::RuntimeEvent::InteractionRequested { .. }
            | rustx_events::types::RuntimeEvent::InteractionSettled { .. }
    ) {
        return Err(StoreError::InvalidReference(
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
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), StoreError>;

    /// Commits the durable settled fact of one interaction.
    ///
    /// The commit happens strictly **before** the semantic waiter is
    /// released, so an approval can never reach the tool-start frontier ahead
    /// of durable evidence that the approval existed. The payload must be a
    /// [`RuntimeEvent::InteractionSettled`].
    fn commit_interaction_settled(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), StoreError>;
}

#[allow(clippy::missing_errors_doc)]
impl crate::Session {
    pub fn commit_agent_activation_admission(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        if !matches!(event.event, RuntimeEvent::AgentActivationAdmission { .. }) {
            return Err(StoreError::InvalidReference(
                "Agent admission capability commits only exact staging facts".into(),
            ));
        }
        self.commit_fact(event, None)
    }

    pub fn commit_subagent_ownership(
        &self,
        event: RuntimeEventEnvelope,
        authority: Option<&crate::journal::PrivateAgentAuthority>,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        if !matches!(
            event.event,
            rustx_events::types::RuntimeEvent::SubagentOwnershipCommitted { .. }
        ) {
            return Err(StoreError::InvalidReference(
                "the subagent capability commits only a subagent ownership fact".to_owned(),
            ));
        }
        self.commit_fact(event, authority)
    }

    pub fn commit_subagent_physical_settlement(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        if !matches!(
            event.event,
            rustx_events::types::RuntimeEvent::SubagentPhysicalSettlementProven { .. }
                | rustx_events::types::RuntimeEvent::AgentActivationAdmission {
                    phase: rustx_events::types::AgentActivationAdmissionPhase::RolledBack {
                        physical_settlement_proven: true
                    },
                    ..
                }
        ) {
            return Err(StoreError::InvalidReference(
                "expected physical settlement proof".into(),
            ));
        }
        self.commit_fact(event, None)
    }
}

impl ConversationInteractionAudit for crate::Session {
    fn conversation_id(&self) -> &ConversationId {
        crate::SessionReader::conversation_id(self)
    }

    fn commit_interaction_requested(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), StoreError> {
        if !matches!(
            event.event,
            rustx_events::types::RuntimeEvent::InteractionRequested { .. }
        ) {
            return Err(StoreError::InvalidReference(
                "the interaction capability commits a requested fact only".to_owned(),
            ));
        }
        commit_interaction_audit_through(self, event)
    }

    fn commit_interaction_settled(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCursor), StoreError> {
        if !matches!(
            event.event,
            rustx_events::types::RuntimeEvent::InteractionSettled { .. }
        ) {
            return Err(StoreError::InvalidReference(
                "the interaction capability commits a settled fact only".to_owned(),
            ));
        }
        commit_interaction_audit_through(self, event)
    }
}

/// Convenience: the canonical [`MessageBlock`] for one accepted item.
#[must_use]
pub fn canonical_block(mut message: UserMessageBlock) -> MessageBlock {
    if matches!(
        message.kind,
        InboundKind::QueuedMessage | InboundKind::Inject | InboundKind::RequiredResult
    ) {
        message.kind = InboundKind::Message;
    }
    MessageBlock::User(message)
}

/// A successful start has one publication. Observers see the adoption, not
/// an intermediate queue entry which never existed outside the transaction.
pub enum Submitted {
    Started(InboundAcceptance, Box<AttemptStart>),
    Accepted(Box<AcceptedInbound>),
}

/// The adoption and journal events produced by a new attempt start.
pub struct AttemptStart {
    pub adopted: AdoptedBatch,
    pub events: [RuntimeEventEnvelope; 2],
    pub ready: crate::claim::Ready,
}

impl crate::Session {
    /// Edits exactly one pending text item using native compare-and-set.
    pub fn edit_pending(
        &self,
        expected: &PendingInboundRef,
        text: &str,
    ) -> Result<PendingMutationOutcome, StoreError> {
        self.edit_pending_correlated(expected, text, None)
    }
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

//! The Pending Inbound Inbox and Goal domain: acceptance, adoption, and exact
//! pending mutation, each committed in the caller's single transaction.

use crate::sqlite::statements::FixedStatements;
#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "test-hooks"))]
use super::AdmissionFaultOperation;
use super::canonical::ledger::{load_message_tx, load_transcript_reference, message_exists};
use super::journal::reference::validate_subagent_terminal_publication;
use super::journal::{find_event_by_id, persist_event_tx};
use super::{
    SqliteConversationStore, append_validation, content, decode, encode, map_insert_error,
    observation, observation_receipt, observation_state, optional_display_layout, read_sequence,
    reading, seq_to_i64, sequence_from_i64, storage,
};
use crate::inbound::InboundSequence;
use crate::observation::NativeObservationBatch;
use crate::process_death;
use crate::{
    AcceptedInbound, ConversationStoreError, InboundDraft, InboxStore, PendingBatch,
    PendingInboundItem,
};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use rustx_types::events::types::{EphemeralObservation, RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::message::types::{
    InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_types::runtime::identity::{ConversationId, EventId, MessageId};
use std::sync::Arc;

impl SqliteConversationStore {
    fn observe_idle_adoption(
        &self,
        transaction: &rusqlite::Transaction<'_>,
        adopted: &mut crate::AdoptedBatch,
    ) {
        if let Some(event) = &mut adopted.adoption {
            event.observation = adopted
                .canonical_receipts
                .first()
                .and_then(|receipt| {
                    observation_receipt::canonical(
                        transaction,
                        &self.conversation_id,
                        event,
                        Arc::clone(&receipt.observation),
                    )
                })
                .map(EphemeralObservation::new);
        }
    }
}

impl InboxStore for SqliteConversationStore {
    fn lookup_inbound(
        &self,
        correlation: &str,
    ) -> Result<Option<crate::inbox::InboundAcceptance>, ConversationStoreError> {
        let connection = self.lock()?;
        let row: Option<(i64, String)> = connection
            .query_row(
                "SELECT sequence, message_id FROM inbound_correlation WHERE correlation=?1",
                [correlation],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| storage(e.to_string()))?;
        row.map(|(sequence, id)| {
            Ok(crate::inbox::InboundAcceptance {
                message_id: MessageId::new(id),
                inbound_sequence: InboundSequence::new(sequence_from_i64(sequence)?),
            })
        })
        .transpose()
    }

    fn load_goal(&self) -> Result<Option<rustx_types::goal::GoalSnapshot>, ConversationStoreError> {
        read_goal(&*self.lock()?, &self.conversation_id)
    }
    fn write_goal(
        &self,
        write: rustx_types::goal_lifecycle::GoalWrite,
    ) -> Result<
        (
            rustx_types::goal_lifecycle::GoalResult,
            Option<Arc<crate::GoalObservationReceipt>>,
        ),
        ConversationStoreError,
    > {
        let mut connection = self.lock()?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("Goal transaction: {error}"))
            })?;
        let previous = read_goal(&tx, &self.conversation_id)?;
        let change = write.change();
        let result = rustx_types::goal_lifecycle::transition(previous.as_ref(), write);
        let mut receipt = None;
        if let Ok(goal) = &result {
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&self.fail_event_remaining) {
                return Err(storage("fault injected: Goal journal commit"));
            }
            let event = persist_event_tx(
                &self.conn.event_guard,
                &tx,
                &self.conversation_id,
                rustx_types::goal_lifecycle::journal_envelope(
                    &self.conversation_id,
                    rustx_types::goal::GoalFact::Written {
                        previous: previous.map(|g| g.reference),
                        current: goal.reference.clone(),
                        phase: goal.phase,
                        change,
                    },
                ),
            )?
            .event;
            save_goal(&tx, &self.conversation_id, goal, event.sequence)?;
            receipt = Some(Arc::new(crate::GoalObservationReceipt {
                view: rustx_types::observation::goal::RuntimeClientGoalView::from_native(Some(
                    goal,
                )),
                native: event
                    .observation
                    .and_then(|ephemeral| ephemeral.as_arc::<NativeObservationBatch>()),
                pending: None,
            }));
            tx.commit().map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("Goal commit: {error}"))
            })?;
        }
        Ok((result, receipt))
    }
    fn accept_goal_round(
        &self,
        expected: &rustx_types::goal::GoalRef,
        draft: InboundDraft,
    ) -> Result<Option<AcceptedInbound>, ConversationStoreError> {
        let mut connection = self.lock()?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("Goal admission transaction: {error}"))
            })?;
        let Some(mut goal) = read_goal(&tx, &self.conversation_id)? else {
            return Ok(None);
        };
        if &goal.reference != expected
            || goal.phase != rustx_types::goal::GoalPhase::Active
            || goal.autonomous_rounds_consumed >= goal.autonomous_round_budget
        {
            return Ok(None);
        }
        let pending: bool = tx
            .query_row_cached("SELECT EXISTS(SELECT 1 FROM pending_inbound)", [], |row| {
                row.get(0)
            })
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("Goal pending probe: {error}"))
            })?;
        if pending {
            return Ok(None);
        }
        if draft.source != UserSource::Runtime
            || draft.kind != InboundKind::GoalContinuation(expected.clone())
        {
            return Err(ConversationStoreError::InvalidReference(
                "Goal admission requires its exact typed runtime trigger".to_owned(),
            ));
        }
        let mut accepted = accept_inbound_tx(self, &tx, draft)?;
        if accepted.retried {
            return Err(ConversationStoreError::InvalidReference(
                "Goal round identity already accepted".to_owned(),
            ));
        }
        goal.autonomous_rounds_consumed += 1;
        goal.reference.revision = goal
            .reference
            .revision
            .checked_add(1)
            .ok_or(ConversationStoreError::SequenceExhausted)?;
        goal.last_round_message_id = Some(accepted.message_id.clone());
        let event = persist_event_tx(
            &self.conn.event_guard,
            &tx,
            &self.conversation_id,
            rustx_types::goal_lifecycle::journal_envelope(
                &self.conversation_id,
                rustx_types::goal::GoalFact::RoundAdmitted {
                    previous: expected.clone(),
                    current: goal.reference.clone(),
                    round: goal.autonomous_rounds_consumed,
                    message_id: accepted.message_id.clone(),
                },
            ),
        )?
        .event;
        save_goal(&tx, &self.conversation_id, &goal, event.sequence)?;
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_accept_remaining) {
            return Err(storage("fault injected: Goal accept commit"));
        }
        refresh_pending_receipt(&tx, &self.conversation_id, &mut accepted)?;
        accepted.goal_observation = Some(Arc::new(crate::GoalObservationReceipt {
            view: rustx_types::observation::goal::RuntimeClientGoalView::from_native(Some(&goal)),
            native: event
                .observation
                .and_then(|ephemeral| ephemeral.as_arc::<NativeObservationBatch>()),
            pending: accepted.pending_observation.clone(),
        }));
        process_death::reach("before:accept_goal_round");
        tx.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("Goal admission commit: {error}"))
        })?;
        process_death::reach("after:accept_goal_round");
        Ok(Some(accepted))
    }
    fn accept_and_start_attempt(
        &self,
        draft: InboundDraft,
        attempt_id: rustx_types::runtime::identity::AttemptId,
    ) -> Result<(AcceptedInbound, Option<crate::inbox::AttemptStart>), ConversationStoreError> {
        reject_unaccounted_goal(&draft)?;
        let timestamp = draft.timestamp;
        let mut connection = self.lock()?;
        let mut validation = append_validation::Batch::begin(&self.conn.append_validation);
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| super::sqlite_error(&e, "begin inbound attempt"))?;
        let accepted = accept_inbound_tx(self, &transaction, draft)?;
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_accept_remaining) {
            return Err(storage("fault injected: accept commit"));
        }
        if accepted.retried && accepted.transcript_cursor.is_some() {
            process_death::reach("before:accept_inbound");
            transaction
                .commit()
                .map_err(|e| super::sqlite_error(&e, "commit inbound attempt retry"))?;
            process_death::reach("after:accept_inbound");
            return Ok((accepted, None));
        }
        let mut adopted =
            self.adopt_pending_tx(&transaction, &mut validation, accepted.sequence, None)?;
        if !adopted
            .items
            .iter()
            .any(|item| item.sequence == accepted.sequence)
        {
            return Err(storage("accepted input was already adopted"));
        }
        self.observe_idle_adoption(&transaction, &mut adopted);
        let attempt = RuntimeEventEnvelope {
            event_id: EventId::new(""),
            sequence: 0,
            observation: None,
            tool_occurrence: None,
            conversation_id: self.conversation_id.clone(),
            attempt_id: Some(attempt_id.clone()),
            turn_id: None,
            timestamp,
            event: RuntimeEvent::AttemptStarted { attempt_id },
        };
        let turn = RuntimeEventEnvelope {
            turn_id: Some(rustx_types::runtime::identity::TurnId::new("1")),
            event: RuntimeEvent::TurnStarted,
            ..attempt.clone()
        };
        let events = super::attempt_start::insert(self, &transaction, attempt, turn)?;
        process_death::reach("before:accept_inbound");
        process_death::reach("before:adopt_pending_batch");
        transaction
            .commit()
            .map_err(|e| super::sqlite_error(&e, "commit inbound attempt"))?;
        validation.committed(&connection);
        process_death::reach("after:accept_inbound");
        process_death::reach("after:adopt_pending_batch");
        super::attempt_start::after_commit(&events);
        Ok((accepted, Some((adopted, events))))
    }
    fn accept_inbound(
        &self,
        draft: InboundDraft,
    ) -> Result<AcceptedInbound, ConversationStoreError> {
        reject_unaccounted_goal(&draft)?;
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("accept transaction: {error}"))
            })?;
        let accepted = accept_inbound_tx(self, &transaction, draft)?;
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_accept_remaining) {
            return Err(storage("fault injected: accept commit"));
        }
        process_death::reach("before:accept_inbound");
        transaction.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("accept commit: {error}"))
        })?;
        process_death::reach("after:accept_inbound");
        Ok(accepted)
    }
    fn accept_inbound_with_event(
        &self,
        draft: InboundDraft,
        mut event: RuntimeEventEnvelope,
    ) -> Result<(AcceptedInbound, RuntimeEventEnvelope), ConversationStoreError> {
        reject_unaccounted_goal(&draft)?;
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("accept/event transaction: {error}"))
            })?;
        // Issue #192: this generic compound transition owns exactly the
        // detached background terminal domain. A normal subagent terminal
        // fact has its own semantically closed authority
        // (`accept_subagent_terminal`) and is rejected here, so no
        // `SubagentTerminalPublished` can bypass the Issue #192
        // terminal-publication contract.
        let RuntimeEvent::BackgroundTerminalPublished {
            execution_id,
            message_id: event_message_id,
            ..
        } = &event.event
        else {
            return Err(ConversationStoreError::InvalidReference(
                "inbound/event acceptance owns only a detached background terminal fact; a \
                 subagent terminal publishes through accept_subagent_terminal"
                    .to_owned(),
            ));
        };
        if event.event_id.as_str().is_empty() {
            event.event_id = EventId::new(format!("background-terminal-event:{execution_id}"));
        }
        let mut accepted = accept_inbound_tx(self, &transaction, draft)?;
        if *event_message_id != accepted.message_id {
            return Err(ConversationStoreError::InvalidReference(format!(
                "detached terminal fact references {}, accepted inbound is {}",
                event_message_id, accepted.message_id
            )));
        }
        if accepted.retried {
            let Some(existing) = find_event_by_id(&transaction, &event.event_id)? else {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "correlated inbound {} has no durable terminal fact",
                    accepted.message_id
                )));
            };
            if existing.event != event.event {
                return Err(ConversationStoreError::InvalidReference(
                    "correlated inbound terminal fact conflicts with the stored fact".to_owned(),
                ));
            }
            transaction.commit().map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("accept/event retry commit: {error}"))
            })?;
            return Ok((accepted, existing));
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_accept_remaining) {
            return Err(storage("fault injected: accept/event commit"));
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_event_remaining) {
            return Err(storage("fault injected: accept/event journal commit"));
        }
        process_death::reach_event("before:event", &event.event);
        let mut persisted = persist_event_tx(
            &self.conn.event_guard,
            &transaction,
            &self.conversation_id,
            event,
        )?;
        refresh_pending_receipt(&transaction, &self.conversation_id, &mut accepted)?;
        if let Some(native) = &mut persisted.event.observation
            && let Some(batch) = native.make_mut::<NativeObservationBatch>()
        {
            batch.pending.clone_from(&accepted.pending_observation);
        }
        transaction.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("accept/event commit: {error}"))
        })?;
        process_death::reach_event("after:event", &persisted.event.event);
        Ok((accepted, persisted.event))
    }
    #[allow(clippy::too_many_lines)] // one durable linearization boundary
    fn accept_subagent_terminal(
        &self,
        notice: Option<InboundDraft>,
        draft: InboundDraft,
        mut event: RuntimeEventEnvelope,
    ) -> Result<
        (
            Option<AcceptedInbound>,
            AcceptedInbound,
            RuntimeEventEnvelope,
        ),
        ConversationStoreError,
    > {
        let _ownership = self.ownership_transition(&event.event)?;
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(
                    &error,
                    format!("subagent terminal transaction: {error}"),
                )
            })?;
        // The transition is semantically closed (Issue #192): every input
        // is validated against the durable ownership fact and the canonical
        // identities before anything is accepted, so no semantically
        // unreachable durable state can be created.
        validate_subagent_terminal_publication(&transaction, notice.as_ref(), &draft, &event)?;
        if event.event_id.as_str().is_empty()
            && let RuntimeEvent::SubagentTerminalPublished { subagent_id, .. } = &event.event
        {
            event.event_id = EventId::new(format!("subagent-terminal-event:{subagent_id}"));
        }
        let event_message_id = match &event.event {
            RuntimeEvent::SubagentTerminalPublished { message_id, .. } => message_id.clone(),
            _ => unreachable!("the payload was validated above"),
        };
        // The notice is ordered first, so the terminal report remains the
        // last item of the publication.
        let notice = notice
            .map(|notice| accept_inbound_tx(self, &transaction, notice))
            .transpose()?;
        let mut accepted = accept_inbound_tx(self, &transaction, draft)?;
        if event_message_id != accepted.message_id {
            return Err(ConversationStoreError::InvalidReference(format!(
                "subagent terminal fact references {}, accepted inbound is {}",
                event_message_id, accepted.message_id
            )));
        }
        // The notice/report pair is one atomic publication: a retry must
        // find both sides already accepted, never exactly one.
        if let Some(notice) = &notice
            && notice.retried != accepted.retried
        {
            return Err(ConversationStoreError::InvalidReference(
                "a subagent terminal notice/report pair must retry together".to_owned(),
            ));
        }
        if accepted.retried {
            let Some(existing) = find_event_by_id(&transaction, &event.event_id)? else {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "correlated inbound {} has no durable terminal fact",
                    accepted.message_id
                )));
            };
            if existing.event != event.event {
                return Err(ConversationStoreError::InvalidReference(
                    "correlated inbound terminal fact conflicts with the stored fact".to_owned(),
                ));
            }
            transaction.commit().map_err(|error| {
                crate::sqlite::sqlite_error(
                    &error,
                    format!("subagent terminal retry commit: {error}"),
                )
            })?;
            return Ok((notice, accepted, existing));
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_accept_remaining) {
            return Err(storage("fault injected: subagent terminal accept commit"));
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_event_remaining) {
            return Err(storage("fault injected: subagent terminal journal commit"));
        }
        process_death::reach_event("before:event", &event.event);
        let mut persisted = persist_event_tx(
            &self.conn.event_guard,
            &transaction,
            &self.conversation_id,
            event,
        )?;
        refresh_pending_receipt(&transaction, &self.conversation_id, &mut accepted)?;
        if let Some(native) = &mut persisted.event.observation
            && let Some(batch) = native.make_mut::<NativeObservationBatch>()
        {
            batch.pending.clone_from(&accepted.pending_observation);
        }
        transaction.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("subagent terminal commit: {error}"))
        })?;
        process_death::reach_event("after:event", &persisted.event.event);
        Ok((notice, accepted, persisted.event))
    }
    fn select_pending_batch(&self) -> Result<Option<PendingBatch>, ConversationStoreError> {
        #[cfg(any(test, feature = "test-hooks"))]
        {
            if self.consume_admission_fault(AdmissionFaultOperation::SelectPendingBatch)
                || Self::consume(&self.fail_select_remaining)
            {
                return Err(storage("fault injected: select pending batch"));
            }
        }
        let connection = self.lock()?;
        // Selection includes every pending row representable by SQLite.
        let items = load_pending_ordered(&connection, Some(InboundSequence::new(i64::MAX as u64)))?;
        let Some(watermark) = items.iter().map(|item| item.sequence).max() else {
            return Ok(None);
        };
        Ok(Some(PendingBatch {
            conversation_id: self.conversation_id.clone(),
            watermark,
            items,
        }))
    }
    fn adopt_pending_batch(
        &self,
        watermark: InboundSequence,
        attempt_id: Option<rustx_types::runtime::identity::AttemptId>,
    ) -> Result<crate::AdoptedBatch, ConversationStoreError> {
        let mut connection = self.lock()?;
        let mut validation = append_validation::Batch::begin(&self.conn.append_validation);
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("adopt transaction: {error}"))
            })?;
        let mut adopted =
            self.adopt_pending_tx(&transaction, &mut validation, watermark, attempt_id)?;
        self.observe_idle_adoption(&transaction, &mut adopted);
        process_death::reach("before:adopt_pending_batch");
        transaction.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("adopt commit: {error}"))
        })?;
        validation.committed(&connection);
        process_death::reach("after:adopt_pending_batch");
        Ok(adopted)
    }
    fn edit_pending_correlated(
        &self,
        expected: &crate::PendingInboundRef,
        text: &str,
        submission_key: Option<&str>,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        self.mutate_pending(expected, Some(text), submission_key)
    }
    fn remove_pending(
        &self,
        expected: &crate::PendingInboundRef,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        self.mutate_pending(expected, None, None)
    }
    fn steer_pending(
        &self,
        scope: &crate::PendingSteerScope,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        self.steer_pending_rows(scope)
    }
    fn load_pending(&self) -> Result<Vec<PendingInboundItem>, ConversationStoreError> {
        let connection = self.lock()?;
        load_pending_rows(&connection)
    }
    fn has_accepted_inbound(&self) -> Result<bool, ConversationStoreError> {
        // The durable acceptance watermark. `accept_inbound` advances it in
        // the acceptance commit, adoption never touches it, and lineage
        // seeding initializes it to zero without an acceptance, so a
        // nonzero value is permanent proof that user work was durably
        // accepted into this conversation.
        let connection = self.lock()?;
        let watermark: i64 = connection
            .query_row_cached(
                "SELECT next_inbound_sequence FROM rustx_store WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .map_err(|error| {
                crate::sqlite::sqlite_error(
                    &error,
                    format!("read inbound acceptance watermark: {error}"),
                )
            })?;
        Ok(watermark > 0)
    }
}

pub fn rewrite_pending_body(
    transaction: &Transaction<'_>,
    item: &mut PendingInboundItem,
    expected: &crate::PendingInboundRef,
    text: &str,
) -> Result<bool, ConversationStoreError> {
    item.message.content = vec![UserContentBlock::Text(
        rustx_types::message::content::TextBlock {
            text: text.to_owned(),
        },
    )];
    let revision = item
        .revision
        .checked_add(1)
        .filter(|value| i64::try_from(*value).is_ok())
        .ok_or(ConversationStoreError::SequenceExhausted)?;
    transaction
        .execute(
            "UPDATE pending_inbound SET message_json=json_set(message_json, '$.content', json(?1)),
                                        revision=?2 WHERE sequence=?3",
            params![
                encode(&item.message.content, "pending edit")?,
                revision,
                seq_to_i64(expected.sequence.get())?
            ],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, format!("pending edit: {error}")))?;
    item.revision = revision;
    refresh_pending_display_layout(
        transaction,
        &item.message,
        expected.sequence.get(),
        revision,
        true,
    )
}

pub fn reject_unaccounted_goal(draft: &InboundDraft) -> Result<(), ConversationStoreError> {
    if matches!(draft.kind, InboundKind::GoalContinuation(_)) {
        return Err(ConversationStoreError::InvalidReference(
            "Goal continuation must cross accept_goal_round with atomic accounting".to_owned(),
        ));
    }
    Ok(())
}

/// The `documents` kind that owns the current Goal of one conversation.
pub const GOAL_KIND: &str = "goal";

/// The current Goal, read from the one `goal` document of this conversation.
pub fn read_goal(
    connection: &Connection,
    conversation: &ConversationId,
) -> Result<Option<rustx_types::goal::GoalSnapshot>, ConversationStoreError> {
    let document =
        crate::records::documents::read_document(connection, conversation.as_str(), GOAL_KIND, "")?;
    document
        .map(|value| {
            serde_json::from_str(&value.content)
                .map_err(|error| storage(format!("decode Goal: {error}")))
        })
        .transpose()
}

/// Replace the Goal document with `goal`, admitted at the Journal `sequence` of
/// the Goal fact that wrote it. The document and its fact commit in one
/// transaction, so the admission position is never observed without its Goal.
pub fn save_goal(
    tx: &Transaction<'_>,
    conversation: &ConversationId,
    goal: &rustx_types::goal::GoalSnapshot,
    sequence: u64,
) -> Result<(), ConversationStoreError> {
    let content = encode(goal, "Goal")?;
    crate::records::documents::put_document_current(
        tx,
        conversation.as_str(),
        GOAL_KIND,
        "",
        Some(sequence),
        &content,
    )?;
    let _ = optional_display_layout(tx, || observation_state::goal(tx, goal))?;
    Ok(())
}

pub fn refresh_pending_receipt(
    connection: &Connection,
    conversation: &ConversationId,
    accepted: &mut AcceptedInbound,
) -> Result<(), ConversationStoreError> {
    accepted.read_cut = reading::cut(connection, conversation)?;
    if accepted.pending_observation.is_some() {
        accepted.pending_observation = observation_receipt::pending(
            connection,
            conversation,
            Some(accepted.sequence.get()),
            None,
            None,
        );
    }
    Ok(())
}

pub fn accept_inbound_tx(
    store: &SqliteConversationStore,
    transaction: &Transaction<'_>,
    draft: InboundDraft,
) -> Result<AcceptedInbound, ConversationStoreError> {
    if draft
        .correlation
        .as_deref()
        .is_some_and(|key| key.starts_with("scheduler:"))
        || draft
            .message_id
            .as_ref()
            .is_some_and(|id| id.as_str().starts_with("scheduler:"))
    {
        return Err(ConversationStoreError::InvalidReference(
            "Scheduler identities require atomic scheduled admission".into(),
        ));
    }
    if let Some(key) = draft.correlation.as_deref()
        && draft.source == UserSource::Human
    {
        store.finish_submission(transaction, key, Some(&draft.content), None, None)?;
    }
    accept_scheduled_inbound_tx(store, transaction, draft)
}

#[allow(clippy::too_many_lines)] // One acceptance transaction validates the full inbound contract.
pub fn accept_scheduled_inbound_tx(
    store: &SqliteConversationStore,
    transaction: &Transaction<'_>,
    draft: InboundDraft,
) -> Result<AcceptedInbound, ConversationStoreError> {
    if draft.content.is_empty() {
        return Err(ConversationStoreError::EmptyContent);
    }

    if let Some(correlation) = draft.correlation.as_deref() {
        let existing: Option<(i64, String)> = transaction
            .query_row_cached(
                "SELECT sequence, message_id FROM inbound_correlation WHERE correlation = ?1",
                [correlation],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("correlation probe: {error}"))
            })?;
        if let Some((sequence, message_id)) = existing {
            let message =
                load_correlated_user_message(transaction, &MessageId::new(message_id.clone()))?;
            let same = draft
                .message_id
                .as_ref()
                .is_none_or(|id| id.as_str() == message_id)
                && draft.source == message.source
                && draft.kind == message.kind
                && draft.content == message.content
                && message.timestamp == Some(draft.timestamp);
            if !same {
                return Err(ConversationStoreError::CorrelationConflict {
                    correlation: correlation.to_owned(),
                });
            }
            let transcript_cursor = if matches!(message.kind, InboundKind::Context(_)) {
                None
            } else {
                load_transcript_reference(transaction, "message", &message_id)?
            };
            return Ok(AcceptedInbound {
                goal_observation: None,
                pending_observation: observation_receipt::pending(
                    transaction,
                    &store.conversation_id,
                    Some(sequence_from_i64(sequence)?),
                    None,
                    None,
                ),
                read_cut: reading::cut(transaction, &store.conversation_id)?,
                sequence: InboundSequence::new(sequence_from_i64(sequence)?),
                message_id: MessageId::new(message_id),
                message,
                transcript_cursor,
                retried: true,
            });
        }
    }
    let current: i64 = transaction
        .query_row_cached(
            "SELECT next_inbound_sequence FROM rustx_store WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("read inbound sequence: {error}"))
        })?;
    let next = current
        .checked_add(1)
        .ok_or(ConversationStoreError::SequenceExhausted)?;
    let sequence = u64::try_from(next).map_err(|_| ConversationStoreError::SequenceExhausted)?;
    let message_id = draft
        .message_id
        .clone()
        .unwrap_or_else(|| MessageId::new(format!("{}-inbound-{sequence}", store.conversation_id)));
    if message_exists(transaction, &message_id)? {
        return Err(ConversationStoreError::DuplicateMessageId(message_id));
    }
    let message = UserMessageBlock {
        id: message_id.clone(),
        content: draft.content,
        source: draft.source,
        kind: draft.kind,
        timestamp: Some(draft.timestamp),
    };
    let json = encode(&message, "inbound")?;
    transaction
        .execute_cached(
            "INSERT INTO pending_inbound(sequence,message_id,message_json,correlation) VALUES(?1,?2,?3,?4)",
            params![next, message_id.as_str(), json, draft.correlation.as_deref()],
        )
        .map_err(|error| map_insert_error(&error, &message_id))?;
    transaction
        .execute_cached(
            "UPDATE rustx_store SET next_inbound_sequence = ?1,pending_observation_count=pending_observation_count+1 WHERE id = 1",
            [next],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error,format!("update inbound sequence: {error}")))?;
    if let Some(correlation) = draft.correlation.as_deref() {
        transaction
            .execute_cached(
                "INSERT INTO inbound_correlation(correlation,sequence,message_id) VALUES(?1,?2,?3)",
                params![correlation, next, message_id.as_str()],
            )
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("insert correlation: {error}"))
            })?;
    }
    // Pending inputs never allocate a positive transcript seat until adopted
    // into the Message Ledger; their display header uses a temporary negative
    // carrier row (like Context facts) until adoption or removal.
    let display_available =
        refresh_pending_display_layout(transaction, &message, sequence, 0, false)?;
    Ok(AcceptedInbound {
        goal_observation: None,
        pending_observation: display_available
            .then(|| {
                observation_receipt::pending(
                    transaction,
                    &store.conversation_id,
                    Some(sequence),
                    None,
                    None,
                )
            })
            .flatten(),
        read_cut: reading::cut(transaction, &store.conversation_id)?,
        sequence: InboundSequence::new(sequence),
        message_id,
        message,
        transcript_cursor: None,
        retried: false,
    })
}

pub fn pending_message_exists(
    connection: &Connection,
    message_id: &MessageId,
) -> Result<bool, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM pending_inbound WHERE message_id=?1)",
            [message_id.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("pending message identity probe: {error}"))
        })
}

pub fn load_correlated_user_message(
    transaction: &Transaction<'_>,
    message_id: &MessageId,
) -> Result<UserMessageBlock, ConversationStoreError> {
    let pending_json: Option<String> = transaction
        .query_row(
            "SELECT message_json FROM pending_inbound WHERE message_id=?1",
            [message_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("correlated pending lookup: {error}"))
        })?;
    if let Some(json) = pending_json {
        let message: UserMessageBlock = decode(&json, "correlated pending message")?;
        if message.id != *message_id {
            return Err(ConversationStoreError::InvalidReference(format!(
                "correlation for {message_id} points to a pending body with a different identity"
            )));
        }
        return Ok(message);
    }
    let message = load_message_tx(transaction, message_id)?;
    let MessageBlock::User(message) = message else {
        return Err(ConversationStoreError::InvalidReference(format!(
            "correlation for {message_id} points to a non-User Ledger fact"
        )));
    };
    if message.id != *message_id {
        return Err(ConversationStoreError::InvalidReference(format!(
            "correlation for {message_id} points to a Ledger body with a different identity"
        )));
    }
    Ok(message)
}

pub fn load_pending_rows(
    connection: &Connection,
) -> Result<Vec<PendingInboundItem>, ConversationStoreError> {
    load_pending_ordered(connection, None)
}

fn load_pending_ordered(
    connection: &Connection,
    through: Option<InboundSequence>,
) -> Result<Vec<PendingInboundItem>, ConversationStoreError> {
    let sql = match through {
        None => {
            "SELECT p.sequence,p.message_id,p.message_json,p.correlation,p.revision
             FROM pending_inbound p
             ORDER BY p.sequence"
        }
        Some(_) => {
            "SELECT p.sequence,p.message_id,p.message_json,p.correlation,p.revision
             FROM pending_inbound p
             WHERE p.sequence <= ?1
             ORDER BY json_extract(p.message_json, '$.kind') IS 'queued_message',
                      COALESCE(json_extract(p.message_json, '$.promoted_after'), p.sequence),
                      json_extract(p.message_json, '$.promotion_revision'), p.sequence"
        }
    };
    let mut statement = connection
        .prepare_cached(sql)
        .map_err(|error| crate::sqlite::sqlite_error(&error, format!("load pending: {error}")))?;
    let rows = statement
        .query_map(
            rusqlite::params_from_iter(through.map(InboundSequence::get)),
            |row| {
                let sequence: i64 = row.get(0)?;
                let message_id = MessageId::new(row.get::<_, String>(1)?);
                let json: String = row.get(2)?;
                let message: UserMessageBlock = serde_json::from_str(&json).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        2,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
                Ok(PendingInboundItem {
                    revision: row.get::<_, u64>(4)?,
                    sequence: InboundSequence::new(read_sequence(sequence)?),
                    message_id,
                    message,
                    transcript_cursor: None,
                    correlation: row.get(3)?,
                })
            },
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, format!("pending query: {error}")))?;
    let items: Vec<PendingInboundItem> = rows
        .map(|row| row.map_err(|error| storage(format!("pending row: {error}"))))
        .collect::<Result<_, _>>()?;
    for item in &items {
        if item.message.id != item.message_id {
            return Err(ConversationStoreError::InvalidReference(format!(
                "pending row {} contains a different message identity",
                item.message_id
            )));
        }
    }
    Ok(items)
}

pub fn load_pending_exact(
    connection: &Connection,
    sequence: InboundSequence,
) -> Result<Option<PendingInboundItem>, ConversationStoreError> {
    type PendingIdentityRow = (String, String, Option<String>, u64);
    let row: Option<PendingIdentityRow> = connection.query_row_cached(
        "SELECT message_id,message_json,correlation,revision FROM pending_inbound WHERE sequence=?1",
        [sequence.get()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ).optional().map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    row.map(|(id, json, correlation, revision)| {
        let message: UserMessageBlock =
            serde_json::from_str(&json).map_err(|error| storage(error.to_string()))?;
        if message.id.as_str() != id {
            return Err(ConversationStoreError::InvalidReference(
                "pending source identity mismatch".into(),
            ));
        }
        Ok(PendingInboundItem {
            revision,
            sequence,
            message_id: MessageId::new(id),
            message,
            transcript_cursor: None,
            correlation,
        })
    })
    .transpose()
}

pub fn load_pending_until(
    transaction: &Transaction<'_>,
    watermark: InboundSequence,
) -> Result<Vec<PendingInboundItem>, ConversationStoreError> {
    load_pending_ordered(transaction, Some(watermark))
}

impl SqliteConversationStore {
    #[allow(clippy::too_many_lines)] // CAS, body mutation and observation receipt share one transaction.
    pub(super) fn mutate_pending(
        &self,
        expected: &crate::PendingInboundRef,
        text: Option<&str>,
        submission_key: Option<&str>,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        use crate::PendingMutationOutcome as Outcome;
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("pending mutation: {error}"))
            })?;
        #[cfg(any(test, feature = "test-hooks"))]
        if let Some(probe) = self
            .pending_mutation_transaction_probe
            .lock()
            .unwrap()
            .take()
        {
            probe();
        }
        let revision: Option<u64> = transaction
            .query_row(
                "SELECT revision FROM pending_inbound WHERE sequence=?1",
                [expected.sequence.get()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let Some(revision) = revision else {
            return Ok(Outcome::NotPending);
        };
        if revision != expected.revision {
            return Ok(Outcome::Conflict);
        }
        let Some(mut item) = load_pending_exact(&transaction, expected.sequence)? else {
            return Ok(Outcome::NotPending);
        };
        // Producer-correlated runtime work is not user-authored queue content.
        if !text.map_or_else(|| item.is_user_mutable(), |text| item.can_edit_text(text)) {
            return Ok(Outcome::InvalidItem);
        }
        let mut display_available = true;
        if let Some(text) = text {
            display_available = rewrite_pending_body(&transaction, &mut item, expected, text)?;
            if let Some(key) = submission_key {
                self.finish_submission(
                    &transaction,
                    key,
                    Some(&item.message.content),
                    Some(expected),
                    None,
                )?;
            }
        } else {
            let _ = optional_display_layout(&transaction, || {
                content::clear_pending(&transaction, &item.sequence.get().to_string())
            })?;
            transaction
                .execute(
                    "DELETE FROM pending_inbound WHERE sequence=?1",
                    [seq_to_i64(expected.sequence.get())?],
                )
                .map_err(|error| {
                    crate::sqlite::sqlite_error(&error, format!("pending remove: {error}"))
                })?;
            transaction
                .execute(
                    "DELETE FROM transcript_entries WHERE position<0 AND native_reference_kind IS NULL AND reference_kind='message' AND reference_id=?1",
                    [item.message_id.as_str()],
                )
                .map_err(|error| {
                    crate::sqlite::sqlite_error(
                        &error,
                        format!("pending transcript remove: {error}"),
                    )
                })?;
            transaction
                .execute(
                    "UPDATE rustx_store SET pending_observation_count=pending_observation_count-1 WHERE id=1",
                    [],
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        }
        transaction.execute("UPDATE rustx_store SET reading_mutation_revision=reading_mutation_revision+1 WHERE id=1", [])
            .map_err(|error| crate::sqlite::sqlite_error(&error,format!("reading mutation: {error}")))?;
        let read_cut = reading::cut(&transaction, &self.conversation_id)?;
        let pending_observation = display_available
            .then(|| {
                observation_receipt::pending(
                    &transaction,
                    &self.conversation_id,
                    text.map(|_| expected.sequence.get()),
                    text.is_none().then_some(expected.sequence.get()),
                    None,
                )
            })
            .flatten();
        transaction.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("pending mutation commit: {error}"))
        })?;
        Ok(Outcome::Applied {
            read_cut,
            pending_observation,
        })
    }

    pub(super) fn steer_pending_rows(
        &self,
        scope: &crate::PendingSteerScope,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        use crate::PendingMutationOutcome as Outcome;
        use crate::PendingSteerScope;
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("pending steer: {error}"))
            })?;
        let mut rows = match scope {
            PendingSteerScope::Row { expected } => {
                let revision: Option<u64> = transaction
                    .query_row(
                        "SELECT revision FROM pending_inbound WHERE sequence=?1",
                        [expected.sequence.get()],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
                let Some(revision) = revision else {
                    return Ok(Outcome::NotPending);
                };
                if revision != expected.revision {
                    return Ok(Outcome::Conflict);
                }
                let Some(item) = load_pending_exact(&transaction, expected.sequence)? else {
                    return Ok(Outcome::NotPending);
                };
                if !queue_row_steerable(&item) {
                    return Ok(Outcome::InvalidItem);
                }
                vec![item]
            }
            PendingSteerScope::All { through } => load_pending_rows(&transaction)?
                .into_iter()
                .filter(|item| item.sequence <= *through && queue_row_steerable(item))
                .collect(),
        };
        let mut display_available = true;
        if !rows.is_empty() {
            for item in &mut rows {
                display_available &= reclassify_queued_row(&transaction, item)?;
            }
            transaction
                .execute(
                    "UPDATE rustx_store SET reading_mutation_revision=reading_mutation_revision+1 WHERE id=1",
                    [],
                )
                .map_err(|error| {
                    crate::sqlite::sqlite_error(
                        &error,
                        format!("reading mutation: {error}"),
                    )
                })?;
        }
        let read_cut = reading::cut(&transaction, &self.conversation_id)?;
        let pending_observation = display_available
            .then(|| {
                observation_receipt::pending(&transaction, &self.conversation_id, None, None, None)
            })
            .flatten();
        if !rows.is_empty() {
            transaction.commit().map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("pending steer commit: {error}"))
            })?;
        }
        Ok(Outcome::Applied {
            read_cut,
            pending_observation,
        })
    }
}

fn queue_row_steerable(item: &PendingInboundItem) -> bool {
    item.message.source == UserSource::Human
        && item.message.kind == InboundKind::QueuedMessage
        && item
            .correlation
            .as_deref()
            .is_none_or(|id| id.starts_with("app-server:"))
}

fn reclassify_queued_row(
    transaction: &Transaction<'_>,
    item: &mut PendingInboundItem,
) -> Result<bool, ConversationStoreError> {
    item.message.kind = InboundKind::Message;
    let revision = item
        .revision
        .checked_add(1)
        .filter(|value| i64::try_from(*value).is_ok())
        .ok_or(ConversationStoreError::SequenceExhausted)?;
    // A promotion follows all inputs accepted so far. The store revision
    // orders separate promotion gestures at the same acceptance watermark.
    // These inbox-only fields disappear when the typed message is adopted.
    let updated = transaction
        .execute(
            "UPDATE pending_inbound SET message_json=(
                 SELECT json_set(?1, '$.promoted_after', next_inbound_sequence,
                                      '$.promotion_revision', reading_mutation_revision)
                 FROM rustx_store WHERE id=1), revision=?2
             WHERE sequence=?3 AND revision=?4
               AND json_extract(message_json, '$.kind') = 'queued_message'",
            params![
                encode(&item.message, "pending steer")?,
                revision,
                seq_to_i64(item.sequence.get())?,
                item.revision,
            ],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, format!("pending steer: {error}")))?;
    if updated != 1 {
        return Err(ConversationStoreError::InvalidReference(
            "pending steer changed a different row".into(),
        ));
    }
    item.revision = revision;
    refresh_pending_display_layout(
        transaction,
        &item.message,
        item.sequence.get(),
        revision,
        true,
    )
}

/// Optional pending display indexing isolated from the authoritative inbox row.
/// Cancellation and loss of transaction integrity propagate immediately; a
/// contained derived-header failure rolls back its savepoint, attempts to
/// invalidate any prior `observation_header`, and returns `Ok(false)` while
/// revision tagging ensures any un-clearable prior header stays unavailable.
fn refresh_pending_display_layout(
    transaction: &Transaction<'_>,
    message: &UserMessageBlock,
    sequence: u64,
    revision: u64,
    invalidate_on_failure: bool,
) -> Result<bool, ConversationStoreError> {
    let indexed = optional_display_layout(transaction, || {
        content::index_pending(transaction, message, sequence, revision)?;
        observation::index::index_message_capture(
            transaction,
            &MessageBlock::User(message.clone()),
            None,
            false,
            None,
        )
        .map(|_| ())?;
        observation::index::index_pending_header(transaction, sequence, revision, &message.id, None)
    })?;
    if indexed.is_some() {
        return Ok(true);
    }
    if invalidate_on_failure {
        let _ = optional_display_layout(transaction, || {
            transaction
                .execute_cached(
                    "UPDATE pending_inbound SET observation_header=NULL WHERE sequence=?1",
                    [seq_to_i64(sequence)?],
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))
                .map(|_| ())
        })?;
    }
    Ok(false)
}

//! The Pending Inbound Inbox and Goal domain: acceptance, adoption, and exact
//! pending mutation, each committed in the caller's single transaction.

use crate::sqlite::statements::FixedStatements;
mod peer;
#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "test-hooks"))]
use super::AdmissionFaultOperation;
use super::canonical::ledger::{load_message_tx, load_transcript_reference, message_exists};
use super::journal::reference::validate_subagent_terminal_publication;
use super::journal::{find_event_by_id, persist_event_tx};
use super::{
    SqliteConversationStore, append_validation, decode, encode, map_insert_error,
    observation_receipt, read_sequence, reading, seq_to_i64, storage,
};
use crate::inbound::InboundSequence;
use crate::observation::NativeObservationBatch;
use crate::process_death;
use crate::{
    AcceptedInbound, ConversationStoreError, InboundDraft, InboxStore, PendingBatch,
    PendingInboundItem,
};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, Transaction, params};
use rustx_types::events::types::{EphemeralObservation, RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::message::types::{
    InboundKind, MessageBlock, ProducerDelivery, ProducerTrigger, UserContentBlock,
    UserMessageBlock, UserSource,
};
use rustx_types::runtime::identity::{ConversationId, EventId, MessageId};
use std::sync::Arc;

use crate::records::sql::{promotion_order, promotion_position};
use crate::records::submissions;

macro_rules! queued {
    () => {
        "conversation_id=rustx_conversation_row()
         AND channel='inbound' AND status='queued'"
    };
}
pub(super) use queued;

impl SqliteConversationStore {
    fn accept_for_attempt(
        &self,
        draft: InboundDraft,
        attempt_id: Option<rustx_types::runtime::identity::AttemptId>,
    ) -> Result<(AcceptedInbound, Option<crate::inbox::AttemptStart>), ConversationStoreError> {
        let timestamp = draft.timestamp;
        let store = self.clone();
        let (accepted, started, validation) = self.write_batch(move |transaction| {
            let mut validation = append_validation::Batch::begin(&store.conn.append_validation);
            let accepted = if draft.source == UserSource::Fleet {
                accept_fleet_tx(&store, transaction, draft)?
            } else {
                accept_inbound_tx(&store, transaction, draft)?
            };
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&store.fail_accept_remaining) {
                return Err(storage("fault injected: accept commit"));
            }
            let Some(attempt_id) = attempt_id.filter(|_| {
                !(accepted.retried
                    && (accepted.message.source == UserSource::Fleet
                        || accepted.transcript_cursor.is_some()))
            }) else {
                process_death::reach("before:accept_inbound");
                return Ok((accepted, None, None));
            };
            let mut adopted = store.adopt_pending_tx(
                transaction,
                &mut validation,
                accepted.sequence,
                None,
                false,
            )?;
            if adopted.items.is_empty() {
                process_death::reach("before:accept_inbound");
                return Ok((accepted, None, None));
            }
            if !adopted
                .items
                .iter()
                .any(|item| item.sequence == accepted.sequence)
            {
                return Err(storage("accepted input was already adopted"));
            }
            store.observe_idle_adoption(transaction, &mut adopted);
            let attempt = RuntimeEventEnvelope {
                event_id: EventId::new(""),
                sequence: 0,
                observation: None,
                tool_occurrence: None,
                conversation_id: store.conversation_id.clone(),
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
            let events = super::attempt_start::insert(&store, transaction, attempt, turn)?;
            process_death::reach("before:accept_inbound");
            process_death::reach("before:adopt_pending_batch");
            Ok((accepted, Some((adopted, events)), Some(validation)))
        })?;
        if let Some(validation) = validation {
            validation.after_commit();
        }
        process_death::reach("after:accept_inbound");
        if let Some((_, events)) = &started {
            process_death::reach("after:adopt_pending_batch");
            super::attempt_start::after_commit(events);
        }
        Ok((accepted, started))
    }
    pub(super) fn observe_idle_adoption(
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
    fn reconcile_inbound(&self) -> Result<(), ConversationStoreError> {
        self.write_batch(|transaction| {
            transaction.execute_cached(
                "UPDATE conversations SET record=json_set(record,'$.inbound_recovered',record->>'$.event_seq')
                 WHERE rowid=rustx_conversation_row() AND json_type(record,'$.recovery.attempts')='object'",
                [],
            ).map_err(|error| crate::sqlite::sqlite_error(&error, "recover inbound attempts"))?;
            append_unconsumed_results_to_queue(transaction)
        })
    }

    fn lookup_inbound(
        &self,
        correlation: &str,
    ) -> Result<Option<crate::inbox::InboundAcceptance>, ConversationStoreError> {
        let connection = self.lock()?;
        Ok(
            inbound_correlation(&connection, &self.conversation_id, correlation)?.map(
                |(sequence, message_id, _)| crate::inbox::InboundAcceptance {
                    message_id,
                    inbound_sequence: InboundSequence::new(sequence),
                },
            ),
        )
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
        let store = self.clone();
        self.write_batch(move |tx| {
            let previous = read_goal(tx, &store.conversation_id)?;
            let change = write.change();
            let result = rustx_types::goal_lifecycle::transition(previous.as_ref(), write);
            let mut receipt = None;
            if let Ok(goal) = &result
                && previous.as_ref() != Some(goal)
            {
                #[cfg(any(test, feature = "test-hooks"))]
                if Self::consume(&store.fail_event_remaining) {
                    return Err(storage("fault injected: Goal journal commit"));
                }
                let event = persist_event_tx(
                    &store.conn.event_guard,
                    tx,
                    &store.conversation_id,
                    rustx_types::goal_lifecycle::journal_envelope(
                        &store.conversation_id,
                        rustx_types::goal::GoalFact::Written {
                            previous: previous.map(|g| g.reference),
                            current: goal.reference.clone(),
                            phase: goal.phase,
                            change,
                        },
                    ),
                )?
                .event;
                if change == rustx_types::goal::GoalChange::Block {
                    crate::records::documents::create_document_base(
                        tx,
                        store.conversation_id.as_str(),
                        "goal_blocker",
                        &format!("{}:{}", goal.reference.id, goal.reference.revision),
                        Some(event.sequence),
                        &encode(&goal.blocked_reason, "Goal blocker")?,
                    )?;
                }
                save_goal(tx, &store.conversation_id, goal, event.sequence)?;
                receipt = Some(Arc::new(crate::GoalObservationReceipt {
                    view: rustx_types::observation::goal::RuntimeClientGoalView::from_native(Some(
                        goal,
                    )),
                    native: event
                        .observation
                        .and_then(|ephemeral| ephemeral.as_arc::<NativeObservationBatch>()),
                    pending: None,
                }));
            }
            Ok((result, receipt))
        })
    }
    fn accept_goal_round(
        &self,
        expected: &rustx_types::goal::GoalRef,
        draft: InboundDraft,
    ) -> Result<Option<AcceptedInbound>, ConversationStoreError> {
        let store = self.clone();
        let expected = expected.clone();
        let result = self.write_batch(move |tx| {
            let expected = &expected;
            let Some(mut goal) = read_goal(tx, &store.conversation_id)? else {
                return Ok(None);
            };
            if &goal.reference != expected || !goal.can_continue() {
                return Ok(None);
            }
            let pending: bool = tx
                .query_row_cached(
                    concat!(
                        "SELECT EXISTS(SELECT 1 FROM submissions INDEXED BY submissions_queued WHERE ",
                        queued!(),
                        " AND (record->>'$.kind' IN ('message','queued_message') OR json_type(record,'$.kind.goal_continuation') IS NOT NULL))"
                    ),
                    [],
                    |row| row.get(0),
                )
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
            goal.autonomous_rounds_consumed = goal
                .autonomous_rounds_consumed
                .checked_add(1)
                .ok_or(ConversationStoreError::SequenceExhausted)?;
            goal.reference.revision = goal
                .reference
                .revision
                .checked_add(1)
                .ok_or(ConversationStoreError::SequenceExhausted)?;
            let mut accepted = accept_inbound_tx(&store, tx, draft)?;
            if accepted.retried {
                return Err(ConversationStoreError::InvalidReference(
                    "Goal round identity already accepted".to_owned(),
                ));
            }
            if goal.autonomous_rounds_consumed == goal.autonomous_round_budget {
                goal.activation = rustx_types::goal::GoalActivation::Disarmed;
            }
            goal.last_round_message_id = Some(accepted.message_id.clone());
            let event = persist_event_tx(
                &store.conn.event_guard,
                tx,
                &store.conversation_id,
                rustx_types::goal_lifecycle::journal_envelope(
                    &store.conversation_id,
                    rustx_types::goal::GoalFact::RoundAdmitted {
                        previous: expected.clone(),
                        current: goal.reference.clone(),
                        round: goal.autonomous_rounds_consumed,
                        message_id: accepted.message_id.clone(),
                    },
                ),
            )?
            .event;
            save_goal(tx, &store.conversation_id, &goal, event.sequence)?;
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&store.fail_accept_remaining) {
                return Err(storage("fault injected: Goal accept commit"));
            }
            refresh_pending_receipt(tx, &store.conversation_id, &mut accepted)?;
            accepted.goal_observation = Some(Arc::new(crate::GoalObservationReceipt {
                view: rustx_types::observation::goal::RuntimeClientGoalView::from_native(Some(&goal)),
                native: event
                    .observation
                    .and_then(|ephemeral| ephemeral.as_arc::<NativeObservationBatch>()),
                pending: accepted.pending_observation.clone(),
            }));
            process_death::reach("before:accept_goal_round");
            Ok(Some(accepted))
        })?;
        if result.is_some() {
            process_death::reach("after:accept_goal_round");
        }
        Ok(result)
    }
    fn accept_and_start_attempt(
        &self,
        draft: InboundDraft,
        attempt_id: rustx_types::runtime::identity::AttemptId,
    ) -> Result<(AcceptedInbound, Option<crate::inbox::AttemptStart>), ConversationStoreError> {
        reject_unaccounted_goal(&draft)?;
        if draft.kind != InboundKind::Message {
            return Err(storage("direct admission requires a steering message"));
        }
        reject_host_input(&draft)?;
        self.accept_for_attempt(draft, Some(attempt_id))
    }
    fn accept_peer(
        &self,
        draft: InboundDraft,
        expected: Option<rustx_types::runtime::identity::AttemptId>,
    ) -> Result<AcceptedInbound, ConversationStoreError> {
        let store = self.clone();
        let accepted = self.write_batch(move |tx| {
            let accepted = peer::accept(&store, tx, draft, expected.as_ref())?;
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&store.fail_accept_remaining) {
                return Err(storage("fault injected: peer accept commit"));
            }
            process_death::reach("before:accept_inbound");
            Ok(accepted)
        })?;
        process_death::reach("after:accept_inbound");
        Ok(accepted)
    }

    fn lookup_peer(&self, key: &str) -> Result<Option<crate::PeerReceipt>, ConversationStoreError> {
        peer::lookup(&*self.lock()?, key)
    }

    fn peer_working(&self) -> Result<bool, ConversationStoreError> {
        let connection = self.lock()?;
        let frontier = super::recovery_frontier::read(&connection)?;
        let cut = reading::cut(&connection, &self.conversation_id)?;
        if cut.journal != frontier.through() {
            return Err(storage("peer recovery frontier changed"));
        }
        Ok(cut.pending_total != 0
            || !frontier.attempts.is_empty()
            || !frontier.repairs.is_empty()
            || !frontier.background.is_empty()
            || !frontier.subagents.is_empty()
            || frontier.unanswered_adopted_turn.is_some()
            || frontier.unadopted_goal_round.is_some()
            || frontier.stop_boundary.is_some())
    }

    fn peer_answers(
        &self,
        entries: usize,
        byte_limit: usize,
    ) -> Result<Vec<crate::PeerAnswer>, ConversationStoreError> {
        peer::answers(&*self.lock()?, entries, byte_limit)
    }

    fn revoke_peer(
        &self,
        expected: &crate::PendingInboundRef,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        self.mutate_pending(expected, None, None, true)
    }

    fn accept_fleet(
        &self,
        draft: InboundDraft,
        attempt_id: Option<rustx_types::runtime::identity::AttemptId>,
    ) -> Result<(AcceptedInbound, Option<crate::inbox::AttemptStart>), ConversationStoreError> {
        if draft.source != UserSource::Fleet
            || draft.kind != InboundKind::Message
            || draft.message_id.is_some()
            || !matches!(draft.content.as_slice(), [UserContentBlock::Text(block)] if !block.text.is_empty())
        {
            return Err(ConversationStoreError::InvalidReference(
                "invalid Fleet message".into(),
            ));
        }
        validate_fleet_key(draft.correlation.as_deref().unwrap_or_default())?;
        self.accept_for_attempt(draft, attempt_id)
    }
    fn lookup_fleet(
        &self,
        key: &str,
        text: &str,
    ) -> Result<Option<crate::inbox::InboundAcceptance>, ConversationStoreError> {
        validate_fleet_key(key)?;
        let connection = self.lock()?;
        Ok(
            fleet_receipt(&connection, key, text)?.map(|(sequence, message, _)| {
                crate::inbox::InboundAcceptance {
                    message_id: message.id,
                    inbound_sequence: sequence,
                }
            }),
        )
    }
    fn verified_fleet(&self, message_id: &MessageId) -> Result<bool, ConversationStoreError> {
        verified_fleet(&*self.lock()?, message_id, false)
    }
    fn verified_pending_fleet(
        &self,
        message_id: &MessageId,
    ) -> Result<bool, ConversationStoreError> {
        verified_fleet(&*self.lock()?, message_id, true)
    }
    fn accept_inbound(
        &self,
        draft: InboundDraft,
    ) -> Result<AcceptedInbound, ConversationStoreError> {
        reject_unaccounted_goal(&draft)?;
        let owner = self.clone();
        let accepted = self.write_batch(move |transaction| {
            let accepted = accept_inbound_tx(&owner, transaction, draft)?;
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&owner.fail_accept_remaining) {
                return Err(storage("fault injected: accept commit"));
            }
            process_death::reach("before:accept_inbound");
            Ok(accepted)
        })?;
        process_death::reach("after:accept_inbound");
        Ok(accepted)
    }
    fn accept_inbound_with_event(
        &self,
        draft: InboundDraft,
        mut event: RuntimeEventEnvelope,
        output: Option<rustx_types::tools::background::JobOutput>,
    ) -> Result<(Option<AcceptedInbound>, RuntimeEventEnvelope), ConversationStoreError> {
        reject_unaccounted_goal(&draft)?;
        let owner = self.clone();
        let (accepted, event, appended) = self.write_batch(move |transaction| {
            let RuntimeEvent::BackgroundTerminalPublished {
                execution_id,
                message_id: event_message_id,
                state,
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
            let silent = *state == rustx_types::events::types::BackgroundTerminalState::Succeeded
                && draft.kind == InboundKind::Inject
                && super::jobs::silent_success(transaction, execution_id)?;
            let silent_correlation = silent.then(|| format!("background-terminal:{execution_id}"));
            let mut accepted = accept_inbound_tx(&owner, transaction, draft)?;
            if *event_message_id != accepted.message_id {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "detached terminal fact references {}, accepted inbound is {}",
                    event_message_id, accepted.message_id
                )));
            }
            if accepted.retried {
                let Some(existing) = find_event_by_id(transaction, &event.event_id)? else {
                    return Err(ConversationStoreError::InvalidReference(format!(
                        "correlated inbound {} has no durable terminal fact",
                        accepted.message_id
                    )));
                };
                if existing.event != event.event {
                    return Err(ConversationStoreError::InvalidReference(
                        "correlated inbound terminal fact conflicts with the stored fact"
                            .to_owned(),
                    ));
                }
                return Ok(((!silent).then_some(accepted), existing, false));
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&owner.fail_accept_remaining) {
                return Err(storage("fault injected: accept/event commit"));
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&owner.fail_event_remaining) {
                return Err(storage("fault injected: accept/event journal commit"));
            }
            if let Some(output) = output {
                super::jobs::publish_output(
                    transaction,
                    &owner.conversation_id,
                    execution_id,
                    &output,
                )?;
            }
            process_death::reach_event("before:event", &event.event);
            let mut persisted = persist_event_tx(
                &owner.conn.event_guard,
                transaction,
                &owner.conversation_id,
                event,
            )?;
            if let Some(correlation) = silent_correlation {
                if !mark_producer_delivery_done(transaction, &correlation)? {
                    return Err(storage("missing silent Job receipt"));
                }
                if let Some(native) = &mut persisted.event.observation
                    && let Some(batch) = native.make_mut::<NativeObservationBatch>()
                {
                    batch.read_cut = super::observation::cut(transaction, &owner.conversation_id)?;
                    batch.pending = observation_receipt::pending(
                        transaction,
                        &owner.conversation_id,
                        None,
                        None,
                        None,
                    );
                }
                return Ok((None, persisted.event, true));
            }
            refresh_pending_receipt(transaction, &owner.conversation_id, &mut accepted)?;
            if let Some(native) = &mut persisted.event.observation
                && let Some(batch) = native.make_mut::<NativeObservationBatch>()
            {
                batch.pending.clone_from(&accepted.pending_observation);
            }
            Ok((Some(accepted), persisted.event, true))
        })?;
        if appended {
            process_death::reach_event("after:event", &event.event);
        }
        Ok((accepted, event))
    }
    fn accept_subagent_terminal(
        &self,
        draft: InboundDraft,
        mut event: RuntimeEventEnvelope,
    ) -> Result<(AcceptedInbound, RuntimeEventEnvelope), ConversationStoreError> {
        let _ownership = self.ownership_transition(&event.event)?;
        let store = self.clone();
        let result = self.write_batch(move |transaction| {
            validate_subagent_terminal_publication(transaction, &draft, &event)?;
            if event.event_id.as_str().is_empty()
                && let RuntimeEvent::SubagentTerminalPublished { subagent_id, .. } = &event.event
            {
                event.event_id = EventId::new(format!("subagent-terminal-event:{subagent_id}"));
            }
            let event_message_id = match &event.event {
                RuntimeEvent::SubagentTerminalPublished { message_id, .. } => message_id.clone(),
                _ => unreachable!("the payload was validated above"),
            };
            let mut accepted = insert_inbound_tx(&store, transaction, draft)?;
            if event_message_id != accepted.message_id {
                return Err(ConversationStoreError::InvalidReference(format!(
                    "subagent terminal fact references {}, accepted inbound is {}",
                    event_message_id, accepted.message_id
                )));
            }
            if accepted.retried {
                let Some(existing) = find_event_by_id(transaction, &event.event_id)? else {
                    return Err(ConversationStoreError::InvalidReference(format!(
                        "correlated inbound {} has no durable terminal fact",
                        accepted.message_id
                    )));
                };
                if existing.event != event.event {
                    return Err(ConversationStoreError::InvalidReference(
                        "correlated inbound terminal fact conflicts with the stored fact"
                            .to_owned(),
                    ));
                }
                return Ok((accepted, existing));
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&store.fail_accept_remaining) {
                return Err(storage("fault injected: subagent terminal accept commit"));
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&store.fail_event_remaining) {
                return Err(storage("fault injected: subagent terminal journal commit"));
            }
            process_death::reach_event("before:event", &event.event);
            let mut persisted = persist_event_tx(
                &store.conn.event_guard,
                transaction,
                &store.conversation_id,
                event,
            )?;
            super::wait::collect_delegation(
                transaction,
                &store.conversation_id,
                &persisted.event.event,
            )?;
            refresh_pending_receipt(transaction, &store.conversation_id, &mut accepted)?;
            if let Some(native) = &mut persisted.event.observation
                && let Some(batch) = native.make_mut::<NativeObservationBatch>()
            {
                batch.read_cut = super::observation::cut(transaction, &store.conversation_id)?;
                batch.pending.clone_from(&accepted.pending_observation);
            }
            Ok((accepted, persisted.event))
        })?;
        if !result.0.retried {
            process_death::reach_event("after:event", &result.1.event);
        }
        Ok(result)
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
        let store = self.clone();
        let (adopted, validation) = self.write_batch(move |transaction| {
            let mut validation = append_validation::Batch::begin(&store.conn.append_validation);
            let mut adopted = store.adopt_pending_tx(
                transaction,
                &mut validation,
                watermark,
                attempt_id,
                false,
            )?;
            store.observe_idle_adoption(transaction, &mut adopted);
            process_death::reach("before:adopt_pending_batch");
            Ok((adopted, validation))
        })?;
        validation.after_commit();
        process_death::reach("after:adopt_pending_batch");
        Ok(adopted)
    }
    fn edit_pending_correlated(
        &self,
        expected: &crate::PendingInboundRef,
        text: &str,
        submission_key: Option<&str>,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        self.mutate_pending(expected, Some(text), submission_key, false)
    }
    fn consume_job(
        &self,
        job: rustx_types::runtime::identity::JobId,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        let id = self.conversation_id.clone();
        self.write_batch(move |tx| {
            if !super::jobs::mark_job_delivery_done(tx, job)? {
                return Ok(crate::PendingMutationOutcome::NotPending);
            }
            Ok(crate::PendingMutationOutcome::Applied {
                read_cut: reading::cut(tx, &id)?,
                pending_observation: observation_receipt::pending(tx, &id, None, None, None),
            })
        })
    }

    fn remove_pending(
        &self,
        expected: &crate::PendingInboundRef,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        self.mutate_pending(expected, None, None, false)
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
        let connection = self.lock()?;
        let watermark: i64 = connection
            .query_row_cached(
                "SELECT (record->>'$.inbound_seq') FROM conversations WHERE rowid=rustx_conversation_row()",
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

fn rewrite_pending_body(
    transaction: &Transaction<'_>,
    item: &mut PendingInboundItem,
    text: &str,
) -> Result<(), ConversationStoreError> {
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
            concat!("UPDATE submissions SET record=json_set(record, '$.content', json(?1), '$.revision', ?2) WHERE ", queued!(), " AND inbound_sequence=?3"),
            params![
                encode(&item.message.content, "pending edit")?,
                revision,
                seq_to_i64(item.sequence.get())?
            ],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, format!("pending edit: {error}")))?;
    item.revision = revision;
    Ok(())
}

fn reject_unaccounted_goal(draft: &InboundDraft) -> Result<(), ConversationStoreError> {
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
        None,
        &content,
    )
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

fn reject_host_input(draft: &InboundDraft) -> Result<(), ConversationStoreError> {
    if matches!(draft.source, UserSource::Fleet | UserSource::Session { .. })
        || draft
            .correlation
            .as_deref()
            .is_some_and(|key| key.starts_with("fleet:") || key.starts_with("peer:"))
        || draft
            .message_id
            .as_ref()
            .is_some_and(|id| id.as_str().starts_with("fleet:") || id.as_str().starts_with("peer:"))
    {
        return Err(ConversationStoreError::InvalidReference(
            "Collaboration input requires trusted admission".into(),
        ));
    }
    Ok(())
}

fn validate_fleet_key(key: &str) -> Result<(), ConversationStoreError> {
    if !key.strip_prefix("fleet:").is_some_and(|suffix| {
        suffix.split(':').count() == 4
            && suffix.split(':').all(|part| {
                !part.is_empty()
                    && !part.contains(char::is_whitespace)
                    && !part.contains(char::is_control)
            })
    }) {
        return Err(ConversationStoreError::InvalidReference(
            "invalid Fleet correlation".into(),
        ));
    }
    Ok(())
}

pub(crate) fn verified_fleet(
    connection: &Connection,
    message_id: &MessageId,
    pending: bool,
) -> Result<bool, ConversationStoreError> {
    let key: Option<String> = connection
        .query_row_cached(
            "SELECT correlation FROM submissions WHERE conversation_id=rustx_conversation_row()
         AND channel='inbound' AND correlation IS NOT NULL AND correlation GLOB 'fleet:*'
         AND record->>'$.fleet_verified'=1 AND json_extract(record,'$.id')=?1 AND status=?2",
            params![
                message_id.as_str(),
                if pending {
                    submissions::QUEUED
                } else {
                    submissions::ADOPTED
                }
            ],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, "verify Fleet admission"))?;
    Ok(key.is_some_and(|key| validate_fleet_key(&key).is_ok()))
}

fn fleet_receipt(
    connection: &Connection,
    key: &str,
    text: &str,
) -> Result<Option<(InboundSequence, UserMessageBlock, bool)>, ConversationStoreError> {
    let row = connection.query_row_cached(
        "SELECT inbound_sequence, record->>'$.id', status, record->>'$.fleet_verified' IS 1 AND record->>'$.intent' IS 'message',
         CASE status WHEN 'adopted' THEN (SELECT resolved_message_json FROM canonical_messages WHERE message_id=submissions.record->>'$.id') ELSE record END
         FROM submissions WHERE conversation_id=rustx_conversation_row() AND channel='inbound' AND correlation=?1",
        [key], |row| Ok((row.get::<_,u64>(0)?, row.get::<_,String>(1)?, row.get::<_,String>(2)?, row.get::<_,bool>(3)?, row.get::<_,String>(4)?))
    ).optional().map_err(|error| crate::sqlite::sqlite_error(&error, "read Fleet receipt"))?;
    let Some((sequence, id, status, verified, json)) = row else {
        return Ok(None);
    };
    let conflict = || ConversationStoreError::CorrelationConflict {
        correlation: key.to_owned(),
    };
    let message: UserMessageBlock = match status.as_str() {
        submissions::QUEUED => decode(&json, "queued Fleet message")?,
        submissions::ADOPTED => match decode(&json, "adopted Fleet message")? {
            MessageBlock::User(message) => message,
            _ => return Err(conflict()),
        },
        _ => return Err(conflict()),
    };
    if !verified
        || message.id.as_str() != id
        || message.source != UserSource::Fleet
        || message.kind != InboundKind::Message
        || message.timestamp.is_none()
        || !matches!(message.content.as_slice(), [UserContentBlock::Text(block)] if block.text == text)
    {
        return Err(conflict());
    }
    Ok(Some((
        InboundSequence::new(sequence),
        message,
        status == submissions::ADOPTED,
    )))
}

fn accept_fleet_tx(
    store: &SqliteConversationStore,
    tx: &Transaction<'_>,
    draft: InboundDraft,
) -> Result<AcceptedInbound, ConversationStoreError> {
    let (Some(key), [UserContentBlock::Text(block)]) =
        (draft.correlation.as_deref(), draft.content.as_slice())
    else {
        return Err(ConversationStoreError::InvalidReference(
            "invalid Fleet delivery".into(),
        ));
    };
    let Some((sequence, message, adopted)) = fleet_receipt(tx, key, &block.text)? else {
        return insert_new_inbound(store, tx, draft);
    };
    Ok(AcceptedInbound {
        goal_observation: None,
        pending_observation: None,
        read_cut: reading::cut(tx, &store.conversation_id)?,
        sequence,
        transcript_cursor: if adopted {
            load_transcript_reference(tx, "message", message.id.as_str())?
        } else {
            None
        },
        message_id: message.id.clone(),
        message,
        retried: true,
    })
}

pub fn accept_inbound_tx(
    store: &SqliteConversationStore,
    transaction: &Transaction<'_>,
    draft: InboundDraft,
) -> Result<AcceptedInbound, ConversationStoreError> {
    if draft
        .content
        .iter()
        .any(|block| matches!(block, UserContentBlock::RuntimeArchive(_)))
    {
        return Err(ConversationStoreError::InvalidReference(
            "archive guidance requires a verified child report".into(),
        ));
    }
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
    insert_inbound_tx(store, transaction, draft)
}

#[allow(clippy::too_many_lines)]
pub(super) fn insert_inbound_tx(
    store: &SqliteConversationStore,
    transaction: &Transaction<'_>,
    draft: InboundDraft,
) -> Result<AcceptedInbound, ConversationStoreError> {
    reject_host_input(&draft)?;
    if draft.content.is_empty() {
        return Err(ConversationStoreError::EmptyContent);
    }

    if let Some(correlation) = draft.correlation.as_deref()
        && let Some((sequence, message_id, status)) =
            inbound_correlation(transaction, &store.conversation_id, correlation)?
    {
        let message = match status.as_str() {
            submissions::QUEUED => {
                load_pending_exact(transaction, InboundSequence::new(sequence))?
                    .ok_or_else(|| storage("correlated inbound is missing"))?
                    .message
            }
            submissions::DONE => {
                let record: String = transaction.query_row_cached(
                    "SELECT record FROM submissions WHERE conversation_id=rustx_conversation_row() AND channel='inbound' AND inbound_sequence=?1",
                    [sequence], |row| row.get(0),
                ).map_err(|error| crate::sqlite::sqlite_error(&error, "read collected result"))?;
                decode(&record, "collected result")?
            }
            submissions::ADOPTED => match load_message_tx(transaction, &message_id)? {
                MessageBlock::User(message) => message,
                _ => return Err(storage("correlated inbound is not a User message")),
            },
            _ => {
                return Err(ConversationStoreError::CorrelationConflict {
                    correlation: correlation.to_owned(),
                });
            }
        };
        let (same_intent, original_digest): (bool, Option<String>) = transaction.query_row_cached(
            "SELECT json_extract(record,'$.intent')=json_extract(?1,'$'),record->>'$.original_text_digest'
             FROM submissions WHERE conversation_id=rustx_conversation_row() AND channel='inbound' AND inbound_sequence=?2",
            params![encode(&draft.kind, "inbound intent")?, sequence], |row| Ok((row.get(0)?, row.get(1)?))
        ).map_err(|error| crate::sqlite::sqlite_error(&error, "compare inbound intent"))?;
        let same_content = match original_digest {
            Some(digest) => matches!(draft.content.first(), Some(UserContentBlock::Text(text))
                if blake3::hash(text.text.as_bytes()).to_string() == digest && draft.content[1..] == message.content[1..]),
            None => draft.content == message.content,
        };
        if draft
            .message_id
            .as_ref()
            .is_some_and(|id| id != &message_id)
            || message.id != message_id
            || draft.source != message.source
            || !same_intent
            || !same_content
            || (message.timestamp != Some(draft.timestamp)
                && !(draft.kind == InboundKind::Actionable
                    && matches!(draft.source, UserSource::Agent { .. })
                    && draft.message_id.is_none()))
        {
            return Err(ConversationStoreError::CorrelationConflict {
                correlation: correlation.to_owned(),
            });
        }
        let transcript_cursor = if matches!(message.kind, InboundKind::Context(_)) {
            None
        } else {
            load_transcript_reference(transaction, "message", message_id.as_str())?
        };
        return Ok(AcceptedInbound {
            goal_observation: None,
            pending_observation: observation_receipt::pending(
                transaction,
                &store.conversation_id,
                Some(sequence),
                None,
                None,
            ),
            read_cut: reading::cut(transaction, &store.conversation_id)?,
            sequence: InboundSequence::new(sequence),
            message_id,
            message,
            transcript_cursor,
            retried: true,
        });
    }
    insert_new_inbound(store, transaction, draft)
}

fn insert_new_inbound(
    store: &SqliteConversationStore,
    transaction: &Transaction<'_>,
    draft: InboundDraft,
) -> Result<AcceptedInbound, ConversationStoreError> {
    let current: i64 = transaction
        .query_row_cached(
            "SELECT (record->>'$.inbound_seq') FROM conversations WHERE rowid=rustx_conversation_row()",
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
    if draft.source == UserSource::Human
        && matches!(
            draft.kind,
            InboundKind::Inject | InboundKind::RequiredResult | InboundKind::Actionable
        )
    {
        return Err(storage("producer input requires a non-human producer"));
    }
    let resume = draft.source == UserSource::Human && draft.kind == InboundKind::Message;
    let intent = encode(&draft.kind, "inbound intent")?;
    let mut kind = draft.kind;
    if matches!(kind, InboundKind::RequiredResult | InboundKind::Actionable) {
        let busy: bool = transaction
            .query_row_cached(
                "SELECT EXISTS(SELECT 1 FROM json_each(record,'$.recovery.attempts')
                           WHERE value->>'$.started' > coalesce(record->>'$.inbound_recovered',0))
             FROM conversations WHERE rowid=rustx_conversation_row()",
                [],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, "read active attempt"))?;
        if draft.source == UserSource::Runtime
            && draft
                .correlation
                .as_deref()
                .is_some_and(|key| key.starts_with("background-terminal:"))
            && job_wakes(transaction)?.1 >= MAX_JOB_WAKES
        {
            kind = InboundKind::Inject;
        } else if !busy {
            kind = InboundKind::QueuedMessage;
        } else if kind == InboundKind::Actionable {
            kind = InboundKind::Message;
        }
    }
    let message = UserMessageBlock {
        id: message_id.clone(),
        content: draft.content,
        source: draft.source,
        kind,
        timestamp: Some(draft.timestamp),
    };
    let json = encode(&message, "inbound")?;
    let insert = if message.source == UserSource::Fleet {
        "INSERT INTO submissions(conversation_id,channel,inbound_sequence,correlation,status,record)
         VALUES(rustx_conversation_row(),'inbound',?1,?2,'queued',json_set(?3,'$.intent',json(?4),'$.fleet_verified',1))"
    } else {
        "INSERT INTO submissions(conversation_id,channel,inbound_sequence,correlation,status,record)
         VALUES(rustx_conversation_row(),'inbound',?1,?2,'queued',json_set(?3,'$.intent',json(?4)))"
    };
    transaction
        .execute_cached(
            insert,
            params![next, draft.correlation.as_deref(), json, intent],
        )
        .map_err(|error| map_insert_error(&error, &message_id))?;
    transaction
        .execute_cached(
            "UPDATE conversations SET record=json_set(CASE WHEN ?2 THEN json_remove(record,'$.admission_stopped') ELSE record END,
                '$.inbound_seq',?1,'$.pending_count',(record->>'$.pending_count')+1) WHERE rowid=rustx_conversation_row()",
            params![next, resume],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error,format!("update inbound sequence: {error}")))?;
    Ok(AcceptedInbound {
        goal_observation: None,
        pending_observation: observation_receipt::pending(
            transaction,
            &store.conversation_id,
            Some(sequence),
            None,
            None,
        ),
        read_cut: reading::cut(transaction, &store.conversation_id)?,
        sequence: InboundSequence::new(sequence),
        message_id,
        message,
        transcript_cursor: None,
        retried: false,
    })
}

pub(super) fn mark_producer_delivery_done(
    tx: &Connection,
    correlation: &str,
) -> Result<bool, ConversationStoreError> {
    let changed = tx
        .execute_cached(
            concat!(
                "UPDATE submissions SET status='done' WHERE ",
                queued!(),
                " AND correlation=?1 AND record->>'$.source' IS NOT 'human'"
            ),
            [correlation],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, "collect producer result"))?;
    if changed == 0 {
        return Ok(false);
    }
    tx.execute_cached(
        "UPDATE conversations SET record=json_set(record,'$.pending_count',(record->>'$.pending_count')-1,
             '$.mutation',(record->>'$.mutation')+1) WHERE rowid=rustx_conversation_row()", [],
    ).map_err(|error| crate::sqlite::sqlite_error(&error, "update collected result count"))?;
    Ok(true)
}

fn inbound_correlation(
    connection: &Connection,
    conversation: &ConversationId,
    correlation: &str,
) -> Result<Option<(u64, MessageId, String)>, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT inbound_sequence, json_extract(record, '$.id'), status FROM submissions
             WHERE conversation_id=(SELECT id FROM conversations WHERE key=?1) AND channel='inbound' AND correlation=?2",
            params![conversation.as_str(), correlation],
            |row| {
                Ok((
                    row.get(0)?,
                    MessageId::new(row.get::<_, String>(1)?),
                    row.get(2)?,
                ))
            },
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, "inbound correlation"))
}

pub fn pending_message_exists(
    connection: &Connection,
    message_id: &MessageId,
) -> Result<bool, ConversationStoreError> {
    connection
        .query_row_cached(
            concat!(
                "SELECT EXISTS(SELECT 1 FROM submissions WHERE ",
                queued!(),
                " AND json_extract(record, '$.id')=?1)"
            ),
            [message_id.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, "pending message identity"))
}

pub fn pending_message(
    connection: &Connection,
    message_id: &str,
) -> Result<Option<UserMessageBlock>, ConversationStoreError> {
    let record: Option<String> = connection
        .query_row_cached(
            concat!(
                "SELECT record FROM submissions WHERE ",
                queued!(),
                " AND json_extract(record, '$.id')=?1"
            ),
            [message_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, "pending message lookup"))?;
    record
        .map(|record| decode(&record, "inbound submission"))
        .transpose()
}

pub fn load_pending_rows(
    connection: &Connection,
) -> Result<Vec<PendingInboundItem>, ConversationStoreError> {
    load_pending_ordered(connection, None)
}

fn pending_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PendingInboundItem> {
    let sequence = InboundSequence::new(read_sequence(row.get(0)?)?);
    let json: String = row.get(1)?;
    let message: UserMessageBlock = serde_json::from_str(&json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let correlation: Option<String> = row.get(2)?;
    let intent: Option<String> = row.get(4)?;
    let trigger = match intent.as_deref() {
        Some("required_result") => Some(ProducerTrigger::Continuation),
        Some("actionable") if matches!(message.source, UserSource::Session { .. }) => None,
        Some("actionable") => Some(ProducerTrigger::Actionable),
        Some("inject") => Some(ProducerTrigger::Information),
        Some("queued_message") if message.source == UserSource::Runtime => {
            Some(ProducerTrigger::ScheduledPrompt)
        }
        _ => None,
    };
    Ok(PendingInboundItem {
        delivery: trigger.map(|trigger| ProducerDelivery {
            trigger,
            correlation: correlation.clone(),
        }),
        revision: row.get(3)?,
        sequence,
        message_id: message.id.clone(),
        message,
        transcript_cursor: None,
        correlation,
    })
}

macro_rules! select_pending {
    () => {
        select_pending!(" INDEXED BY submissions_queued")
    };
    ($index:literal) => {
        concat!("SELECT inbound_sequence,record,correlation,coalesce(json_extract(record,'$.revision'),0), record->>'$.intent' FROM submissions", $index, " WHERE ", queued!())
    };
}

fn load_pending_ordered(
    connection: &Connection,
    through: Option<InboundSequence>,
) -> Result<Vec<PendingInboundItem>, ConversationStoreError> {
    let sql = match through {
        None => concat!(select_pending!(), " ORDER BY inbound_sequence"),
        Some(_) => concat!(
            select_pending!(),
            " AND inbound_sequence<=?1
             ORDER BY json_extract(record, '$.kind') IS 'queued_message', ",
            promotion_order!()
        ),
    };
    let mut statement = connection
        .prepare_cached(sql)
        .map_err(|error| crate::sqlite::sqlite_error(&error, "load pending"))?;
    statement
        .query_map(
            rusqlite::params_from_iter(through.map(InboundSequence::get)),
            pending_row,
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, "pending query"))?
        .map(|row| row.map_err(|error| crate::sqlite::sqlite_error(&error, "pending row")))
        .collect()
}

pub fn load_pending_exact(
    connection: &Connection,
    sequence: InboundSequence,
) -> Result<Option<PendingInboundItem>, ConversationStoreError> {
    connection
        .query_row_cached(
            concat!(select_pending!(), " AND inbound_sequence=?1"),
            [sequence.get()],
            pending_row,
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, "pending item"))
}

pub fn followup_rows(
    connection: &Connection,
    offset: u64,
    through: u64,
    limit: usize,
) -> Result<(u64, Vec<PendingInboundItem>), ConversationStoreError> {
    macro_rules! followups {
        () => {
            concat!(
                " AND record->>'$.kind'='queued_message' AND ",
                promotion_position!(),
                "<=?1"
            )
        };
    }
    let total = connection
        .query_row_cached(
            concat!(
                "SELECT count(*) FROM submissions WHERE ",
                queued!(),
                followups!()
            ),
            [through],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, "followup count"))?;
    if offset >= total {
        return Ok((total, Vec::new()));
    }
    let mut statement = connection
        .prepare_cached(concat!(
            select_pending!(""),
            followups!(),
            " ORDER BY ",
            promotion_order!(),
            " LIMIT ?2 OFFSET ?3"
        ))
        .map_err(|error| crate::sqlite::sqlite_error(&error, "followup page"))?;
    let rows = statement
        .query_map(params![through, limit, offset], pending_row)
        .map_err(|error| crate::sqlite::sqlite_error(&error, "followup query"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| crate::sqlite::sqlite_error(&error, "followup row"))?;
    Ok((total, rows))
}

pub fn pending_observation_rows(
    connection: &Connection,
    after: u64,
    through: u64,
    limit: usize,
) -> Result<Vec<PendingInboundItem>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(concat!(
            select_pending!(),
            " AND inbound_sequence>?1 AND inbound_sequence<=?2 ORDER BY inbound_sequence LIMIT ?3"
        ))
        .map_err(|error| crate::sqlite::sqlite_error(&error, "pending page"))?;
    statement
        .query_map(params![after, through, limit], pending_row)
        .map_err(|error| crate::sqlite::sqlite_error(&error, "pending query"))?
        .map(|row| row.map_err(|error| crate::sqlite::sqlite_error(&error, "pending row")))
        .collect()
}

pub fn load_pending_until(
    transaction: &Transaction<'_>,
    watermark: InboundSequence,
) -> Result<Vec<PendingInboundItem>, ConversationStoreError> {
    load_pending_ordered(transaction, Some(watermark))
}

impl SqliteConversationStore {
    #[allow(clippy::too_many_lines)]
    pub(super) fn mutate_pending(
        &self,
        expected: &crate::PendingInboundRef,
        text: Option<&str>,
        submission_key: Option<&str>,
        revoke_peer: bool,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        use crate::PendingMutationOutcome as Outcome;
        let store = self.clone();
        let expected = expected.clone();
        let text = text.map(str::to_owned);
        let submission_key = submission_key.map(str::to_owned);
        self.write_batch(move |transaction| {
            let expected = &expected;
            let text = text.as_deref();
            let submission_key = submission_key.as_deref();
            #[cfg(any(test, feature = "test-hooks"))]
            if let Some(probe) = store
                .pending_mutation_transaction_probe
                .lock()
                .unwrap()
                .take()
            {
                probe();
            }
            let revision: Option<u64> = transaction
                .query_row(
                    concat!(
                        "SELECT coalesce(json_extract(record,'$.revision'),0) FROM submissions WHERE ",
                        queued!(),
                        " AND inbound_sequence=?1"
                    ),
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
            let Some(mut item) = load_pending_exact(transaction, expected.sequence)? else {
                return Ok(Outcome::NotPending);
            };
            if revoke_peer {
                if !matches!(item.message.source, UserSource::Session {..}) {
                    return Ok(Outcome::InvalidItem);
                }
            } else if !text.map_or_else(|| item.is_user_mutable(), |text| item.can_edit_text(text)) {
                return Ok(Outcome::InvalidItem);
            }
            if let Some(text) = text {
                rewrite_pending_body(transaction, &mut item, text)?;
                if let Some(key) = submission_key {
                    store.finish_submission(
                        transaction,
                        key,
                        Some(&item.message.content),
                        Some(expected),
                        None,
                    )?;
                }
            } else {
                transaction
                    .execute_cached(
                        concat!(
                            "UPDATE submissions SET status='removed', record=CASE WHEN correlation GLOB 'peer:*' THEN record ELSE json_object('id',json_extract(record,'$.id')) END WHERE ",
                            queued!(),
                            " AND inbound_sequence=?1"
                        ),
                        [expected.sequence.get()],
                    )
                    .map_err(|error| crate::sqlite::sqlite_error(&error, "remove pending inbound"))?;
                transaction
                    .execute(
                        "UPDATE conversations SET record=json_set(record,'$.pending_count',(record->>'$.pending_count')-1) WHERE rowid=rustx_conversation_row()",
                        [],
                    )
                    .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
            }
            transaction.execute("UPDATE conversations SET record=json_set(record,'$.mutation',(record->>'$.mutation')+1) WHERE rowid=rustx_conversation_row()", [])
                .map_err(|error| crate::sqlite::sqlite_error(&error,format!("reading mutation: {error}")))?;
            let read_cut = reading::cut(transaction, &store.conversation_id)?;
            let pending_observation = observation_receipt::pending(
                transaction,
                &store.conversation_id,
                text.map(|_| expected.sequence.get()),
                text.is_none().then_some(expected.sequence.get()),
                None,
            );
            Ok(Outcome::Applied {
                read_cut,
                pending_observation,
            })
        })
    }

    pub(super) fn steer_pending_rows(
        &self,
        scope: &crate::PendingSteerScope,
    ) -> Result<crate::PendingMutationOutcome, ConversationStoreError> {
        use crate::PendingMutationOutcome as Outcome;
        use crate::PendingSteerScope;
        let store = self.clone();
        let scope = scope.clone();
        self.write_batch(move |transaction| {
            let scope = &scope;
            let mut rows = match scope {
                PendingSteerScope::Row { expected } => {
                    let revision: Option<u64> = transaction
                        .query_row(
                            concat!("SELECT coalesce(json_extract(record,'$.revision'),0) FROM submissions WHERE ", queued!(), " AND inbound_sequence=?1"),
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
                    let Some(item) = load_pending_exact(transaction, expected.sequence)? else {
                        return Ok(Outcome::NotPending);
                    };
                    if !queue_row_steerable(&item) {
                        return Ok(Outcome::InvalidItem);
                    }
                    vec![item]
                }
                PendingSteerScope::All { through } => load_pending_rows(transaction)?
                    .into_iter()
                    .filter(|item| item.sequence <= *through && queue_row_steerable(item))
                    .collect(),
            };
            if !rows.is_empty() {
                for item in &mut rows {
                    reclassify_queued_row(transaction, item)?;
                }
                transaction
                    .execute(
                        "UPDATE conversations SET record=json_set(record,'$.mutation',(record->>'$.mutation')+1) WHERE rowid=rustx_conversation_row()",
                        [],
                    )
                    .map_err(|error| {
                        crate::sqlite::sqlite_error(
                            &error,
                            format!("reading mutation: {error}"),
                        )
                    })?;
            }
            let read_cut = reading::cut(transaction, &store.conversation_id)?;
            let pending_observation =
                observation_receipt::pending(transaction, &store.conversation_id, None, None, None);
            Ok(Outcome::Applied {
                read_cut,
                pending_observation,
            })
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
) -> Result<(), ConversationStoreError> {
    let revision = item
        .revision
        .checked_add(1)
        .filter(|value| i64::try_from(*value).is_ok())
        .ok_or(ConversationStoreError::SequenceExhausted)?;
    let updated = transaction
        .execute_cached(
            concat!(
                "UPDATE submissions SET record=(
                     SELECT json_set(submissions.record, '$.kind', 'message', '$.revision', ?1,
                                      '$.promoted_after', record->>'$.inbound_seq',
                                      '$.promotion_revision', record->>'$.mutation')
                     FROM conversations WHERE rowid=rustx_conversation_row())
                 WHERE ",
                queued!(),
                " AND inbound_sequence=?2 AND coalesce(json_extract(record,'$.revision'),0)=?3
                   AND json_extract(record,'$.kind')='queued_message'"
            ),
            params![revision, item.sequence.get(), item.revision],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, "pending steer"))?;
    if updated != 1 {
        return Err(ConversationStoreError::InvalidReference(
            "pending steer changed a different row".into(),
        ));
    }
    Ok(())
}

const MAX_JOB_WAKES: i64 = 8;

// Tie the count to the latest adopted human message. A normal turn doesn't
// need to touch the counter, and pending or retracted input can't reset it.
fn job_wakes(tx: &Connection) -> Result<(i64, i64), ConversationStoreError> {
    tx.query_row_cached(
        "SELECT coalesce((SELECT message_ordinal FROM entries INDEXED BY entries_first_human_idx
                          WHERE conversation_id=rustx_conversation_row() AND ordinary_human=1
                          ORDER BY message_ordinal DESC LIMIT 1),-1),
                record->>'$.job_wake_human',coalesce(record->>'$.job_wakes',0)
         FROM conversations WHERE rowid=rustx_conversation_row()",
        [],
        |row| {
            let human = row.get(0)?;
            let previous: Option<i64> = row.get(1)?;
            Ok((
                human,
                if previous == Some(human) {
                    row.get(2)?
                } else {
                    0
                },
            ))
        },
    )
    .map_err(|error| crate::sqlite::sqlite_error(&error, "read Job wakes"))
}

pub(super) fn record_job_wake(tx: &Connection) -> Result<(), ConversationStoreError> {
    let (human, count) = job_wakes(tx)?;
    tx.execute_cached(
        "UPDATE conversations SET record=json_set(record,'$.job_wake_human',?1,'$.job_wakes',?2)
         WHERE rowid=rustx_conversation_row()",
        params![human, count + 1],
    )
    .map_err(|error| crate::sqlite::sqlite_error(&error, "record Job wake"))?;
    if count + 1 >= MAX_JOB_WAKES {
        // Receipts after the selected watermark may already be queued.
        tx.execute_cached(
            concat!("UPDATE submissions SET record=json_set(record,'$.kind','inject') WHERE ",
                queued!(), " AND record->>'$.kind'='queued_message' AND correlation GLOB 'background-terminal:*'"),
            [],
        ).map_err(|error| crate::sqlite::sqlite_error(&error, "defer remaining Job wakes"))?;
    }
    Ok(())
}

pub(super) fn append_unconsumed_results_to_queue(
    transaction: &Transaction<'_>,
) -> Result<(), ConversationStoreError> {
    let converted = transaction
        .execute_cached(
            concat!(
                "UPDATE submissions SET record=(SELECT json_set(submissions.record,
                '$.kind','queued_message','$.promoted_after',record->>'$.inbound_seq',
                '$.promotion_revision',record->>'$.mutation')
                FROM conversations WHERE rowid=rustx_conversation_row())
             WHERE ",
                queued!(),
                " AND record->>'$.kind' IN ('required_result','message') AND record->>'$.intent' IN ('required_result','actionable')"
            ),
            [],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, "queue unconsumed results"))?;
    if converted > 0 {
        transaction.execute_cached(
            "UPDATE conversations SET record=json_set(record,'$.mutation',(record->>'$.mutation')+1) WHERE rowid=rustx_conversation_row()",
            [],
        ).map_err(|error| crate::sqlite::sqlite_error(&error, "advance converted result revision"))?;
    }
    Ok(())
}

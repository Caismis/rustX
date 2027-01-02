//! The Pending Inbound Inbox and Goal domain: acceptance, adoption, and exact
//! pending mutation, each committed in the caller's single transaction.

use crate::sqlite::statements::FixedStatements;
mod peer;
#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "test-hooks"))]
use super::AdmissionFaultOperation;
use super::canonical::ledger::{ledger_message_exists, load_message_tx, load_transcript_reference};
use super::journal::reference::validate_subagent_terminal_publication;
use super::journal::{find_event_by_id, persist_event_tx};
use super::{
    Session, decode, encode, map_insert_error, observation_receipt, read_sequence, reading,
    seq_to_i64, storage,
};
use crate::inbound::InboundSequence;
use crate::inbox::{InboundAcceptance, Submitted};
use crate::observation::NativeObservationBatch;
use crate::process_death;
use crate::{AcceptedInbound, InboundDraft, PendingBatch, PendingInboundItem, StoreError};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, Transaction, params};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{ConversationId, EventId, MessageId};
use rustx_transcript::message::types::{
    InboundKind, MessageBlock, ProducerDelivery, ProducerTrigger, UserContentBlock,
    UserMessageBlock, UserSource,
};
use std::sync::Arc;

use crate::records::sql::{promotion_order, promotion_position};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReceiptPolicy {
    NewInput,
    Producer,
    Fleet,
}

impl ReceiptPolicy {
    fn validate(self, draft: &InboundDraft) -> Result<(), StoreError> {
        if self == Self::Fleet {
            return validate_fleet_input(draft);
        }
        if self == Self::NewInput
            && (draft.source != UserSource::Human || draft.correlation.is_none())
        {
            return Err(StoreError::InvalidReference(
                "expected a keyed human input".into(),
            ));
        }
        reject_unaccounted_goal(draft)?;
        validate_submission(draft)
    }
}

macro_rules! queued {
    () => {
        "conversation_id=rustx_conversation_row()
         AND channel='inbound' AND status='queued'"
    };
}
pub(super) use queued;

macro_rules! runnable {
    () => {
        concat!(
            "EXISTS(SELECT 1 FROM submissions INDEXED BY submissions_queued WHERE ",
            queued!(),
            " AND (record->>'$.kind' IN ('message','queued_message') OR json_type(record,'$.kind.goal_continuation') IS NOT NULL))"
        )
    }
}

#[allow(clippy::missing_errors_doc)]
impl Session {
    /// Start MCP's first-submission deadline for accepted work, including work
    /// that cannot run until a retry delay or an earlier claim expires.
    pub fn has_accepted_submission(&self) -> Result<bool, StoreError> {
        self.lock()?
            .query_row_cached(
                "SELECT record->>'$.pending_count'>0 OR task IS NOT NULL OR EXISTS(
                SELECT 1 FROM tasks INDEXED BY tasks_open
                WHERE conversation_id=rustx_conversation_row() AND kind='scheduled_start'
                  AND status<>'terminal' AND status='pending')
             FROM conversations WHERE id=rustx_conversation_row()",
                [],
                |row| row.get(0),
            )
            .map_err(|error| super::sqlite_error(&error, "accepted submission"))
    }

    pub fn has_runnable_input(&self) -> Result<bool, StoreError> {
        self.lock()?
            .query_row_cached(
                concat!(
                    "SELECT task IS NOT NULL OR ",
                    runnable!(),
                    " FROM conversations WHERE id=rustx_conversation_row()"
                ),
                [],
                |row| row.get(0),
            )
            .map_err(|error| super::sqlite_error(&error, "pending input"))
    }

    /// Only a scheduler with a local binding asks for a start. Never fetch
    /// its contract or the pending message bodies just to select an owner.
    pub fn dispatch_state(
        &self,
        schedule_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<crate::work::DispatchState, StoreError> {
        let (admission, received, scheduled, task,next_attempt) = self.lock()?.query_row_cached(
            concat!(
                "SELECT record->>'$.admission_pause' IS NOT NULL,
                 CASE WHEN record->>'$.pending_count'>0 THEN ", runnable!(), " ELSE 0 END,
                 record->>'$.inbound_seq',
                 CASE WHEN ?1 IS NOT NULL THEN (
                   SELECT record FROM tasks INDEXED BY tasks_open
                    WHERE conversation_id=rustx_conversation_row() AND kind='scheduled_start' AND status<>'terminal'
                      AND (status='running' OR (status='pending' AND (
                          record->>'$.state.retry_after' IS NULL OR
                          julianday(record->>'$.state.retry_after') <= julianday(?1/1000.0, 'unixepoch'))))
                    ORDER BY status='running' DESC,due_at,task_key LIMIT 1)
                 END,", super::work::task_columns!(), ",coalesce(attempt_ordinal+1,0) FROM conversations WHERE id=rustx_conversation_row()"
            ),
            [schedule_at.map(|now| now.timestamp_millis())],
            |row| Ok((rustx_kernel::Admission {
                stopped: row.get(0)?, inbox: row.get(1)?,
            }, row.get(2)?, row.get::<_, Option<String>>(3)?,super::work::read_task(row,4)?,row.get(13)?)),
        ).map_err(|error| super::sqlite_error(&error, format!("dispatch state: {error}")))?;
        Ok(crate::work::DispatchState {
            task: task?,
            next_attempt,
            admission,
            received,
            scheduled: scheduled
                .map(|value| decode(&value, "scheduled start"))
                .transpose()?,
        })
    }
}

impl Session {
    fn start_adopted(
        &self,
        transaction: &crate::sqlite::WriteTx<'_, '_>,
        adopted: crate::AdoptedBatch,
        mut tail: super::journal::JournalTail,
        attempt_id: rustx_identity::AttemptId,
        timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Result<crate::inbox::AttemptStart, StoreError> {
        let attempt = RuntimeEventEnvelope {
            event_id: EventId::new(""),
            sequence: 0,
            observation: None,
            tool_occurrence: None,
            conversation_id: self.conversation_id.clone(),
            attempt_id: Some(attempt_id.clone()),
            turn_id: None,
            timestamp,
            event: RuntimeEvent::AttemptStarted {
                attempt_id: attempt_id.clone(),
            },
        };
        let turn = RuntimeEventEnvelope {
            turn_id: Some(rustx_identity::TurnId::new("1")),
            event: RuntimeEvent::TurnStarted,
            ..attempt.clone()
        };
        let events = super::attempt_start::insert(
            self,
            transaction,
            &mut tail,
            attempt,
            turn,
            Some(&adopted),
        )?;
        let ready = crate::claim::Ready {
            goal: crate::inbox::admitted_goal(&adopted.items),
            attempt: attempt_id,
            input: adopted
                .items
                .iter()
                .map(|item| item.message_id.clone())
                .collect(),
            closed_turn: 0,
            malformed_batches: 0,
            stop: None,
            action: crate::claim::Action::Prepare,
        };
        Ok(crate::inbox::AttemptStart {
            adopted,
            events,
            ready,
        })
    }

    /// Claim a pending batch and commit the first runnable step in one transaction.
    pub fn start_pending(
        &self,
        watermark: InboundSequence,
        attempt: rustx_identity::AttemptId,
        timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<crate::inbox::AttemptStart>, StoreError> {
        let store = self.clone();
        let start = self.write_batch(move |tx| {
            let (adopted, tail) = store.stage_pending(tx, watermark, None, false)?;
            if adopted.items.is_empty() {
                return Ok(None);
            }
            let start = store.start_adopted(tx, adopted, tail, attempt, timestamp)?;
            process_death::reach("before:adopt_pending_batch");
            Ok(Some(start))
        })?;
        if let Some(start) = &start {
            process_death::reach("after:adopt_pending_batch");
            super::attempt_start::after_commit(&start.events);
        }
        Ok(start)
    }

    fn accept_for_attempt(
        &self,
        draft: InboundDraft,
        schedules: bool,
        policy: ReceiptPolicy,
    ) -> Result<Submitted, StoreError> {
        policy.validate(&draft)?;
        if draft.kind != InboundKind::Message {
            return Err(storage("direct admission requires a steering message"));
        }
        let store = self.clone();
        let submitted = self.write_batch(move |tx| {
            let existing = check_receipt(&store, tx, &draft, policy)?;
            let result = store.admit(tx, draft, existing, schedules)?;
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&store.fail_accept_remaining) {
                return Err(storage("fault injected: accept commit"));
            }
            process_death::reach("before:accept_inbound");
            if matches!(result, Submitted::Started(..)) {
                process_death::reach("before:adopt_pending_batch");
            }
            Ok(result)
        })?;
        process_death::reach("after:accept_inbound");
        if let Submitted::Started(_, start) = &submitted {
            process_death::reach("after:adopt_pending_batch");
            super::attempt_start::after_commit(&start.events);
        }
        Ok(submitted)
    }

    fn admit(
        &self,
        tx: &crate::sqlite::WriteTx<'_, '_>,
        draft: InboundDraft,
        existing: Option<AcceptedInbound>,
        schedules: bool,
    ) -> Result<Submitted, StoreError> {
        let timestamp = draft.timestamp;
        if let Some(receipt) = existing {
            return Ok(Submitted::Accepted(Box::new(receipt)));
        }
        let (tail, next, occupied, claimed) = tx
            .query_row_cached(
                concat!(
                    "SELECT ",
                    super::journal::tail_columns!(),
                    ",coalesce(c.attempt_ordinal+1,0),c.task IS NOT NULL,
                 CASE WHEN ?1 THEN EXISTS(SELECT 1 FROM tasks INDEXED BY tasks_open
                     WHERE conversation_id=c.id AND kind='scheduled_start' AND status<>'terminal'
                       AND status='running') ELSE 0 END
                 FROM conversations c WHERE c.id=rustx_conversation_row()"
                ),
                [schedules],
                |row| {
                    Ok((
                        super::journal::JournalTail::from_row(row)?,
                        row.get(22)?,
                        row.get::<_, bool>(23)?,
                        row.get::<_, bool>(24)?,
                    ))
                },
            )
            .map_err(|error| super::sqlite_error(&error, "submit foreground input"))?;
        let action = rustx_kernel::dispatch(
            rustx_kernel::Admission {
                inbox: true,
                stopped: tail.user_paused && draft.source != UserSource::Human,
            },
            if occupied {
                rustx_kernel::Foreground::Runnable
            } else {
                rustx_kernel::Foreground::Vacant
            },
            if claimed {
                rustx_kernel::Schedule::Claimed
            } else {
                rustx_kernel::Schedule::None
            },
        );
        if action != rustx_kernel::Dispatch::Inbox {
            return insert_new_inbound(self, tx, draft)
                .map(Box::new)
                .map(Submitted::Accepted);
        }
        let attempt = rustx_identity::AttemptId::for_conversation(&self.conversation_id, next);
        if tail.pending_count == 0 {
            let item = submit_direct(tx, &self.conversation_id, draft, &tail)?;
            let receipt = InboundAcceptance {
                message_id: item.message_id.clone(),
                inbound_sequence: item.sequence,
            };
            let (adopted, tail) = self.stage_inbound(
                tx,
                tail,
                item.sequence,
                None,
                vec![item],
                Some(receipt.inbound_sequence.get()),
            )?;
            let start = self.start_adopted(tx, adopted, tail, attempt, timestamp)?;
            return Ok(Submitted::Started(receipt, Box::new(start)));
        }
        let accepted = insert_new_inbound(self, tx, draft)?;
        let (adopted, tail) = self.stage_pending(tx, accepted.sequence, None, false)?;
        if adopted.items.is_empty() {
            return Ok(Submitted::Accepted(Box::new(accepted)));
        }
        let receipt = InboundAcceptance {
            message_id: accepted.message_id,
            inbound_sequence: accepted.sequence,
        };
        let start = self.start_adopted(tx, adopted, tail, attempt, timestamp)?;
        Ok(Submitted::Started(receipt, Box::new(start)))
    }
}

impl Session {
    pub fn lookup_inbound(
        &self,
        correlation: &str,
    ) -> Result<Option<crate::inbox::InboundAcceptance>, StoreError> {
        let connection = self.lock()?;
        Ok(inbound_correlation(&connection, correlation, false)?
            .receipt
            .map(
                |(sequence, message_id, _)| crate::inbox::InboundAcceptance {
                    message_id,
                    inbound_sequence: InboundSequence::new(sequence),
                },
            ))
    }

    /// Read both sides of hook admission at one SQLite snapshot.
    pub fn lookup_submission(
        &self,
        correlation: &str,
    ) -> Result<
        (
            Option<InboundAcceptance>,
            Option<crate::hooks::HookSubmissionStatus>,
        ),
        StoreError,
    > {
        let (receipt, gate) = self.lock()?.query_row_cached(
            "SELECT inbound_sequence, record->>'$.id',
                (SELECT record->'$.status' FROM submissions
                 WHERE conversation_id=rustx_conversation_row() AND channel='hook' AND correlation=?1)
             FROM (SELECT 1) LEFT JOIN submissions ON conversation_id=rustx_conversation_row()
                  AND channel='inbound' AND correlation=?1",
            [correlation], |row| {
                let receipt = match row.get::<_,Option<u64>>(0)? {
                    Some(sequence) => Some(InboundAcceptance {
                        message_id:MessageId::new(row.get::<_,String>(1)?),
                        inbound_sequence:InboundSequence::new(sequence),
                    }),
                    None=>None,
                };
                Ok((receipt,row.get::<_,Option<String>>(2)?))
            },
        ).map_err(|error| crate::sqlite::sqlite_error(&error,"lookup submission"))?;
        Ok((
            receipt,
            gate.map(|record| decode(&record, "hook status"))
                .transpose()?,
        ))
    }

    /// Current Goal state, independent of history and Event Journal.
    pub fn load_goal(&self) -> Result<Option<rustx_transcript::goal::GoalSnapshot>, StoreError> {
        read_goal(&*self.lock()?, &self.conversation_id)
    }
    /// One authoritative Goal mutation, validated and revisioned atomically.
    /// Rejections and successful no-ops have no observation receipt.
    pub fn write_goal(
        &self,
        write: rustx_events::goal_lifecycle::GoalWrite,
    ) -> Result<
        (
            rustx_events::goal_lifecycle::GoalResult,
            Option<Arc<crate::GoalObservationReceipt>>,
        ),
        StoreError,
    > {
        let store = self.clone();
        self.write_batch(move |tx| {
            let previous = read_goal(tx, &store.conversation_id)?;
            store.write_goal_tx(tx, previous, write)
        })
    }

    /// Stop the attempt even if its goal was superseded. A failed journal
    /// write rolls back both changes.
    pub fn stop_goal_round(
        &self,
        expected: rustx_transcript::goal::GoalRef,
    ) -> Result<
        Option<(
            rustx_transcript::goal::GoalSnapshot,
            Arc<crate::GoalObservationReceipt>,
        )>,
        StoreError,
    > {
        let store = self.clone();
        self.write_batch(move |tx| {
            Self::stop_admission_tx(tx)?;
            let previous = read_goal(tx, &store.conversation_id)?;
            if !previous.as_ref().is_some_and(|g| {
                g.phase == rustx_transcript::goal::GoalPhase::Active && g.reference == expected
            }) {
                return Ok(None);
            }
            let (result, receipt) = store.write_goal_tx(
                tx,
                previous,
                rustx_events::goal_lifecycle::GoalWrite::Mutate {
                    expected,
                    mutation: rustx_events::goal_lifecycle::GoalMutation::Pause,
                },
            )?;
            let goal =
                result.map_err(|rejection| StoreError::InvalidReference(rejection.reason))?;
            Ok(receipt.map(|receipt| (goal, receipt)))
        })
    }

    fn write_goal_tx(
        &self,
        tx: &super::WriteTx<'_, '_>,
        previous: Option<rustx_transcript::goal::GoalSnapshot>,
        write: rustx_events::goal_lifecycle::GoalWrite,
    ) -> Result<
        (
            rustx_events::goal_lifecycle::GoalResult,
            Option<Arc<crate::GoalObservationReceipt>>,
        ),
        StoreError,
    > {
        let change = write.change();
        let result = rustx_events::goal_lifecycle::transition(previous.as_ref(), write);
        let mut receipt = None;
        if let Ok(goal) = &result
            && previous.as_ref() != Some(goal)
        {
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&self.fail_event_remaining) {
                return Err(storage("fault injected: Goal journal commit"));
            }
            let event = persist_event_tx(
                &self.conn,
                tx,
                &self.conversation_id,
                rustx_events::goal_lifecycle::journal_envelope(
                    &self.conversation_id,
                    rustx_transcript::goal::GoalFact::Written {
                        previous: previous.map(|g| g.reference),
                        current: goal.reference.clone(),
                        phase: goal.phase,
                        change,
                    },
                ),
            )?
            .event;
            if change == rustx_transcript::goal::GoalChange::Block {
                crate::records::documents::create_document_base(
                    tx,
                    self.conversation_id.as_str(),
                    "goal_blocker",
                    &format!("{}:{}", goal.reference.id, goal.reference.revision),
                    Some(event.sequence),
                    &encode(&goal.blocked_reason, "Goal blocker")?,
                )?;
            }
            save_goal(tx, &self.conversation_id, goal, event.sequence)?;
            receipt = Some(Arc::new(crate::GoalObservationReceipt {
                view: rustx_observation::goal::ViewGoal::from_native(Some(goal)),
                native: event
                    .observation
                    .and_then(|ephemeral| ephemeral.as_arc::<NativeObservationBatch>()),
                pending: None,
            }));
        }
        Ok((result, receipt))
    }
    /// Atomically CAS Goal accounting and accept ordinary pending inbound.
    /// Pending inbound or stale state wins without consuming a round.
    pub fn accept_goal_round(
        &self,
        expected: &rustx_transcript::goal::GoalRef,
        draft: InboundDraft,
    ) -> Result<Option<AcceptedInbound>, StoreError> {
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
                .query_row_cached(concat!("SELECT ", runnable!()), [], |row| row.get(0))
                .map_err(|error| {
                    crate::sqlite::sqlite_error(&error, format!("Goal pending probe: {error}"))
                })?;
            if pending {
                return Ok(None);
            }
            if draft.source != UserSource::Runtime
                || draft.kind != InboundKind::GoalContinuation(expected.clone())
            {
                return Err(StoreError::InvalidReference(
                    "Goal admission requires its exact typed runtime trigger".to_owned(),
                ));
            }
            goal.autonomous_rounds_consumed = goal
                .autonomous_rounds_consumed
                .checked_add(1)
                .ok_or(StoreError::SequenceExhausted)?;
            goal.reference.revision = goal
                .reference
                .revision
                .checked_add(1)
                .ok_or(StoreError::SequenceExhausted)?;
            let mut accepted = accept_inbound_tx(&store, tx, draft)?;
            if accepted.retried {
                return Err(StoreError::InvalidReference(
                    "Goal round identity already accepted".to_owned(),
                ));
            }
            if goal.autonomous_rounds_consumed == goal.autonomous_round_budget {
                goal.activation = rustx_transcript::goal::GoalActivation::Disarmed;
            }
            goal.last_round_message_id = Some(accepted.message_id.clone());
            let event = persist_event_tx(
                &store.conn,
                tx,
                &store.conversation_id,
                rustx_events::goal_lifecycle::journal_envelope(
                    &store.conversation_id,
                    rustx_transcript::goal::GoalFact::RoundAdmitted {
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
            refresh_pending_receipt(tx, &store, &mut accepted)?;
            accepted.goal_observation = Some(Arc::new(crate::GoalObservationReceipt {
                view: rustx_observation::goal::ViewGoal::from_native(Some(&goal)),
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
    /// User pause keeps non-human arrivals queued. Passive input may need
    /// request-time adoption. Retries return the existing receipt.
    pub fn accept_and_start_attempt(
        &self,
        draft: InboundDraft,
        schedules: bool,
    ) -> Result<Submitted, StoreError> {
        self.accept_for_attempt(draft, schedules, ReceiptPolicy::Producer)
    }
    /// Public input IDs are single use. A caller with a lost receipt uses lookup.
    pub fn start_input(
        &self,
        draft: InboundDraft,
        schedules: bool,
    ) -> Result<Submitted, StoreError> {
        self.accept_for_attempt(draft, schedules, ReceiptPolicy::NewInput)
    }

    pub fn queue_input(&self, draft: InboundDraft) -> Result<AcceptedInbound, StoreError> {
        self.enqueue(draft, ReceiptPolicy::NewInput)
    }

    pub fn accept_peer(
        &self,
        draft: InboundDraft,
        expected: Option<rustx_identity::AttemptId>,
    ) -> Result<AcceptedInbound, StoreError> {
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

    pub fn lookup_peer(&self, key: &str) -> Result<Option<crate::PeerReceipt>, StoreError> {
        peer::lookup(&*self.lock()?, key)
    }

    /// Durable work outstanding even if there is no resident coordinator.
    pub fn peer_working(&self) -> Result<bool, StoreError> {
        let connection = self.lock()?;
        super::work::is_working(&connection)
    }

    pub fn peer_answers(
        &self,
        entries: usize,
        byte_limit: usize,
    ) -> Result<Vec<crate::PeerAnswer>, StoreError> {
        peer::answers(&*self.lock()?, entries, byte_limit)
    }

    pub fn revoke_peer(
        &self,
        expected: &crate::PendingInboundRef,
    ) -> Result<crate::PendingMutationOutcome, StoreError> {
        self.mutate_pending(expected, None, None, true)
    }

    /// A trusted Board retry returns its receipt even when the original is still queued.
    pub fn accept_and_start_fleet(
        &self,
        draft: InboundDraft,
        schedules: bool,
    ) -> Result<Submitted, StoreError> {
        self.accept_for_attempt(draft, schedules, ReceiptPolicy::Fleet)
    }

    pub fn accept_fleet(&self, draft: InboundDraft) -> Result<AcceptedInbound, StoreError> {
        self.enqueue(draft, ReceiptPolicy::Fleet)
    }

    pub fn lookup_fleet(
        &self,
        key: &str,
        text: &str,
    ) -> Result<Option<crate::inbox::InboundAcceptance>, StoreError> {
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
    pub fn verified_fleet(&self, message_id: &MessageId) -> Result<bool, StoreError> {
        verified_fleet(&*self.lock()?, message_id, false)
    }
    pub fn verified_pending_fleet(&self, message_id: &MessageId) -> Result<bool, StoreError> {
        verified_fleet(&*self.lock()?, message_id, true)
    }
    /// Accepts one inbound item durably.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::EmptyContent`] for empty content,
    /// [`StoreError::SequenceExhausted`] when the sequence domain is
    /// exhausted, [`StoreError::DuplicateMessageId`] when a
    /// producer-supplied identity collides, and
    /// [`StoreError::Storage`] on a backend failure.
    pub fn accept_inbound(&self, draft: InboundDraft) -> Result<AcceptedInbound, StoreError> {
        self.enqueue(draft, ReceiptPolicy::Producer)
    }

    fn enqueue(
        &self,
        draft: InboundDraft,
        policy: ReceiptPolicy,
    ) -> Result<AcceptedInbound, StoreError> {
        policy.validate(&draft)?;
        let owner = self.clone();
        let accepted = self.write_batch(move |transaction| {
            let accepted = match check_receipt(&owner, transaction, &draft, policy)? {
                Some(accepted) => accepted,
                None => insert_new_inbound(&owner, transaction, draft)?,
            };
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
    /// Atomically accepts one inbound notification and the execution fact
    /// that grants it durable publication ownership. This specialized
    /// transition is used by detached background terminal settlement; the
    /// Event Journal fact references the accepted `MessageId` and is committed
    /// in the same transaction as the inbound row. Silent successes retain the
    /// correlated receipt without a pending delivery. It owns no other
    /// domain (Issue #192): a `SubagentTerminalPublished` payload is
    /// rejected, because every normal subagent terminal fact commits
    /// through [`crate::Session::accept_subagent_terminal`] — the one
    /// semantic durable authority for that domain.
    pub fn accept_inbound_with_event(
        &self,
        draft: InboundDraft,
        mut event: RuntimeEventEnvelope,
        output: Option<rustx_transcript::tools::background::JobOutput>,
    ) -> Result<(Option<AcceptedInbound>, RuntimeEventEnvelope), StoreError> {
        reject_unaccounted_goal(&draft)?;
        let owner = self.clone();
        let (accepted, event, appended) = self.write_batch(move |transaction| {
            let RuntimeEvent::BackgroundTerminalPublished {
                execution_id,
                message_id: event_message_id,
                state,
            } = &event.event
            else {
                return Err(StoreError::InvalidReference(
                    "inbound/event acceptance owns only a detached background terminal fact; a \
                     subagent terminal publishes through accept_subagent_terminal"
                        .to_owned(),
                ));
            };
            if event.event_id.as_str().is_empty() {
                event.event_id = EventId::new(format!("background-terminal-event:{execution_id}"));
            }
            let silent = *state == rustx_events::types::BackgroundTerminalState::Succeeded
                && draft.kind == InboundKind::Inject
                && super::jobs::silent_success(transaction, execution_id)?;
            let silent_correlation = silent.then(|| format!("background-terminal:{execution_id}"));
            let mut accepted = accept_inbound_tx(&owner, transaction, draft)?;
            if *event_message_id != accepted.message_id {
                return Err(StoreError::InvalidReference(format!(
                    "detached terminal fact references {}, accepted inbound is {}",
                    event_message_id, accepted.message_id
                )));
            }
            if accepted.retried {
                let Some(existing) = find_event_by_id(transaction, &event.event_id)? else {
                    return Err(StoreError::InvalidReference(format!(
                        "correlated inbound {} has no durable terminal fact",
                        accepted.message_id
                    )));
                };
                if existing.event != event.event {
                    return Err(StoreError::InvalidReference(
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
            let mut persisted =
                persist_event_tx(&owner.conn, transaction, &owner.conversation_id, event)?;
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
                        &batch.read_cut.read,
                        None,
                        None,
                        None,
                    );
                }
                return Ok((None, persisted.event, true));
            }
            refresh_pending_receipt(transaction, &owner, &mut accepted)?;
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
    /// Commits the correlated terminal report and its ownership-validated fact atomically.
    pub fn accept_subagent_terminal(
        &self,
        draft: InboundDraft,
        mut event: RuntimeEventEnvelope,
    ) -> Result<(AcceptedInbound, RuntimeEventEnvelope), StoreError> {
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
                return Err(StoreError::InvalidReference(format!(
                    "subagent terminal fact references {}, accepted inbound is {}",
                    event_message_id, accepted.message_id
                )));
            }
            if accepted.retried {
                let Some(existing) = find_event_by_id(transaction, &event.event_id)? else {
                    return Err(StoreError::InvalidReference(format!(
                        "correlated inbound {} has no durable terminal fact",
                        accepted.message_id
                    )));
                };
                if existing.event != event.event {
                    return Err(StoreError::InvalidReference(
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
            let mut persisted =
                persist_event_tx(&store.conn, transaction, &store.conversation_id, event)?;
            super::wait::collect_delegation(
                transaction,
                &store.conversation_id,
                &persisted.event.event,
            )?;
            refresh_pending_receipt(transaction, &store, &mut accepted)?;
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
    /// Selects the currently pending items as one finite watermark-bounded
    /// batch, without consuming them.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Storage`] on a backend read failure.
    pub fn select_pending_batch(&self) -> Result<Option<PendingBatch>, StoreError> {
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
    /// Atomically claims current pending rows through the selected watermark.
    /// The transaction constructs the answer obligation from those exact rows,
    /// appends them to Ledger/Surface, removes pending entries, and returns the
    /// committed receipt. Selection supplies only an upper bound: its payload
    /// must never be installed or published. An empty receipt commits no event.
    ///
    /// # Errors
    /// Returns a storage failure if the atomic claim cannot commit.
    pub fn adopt_pending_batch(
        &self,
        watermark: InboundSequence,
        attempt_id: Option<rustx_identity::AttemptId>,
    ) -> Result<crate::AdoptedBatch, StoreError> {
        let store = self.clone();
        let adopted = self.write_batch(move |transaction| {
            let (adopted, _) = store.adopt_pending_tx(transaction, watermark, attempt_id, false)?;
            process_death::reach("before:adopt_pending_batch");
            Ok(adopted)
        })?;
        process_death::reach("after:adopt_pending_batch");
        Ok(adopted)
    }
    /// Applies the edit and consumes any matching hook approval in the same transaction.
    pub fn edit_pending_correlated(
        &self,
        expected: &crate::PendingInboundRef,
        text: &str,
        submission_key: Option<&str>,
    ) -> Result<crate::PendingMutationOutcome, StoreError> {
        self.mutate_pending(expected, Some(text), submission_key, false)
    }
    pub fn consume_job(
        &self,
        job: rustx_identity::JobId,
    ) -> Result<crate::PendingMutationOutcome, StoreError> {
        let id = self.conversation_id.clone();
        self.write_batch(move |tx| {
            if !super::jobs::mark_job_delivery_done(tx, job)? {
                return Ok(crate::PendingMutationOutcome::NotPending);
            }
            let read_cut = reading::cut(tx, &id)?;
            Ok(crate::PendingMutationOutcome::Applied {
                pending_observation: observation_receipt::pending(tx, &read_cut, None, None, None),
                read_cut,
            })
        })
    }

    /// Removes exactly one pending occurrence without cancelling execution.
    pub fn remove_pending(
        &self,
        expected: &crate::PendingInboundRef,
    ) -> Result<crate::PendingMutationOutcome, StoreError> {
        self.mutate_pending(expected, None, None, false)
    }
    /// Reclassifies queued rows into current-attempt steering without new identities.
    pub fn steer_pending(
        &self,
        scope: &crate::PendingSteerScope,
    ) -> Result<crate::PendingMutationOutcome, StoreError> {
        self.steer_pending_rows(scope)
    }
    /// Reads all committed pending rows in sequence order for repair/bootstrap.
    pub fn load_pending(&self) -> Result<Vec<PendingInboundItem>, StoreError> {
        let connection = self.lock()?;
        load_pending_rows(&connection)
    }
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
    /// Returns [`StoreError::Storage`] on a backend read failure.
    pub fn has_accepted_inbound(&self) -> Result<bool, StoreError> {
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

fn input_digest(content: &[UserContentBlock]) -> Result<String, StoreError> {
    let mut hasher = blake3::Hasher::new();
    serde_json::to_writer(&mut hasher, content)
        .map_err(|error| storage(format!("hash input: {error}")))?;
    Ok(hasher.finalize().to_string())
}

fn rewrite_pending_body(
    transaction: &Transaction<'_>,
    item: &mut PendingInboundItem,
    text: &str,
) -> Result<(), StoreError> {
    let original = item
        .correlation
        .as_ref()
        .map(|_| input_digest(&item.message.content))
        .transpose()?;
    item.message.content = vec![UserContentBlock::Text(
        rustx_transcript::message::content::TextBlock {
            text: text.to_owned(),
        },
    )];
    let revision = item
        .revision
        .checked_add(1)
        .filter(|value| i64::try_from(*value).is_ok())
        .ok_or(StoreError::SequenceExhausted)?;
    transaction
        .execute(
            concat!(
                "UPDATE submissions SET record=json_set(
                         json_insert(record, '$.original_text_digest', ?4),
                         '$.content', json(?1), '$.revision', ?2)
                     WHERE ",
                queued!(),
                " AND inbound_sequence=?3"
            ),
            params![
                encode(&item.message.content, "pending edit")?,
                revision,
                seq_to_i64(item.sequence.get())?,
                original
            ],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, format!("pending edit: {error}")))?;
    item.revision = revision;
    Ok(())
}

fn reject_unaccounted_goal(draft: &InboundDraft) -> Result<(), StoreError> {
    if matches!(draft.kind, InboundKind::GoalContinuation(_)) {
        return Err(StoreError::InvalidReference(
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
) -> Result<Option<rustx_transcript::goal::GoalSnapshot>, StoreError> {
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
    goal: &rustx_transcript::goal::GoalSnapshot,
    sequence: u64,
) -> Result<(), StoreError> {
    let content = encode(goal, "Goal")?;
    crate::records::documents::put_document_current(
        tx,
        conversation.as_str(),
        GOAL_KIND,
        "",
        Some(sequence),
        &content,
    )
}

pub fn refresh_pending_receipt(
    connection: &crate::sqlite::WriteTx<'_, '_>,
    store: &Session,
    accepted: &mut AcceptedInbound,
) -> Result<(), StoreError> {
    accepted.read_cut = reading::cut(connection, &store.conversation_id)?;
    if accepted.pending_observation.is_some() {
        accepted.pending_observation = observation_receipt::pending(
            connection,
            &accepted.read_cut,
            Some(accepted.sequence.get()),
            None,
            None,
        );
    }
    Ok(())
}

fn reject_host_input(draft: &InboundDraft) -> Result<(), StoreError> {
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
        return Err(StoreError::InvalidReference(
            "Collaboration input requires trusted admission".into(),
        ));
    }
    Ok(())
}

fn validate_fleet_key(key: &str) -> Result<(), StoreError> {
    if !key.strip_prefix("fleet:").is_some_and(|suffix| {
        suffix.split(':').count() == 4
            && suffix.split(':').all(|part| {
                !part.is_empty()
                    && !part.contains(char::is_whitespace)
                    && !part.contains(char::is_control)
            })
    }) {
        return Err(StoreError::InvalidReference(
            "invalid Fleet correlation".into(),
        ));
    }
    Ok(())
}

pub(crate) fn verified_fleet(
    connection: &Connection,
    message_id: &MessageId,
    pending: bool,
) -> Result<bool, StoreError> {
    let key: Option<String> = connection
        .query_row_cached(
            "SELECT correlation FROM submissions WHERE conversation_id=rustx_conversation_row()
         AND channel='inbound' AND correlation IS NOT NULL AND correlation GLOB 'fleet:*'
         AND record->>'$.fleet_verified'=1 AND json_extract(record,'$.id')=?1 AND status=?2",
            params![
                message_id.as_str(),
                if pending { "queued" } else { "adopted" }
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
) -> Result<Option<(InboundSequence, UserMessageBlock, bool)>, StoreError> {
    let row = connection.query_row_cached(
        "SELECT inbound_sequence, record->>'$.id', status, record->>'$.fleet_verified' IS 1 AND record->>'$.intent' IS 'message',
         CASE status WHEN 'adopted' THEN (SELECT resolved_message_json FROM canonical_messages WHERE message_id=submissions.record->>'$.id') ELSE record END
         FROM submissions WHERE conversation_id=rustx_conversation_row() AND channel='inbound' AND correlation=?1",
        [key], |row| Ok((row.get::<_,u64>(0)?, row.get::<_,String>(1)?, row.get::<_,String>(2)?, row.get::<_,bool>(3)?, row.get::<_,String>(4)?))
    ).optional().map_err(|error| crate::sqlite::sqlite_error(&error, "read Fleet receipt"))?;
    let Some((sequence, id, status, verified, json)) = row else {
        return Ok(None);
    };
    let conflict = || StoreError::CorrelationConflict {
        correlation: key.to_owned(),
    };
    let message: UserMessageBlock = match status.as_str() {
        "queued" => decode(&json, "queued Fleet message")?,
        "adopted" => match decode(&json, "adopted Fleet message")? {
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
        status == "adopted",
    )))
}

fn validate_fleet_input(draft: &InboundDraft) -> Result<(), StoreError> {
    if draft.source != UserSource::Fleet
        || draft.kind != InboundKind::Message
        || draft.message_id.is_some()
        || !matches!(draft.content.as_slice(), [UserContentBlock::Text(block)] if !block.text.is_empty())
    {
        return Err(StoreError::InvalidReference("invalid Fleet message".into()));
    }
    validate_fleet_key(draft.correlation.as_deref().unwrap_or_default())
}

fn fleet_retry(
    store: &Session,
    tx: &crate::sqlite::WriteTx<'_, '_>,
    draft: &InboundDraft,
) -> Result<Option<AcceptedInbound>, StoreError> {
    let (Some(key), [UserContentBlock::Text(block)]) =
        (draft.correlation.as_deref(), draft.content.as_slice())
    else {
        return Err(StoreError::InvalidReference(
            "invalid Fleet delivery".into(),
        ));
    };
    let Some((sequence, message, adopted)) = fleet_receipt(tx, key, &block.text)? else {
        return Ok(None);
    };
    Ok(Some(AcceptedInbound {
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
    }))
}

pub fn accept_inbound_tx(
    store: &Session,
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    draft: InboundDraft,
) -> Result<AcceptedInbound, StoreError> {
    validate_submission(&draft)?;
    insert_inbound_tx(store, transaction, draft)
}

fn validate_submission(draft: &InboundDraft) -> Result<(), StoreError> {
    if draft
        .content
        .iter()
        .any(|block| matches!(block, UserContentBlock::RuntimeArchive(_)))
    {
        return Err(StoreError::InvalidReference(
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
        return Err(StoreError::InvalidReference(
            "Scheduler identities require atomic scheduled admission".into(),
        ));
    }
    Ok(())
}

pub(super) fn insert_inbound_tx(
    store: &Session,
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    draft: InboundDraft,
) -> Result<AcceptedInbound, StoreError> {
    match check_receipt(store, transaction, &draft, ReceiptPolicy::Producer)? {
        Some(receipt) => Ok(receipt),
        None => insert_new_inbound(store, transaction, draft),
    }
}

struct Correlation {
    gate: Option<String>,
    receipt: Option<(u64, MessageId, String)>,
}

fn inbound_correlation(
    connection: &Connection,
    correlation: &str,
    human: bool,
) -> Result<Correlation, StoreError> {
    connection.query_row_cached(
        "SELECT CASE WHEN ?2 THEN (SELECT record FROM submissions
                     WHERE conversation_id=rustx_conversation_row() AND channel='hook' AND correlation=?1) END,
                inbound_sequence, json_extract(record, '$.id'), status
         FROM (SELECT 1) LEFT JOIN submissions ON conversation_id=rustx_conversation_row()
                  AND channel='inbound' AND correlation=?1",
        params![correlation,human], |row| {
            let receipt = match row.get::<_,Option<u64>>(1)? {
                Some(sequence) => Some((sequence, MessageId::new(row.get::<_, String>(2)?), row.get(3)?)),
                None => None,
            };
            Ok(Correlation {gate:row.get(0)?,receipt})
        },
    ).map_err(|error| crate::sqlite::sqlite_error(&error,"submission key"))
}

fn check_receipt(
    store: &Session,
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    draft: &InboundDraft,
    policy: ReceiptPolicy,
) -> Result<Option<AcceptedInbound>, StoreError> {
    if policy == ReceiptPolicy::Fleet {
        return fleet_retry(store, transaction, draft);
    }
    reject_host_input(draft)?;
    if draft.content.is_empty() {
        return Err(StoreError::EmptyContent);
    }

    let Some(correlation) = draft.correlation.as_deref() else {
        return Ok(None);
    };
    let previous =
        inbound_correlation(transaction, correlation, draft.source == UserSource::Human)?;
    if let Some((sequence, message_id, status)) = previous.receipt {
        if policy == ReceiptPolicy::NewInput {
            return Err(StoreError::CorrelationConflict {
                correlation: correlation.to_owned(),
            });
        }
        let message = match status.as_str() {
            "queued" => {
                load_pending_exact(transaction, InboundSequence::new(sequence))?
                    .ok_or_else(|| storage("correlated inbound is missing"))?
                    .message
            }
            "done" => {
                let record: String = transaction.query_row_cached(
                    "SELECT record FROM submissions WHERE conversation_id=rustx_conversation_row() AND channel='inbound' AND inbound_sequence=?1",
                    [sequence], |row| row.get(0),
                ).map_err(|error| crate::sqlite::sqlite_error(&error, "read collected result"))?;
                decode(&record, "collected result")?
            }
            "adopted" => match load_message_tx(transaction, &message_id)? {
                MessageBlock::User(message) => message,
                _ => return Err(storage("correlated inbound is not a User message")),
            },
            _ => {
                return Err(StoreError::CorrelationConflict {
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
            Some(digest) if message.source == UserSource::Human => {
                input_digest(&draft.content)? == digest
            }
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
            return Err(StoreError::CorrelationConflict {
                correlation: correlation.to_owned(),
            });
        }
        let transcript_cursor = if matches!(message.kind, InboundKind::Context(_)) {
            None
        } else {
            load_transcript_reference(transaction, "message", message_id.as_str())?
        };
        let read_cut = reading::cut(transaction, &store.conversation_id)?;
        return Ok(Some(AcceptedInbound {
            goal_observation: None,
            pending_observation: observation_receipt::pending(
                transaction,
                &read_cut,
                Some(sequence),
                None,
                None,
            ),
            read_cut,
            sequence: InboundSequence::new(sequence),
            message_id,
            message,
            transcript_cursor,
            retried: true,
        }));
    }
    if let Some(gate) = previous.gate {
        store.approve_input(transaction, correlation, &gate, &draft.content)?;
    }
    Ok(None)
}

fn submit_direct(
    tx: &crate::sqlite::WriteTx<'_, '_>,
    conversation: &ConversationId,
    draft: InboundDraft,
    tail: &super::journal::JournalTail,
) -> Result<PendingInboundItem, StoreError> {
    let next = tail.received + 1;
    let sequence = seq_to_i64(next)?;
    let id = draft
        .message_id
        .unwrap_or_else(|| inbound_id(conversation, next));
    if tail.inherited && ledger_message_exists(tx, &id)? {
        return Err(StoreError::DuplicateMessageId(id));
    }
    if let Some(key) = draft.correlation.as_deref() {
        tx.execute_cached(
            "INSERT INTO submissions(conversation_id,channel,inbound_sequence,correlation,status,record)
             VALUES(rustx_conversation_row(),'inbound',?1,?2,'adopted',
                json_set(json_object('id',?3,'intent','message'),CASE WHEN ?4 THEN '$.fleet_verified' END,1))",
            params![sequence,key,id.as_str(),draft.source==UserSource::Fleet],
        ).map_err(|error|map_insert_error(&error,&id))?;
    }
    Ok(PendingInboundItem {
        delivery: None,
        revision: 0,
        sequence: InboundSequence::new(next),
        message_id: id.clone(),
        message: UserMessageBlock {
            id,
            timestamp: Some(draft.timestamp),
            source: draft.source,
            kind: draft.kind,
            content: draft.content,
        },
        transcript_cursor: None,
        correlation: draft.correlation,
    })
}

fn inbound_id(conversation: &ConversationId, sequence: u64) -> MessageId {
    MessageId::new(format!("{conversation}-inbound-{sequence}"))
}

fn insert_new_inbound(
    store: &Session,
    transaction: &crate::sqlite::WriteTx<'_, '_>,
    draft: InboundDraft,
) -> Result<AcceptedInbound, StoreError> {
    let resume = draft.source == UserSource::Human && draft.kind == InboundKind::Message;
    let (next, busy, nonempty): (i64, bool, bool) = transaction
        .query_row_cached(
            "UPDATE conversations SET record=json_set(
                CASE WHEN ?1 OR record->>'$.admission_pause'='preparation' THEN json_remove(record,'$.admission_pause') ELSE record END,
                '$.inbound_seq',(record->>'$.inbound_seq')+1,
                '$.pending_count',(record->>'$.pending_count')+1)
             WHERE rowid=rustx_conversation_row() AND record->>'$.inbound_seq'<9223372036854775807
             RETURNING record->>'$.inbound_seq',active_attempt IS NOT NULL,(record->>'$.surface_revision')>0",
            [resume],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, "allocate inbound sequence"))?
        .ok_or(StoreError::SequenceExhausted)?;
    let sequence = u64::try_from(next).map_err(|_| StoreError::SequenceExhausted)?;
    let message_id = draft
        .message_id
        .clone()
        .unwrap_or_else(|| inbound_id(&store.conversation_id, sequence));
    if nonempty && ledger_message_exists(transaction, &message_id)? {
        return Err(StoreError::DuplicateMessageId(message_id));
    }
    if draft.source == UserSource::Human
        && matches!(
            draft.kind,
            InboundKind::Inject | InboundKind::RequiredResult | InboundKind::Actionable
        )
    {
        return Err(storage("producer input requires a non-human producer"));
    }
    let intent = encode(&draft.kind, "inbound intent")?;
    let mut kind = draft.kind;
    if matches!(kind, InboundKind::RequiredResult | InboundKind::Actionable) {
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
    #[cfg(all(test, unix))]
    super::tests::branch_crash::checkpoint("input");
    let read_cut = reading::cut(transaction, &store.conversation_id)?;
    Ok(AcceptedInbound {
        goal_observation: None,
        pending_observation: observation_receipt::pending(
            transaction,
            &read_cut,
            Some(sequence),
            None,
            None,
        ),
        read_cut,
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
) -> Result<bool, StoreError> {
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

pub fn pending_message_exists(
    connection: &Connection,
    message_id: &MessageId,
) -> Result<bool, StoreError> {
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
) -> Result<Option<UserMessageBlock>, StoreError> {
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

pub fn load_pending_rows(connection: &Connection) -> Result<Vec<PendingInboundItem>, StoreError> {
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
) -> Result<Vec<PendingInboundItem>, StoreError> {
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
) -> Result<Option<PendingInboundItem>, StoreError> {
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
) -> Result<(u64, Vec<PendingInboundItem>), StoreError> {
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
) -> Result<Vec<PendingInboundItem>, StoreError> {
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
) -> Result<Vec<PendingInboundItem>, StoreError> {
    load_pending_ordered(transaction, Some(watermark))
}

impl Session {
    #[allow(clippy::too_many_lines)]
    pub(super) fn mutate_pending(
        &self,
        expected: &crate::PendingInboundRef,
        text: Option<&str>,
        submission_key: Option<&str>,
        revoke_peer: bool,
    ) -> Result<crate::PendingMutationOutcome, StoreError> {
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
            let Some(mut item) = load_pending_exact(transaction, expected.sequence)? else {
                return Ok(Outcome::NotPending);
            };
            if item.revision != expected.revision {
                return Ok(Outcome::Conflict);
            }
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
            transaction.execute("UPDATE conversations SET record=json_set(
                            CASE WHEN record->>'$.admission_pause'='preparation' THEN json_remove(record,'$.admission_pause') ELSE record END,
                            '$.mutation',(record->>'$.mutation')+1)
                         WHERE rowid=rustx_conversation_row()", [])
                .map_err(|error| crate::sqlite::sqlite_error(&error,format!("reading mutation: {error}")))?;
            let read_cut=reading::cut(transaction, &store.conversation_id)?;
            let pending_observation = observation_receipt::pending(
                transaction,
                &read_cut,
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
    ) -> Result<crate::PendingMutationOutcome, StoreError> {
        use crate::PendingMutationOutcome as Outcome;
        use crate::PendingSteerScope;
        let store = self.clone();
        let scope = scope.clone();
        self.write_batch(move |transaction| {
            let scope = &scope;
            let mut rows = match scope {
                PendingSteerScope::Row { expected } => {
                    let Some(item) = load_pending_exact(transaction, expected.sequence)? else {
                        return Ok(Outcome::NotPending);
                    };
                    if item.revision != expected.revision {
                        return Ok(Outcome::Conflict);
                    }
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
                        "UPDATE conversations SET record=json_set(
                            CASE WHEN record->>'$.admission_pause'='preparation' THEN json_remove(record,'$.admission_pause') ELSE record END,
                            '$.mutation',(record->>'$.mutation')+1)
                         WHERE rowid=rustx_conversation_row()",
                        [],
                    )
                    .map_err(|error| {
                        crate::sqlite::sqlite_error(
                            &error,
                            format!("reading mutation: {error}"),
                        )
                    })?;
            }
            let read_cut=reading::cut(transaction, &store.conversation_id)?;
            let pending_observation =
                observation_receipt::pending(transaction, &read_cut, None, None, None);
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
) -> Result<(), StoreError> {
    let revision = item
        .revision
        .checked_add(1)
        .filter(|value| i64::try_from(*value).is_ok())
        .ok_or(StoreError::SequenceExhausted)?;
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
        return Err(StoreError::InvalidReference(
            "pending steer changed a different row".into(),
        ));
    }
    Ok(())
}

const MAX_JOB_WAKES: i64 = 8;

fn job_wakes(tx: &Connection) -> Result<(i64, i64), StoreError> {
    tx.query_row_cached(
        "SELECT coalesce((SELECT message_ordinal FROM human_marks INDEXED BY human_marks_ordinary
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

pub(super) fn record_job_wake(tx: &Connection) -> Result<(), StoreError> {
    let (human, count) = job_wakes(tx)?;
    tx.execute_cached(
        "UPDATE conversations SET record=json_set(record,'$.job_wake_human',?1,'$.job_wakes',?2)
         WHERE rowid=rustx_conversation_row()",
        params![human, count + 1],
    )
    .map_err(|error| crate::sqlite::sqlite_error(&error, "record Job wake"))?;
    if count + 1 >= MAX_JOB_WAKES {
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
) -> Result<bool, StoreError> {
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
            "UPDATE conversations SET record=json_set(
                            CASE WHEN record->>'$.admission_pause'='preparation' THEN json_remove(record,'$.admission_pause') ELSE record END,
                            '$.mutation',(record->>'$.mutation')+1)
                         WHERE rowid=rustx_conversation_row()",
            [],
        ).map_err(|error| crate::sqlite::sqlite_error(&error, "advance converted result revision"))?;
    }
    Ok(converted > 0)
}

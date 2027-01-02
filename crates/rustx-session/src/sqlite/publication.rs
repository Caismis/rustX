//! Live frames stay in memory. Only the output timer checkpoints a prefix.
pub(in crate::sqlite) mod chunks;
mod held;
mod live_content;
mod partial;
pub(super) use held::HeldPublication;
pub use held::ReleasedOutput;
pub use live_content::{OutputBlock, OutputHead};

use super::canonical::canonical_observation_receipt;
use super::journal::validate_canonical_event_for_message;
use super::{Session, decode, encode, observation_receipt, storage};
use crate::StoreError;
use crate::process_death;
use crate::stream::{FailedRequest, PublicationFrame, PublicationStreamStart};
use rusqlite::{Connection, Transaction};
use rustx_events::types::{EphemeralObservation, RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{ConversationId, EventId, PublicationStreamId};
use rustx_transcript::message::types::MessageBlock;

impl Session {
    pub(super) fn begin_output(&self, snapshot: &crate::model::snapshot::RequestSnapshot) {
        let start = PublicationStreamStart {
            stream_id: PublicationStreamId::for_request(
                &snapshot.identity.attempt_id,
                &snapshot.provisional_message_id,
            ),
            attempt_id: snapshot.identity.attempt_id.clone(),
            turn_id: snapshot.identity.turn.clone(),
            request_id: snapshot.request_id.clone(),
            message_id: snapshot.provisional_message_id.clone(),
        };
        *self.conn.held_publication.lock().expect("live output") =
            Some(HeldPublication::new(&self.conversation_id, &start));
    }

    pub fn hold_publication_frames(
        &self,
        start: &PublicationStreamStart,
        frames: Vec<PublicationFrame>,
    ) -> Result<(ReleasedOutput, bool), StoreError> {
        let mut held = self.conn.held_publication.lock().expect("live output");
        if held.as_ref().is_none_or(|buffer| !buffer.matches(start)) {
            return Err(StoreError::PublicationViolation(
                "frames belong to an inactive request".into(),
            ));
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_publication_frames_remaining) {
            return Err(storage("fault injected: live publication"));
        }
        held.as_mut().expect("open publication").hold(frames)
    }
    /// Checkpoints any remaining held prefix under the Conversation writer lock.
    pub fn persist_held_publication(
        &self,
        start: &PublicationStreamStart,
    ) -> Result<(), StoreError> {
        let store = self.clone();
        let start = start.clone();
        let count = self.write_batch_if(move |tx| {
            let live = store.conn.held_publication.lock().expect("live output");
            let Some(buffer) = live.as_ref().filter(|buffer| buffer.matches(&start)) else {
                return Ok(None);
            };
            let pending = buffer.pending();
            if pending.is_empty() {
                return Ok(None);
            }
            chunks::checkpoint(tx, &start, &pending)?;
            process_death::reach("before:checkpoint_output");
            Ok(Some((start, pending.len())))
        })?;
        if let Some((start, n)) = count {
            let mut live = self.conn.held_publication.lock().expect("live output");
            if let Some(buffer) = live.as_mut().filter(|buffer| buffer.matches(&start)) {
                buffer.persisted(n);
            }
            process_death::reach("after:checkpoint_output");
        }
        Ok(())
    }

    pub(in crate::sqlite) fn close_output(&self, start: &PublicationStreamStart) {
        let mut held = self.conn.held_publication.lock().expect("live output");
        if held.as_ref().is_some_and(|live| live.matches(start)) {
            *held = None;
        }
    }

    /// A premature plain answer spends the visit's one correction only when
    /// the provider receipt, discarded output and next turn commit together.
    pub fn correct_workflow_output(
        &self,
        start: &PublicationStreamStart,
        provider: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, Option<RuntimeEventEnvelope>), StoreError> {
        use super::journal::Append;
        use super::statements::FixedStatements;
        super::journal::turn_number(&start.turn_id)
            .ok_or_else(|| storage("invalid workflow turn"))?;
        if provider.attempt_id.as_ref() != Some(&start.attempt_id)
            || provider.turn_id.as_ref() != Some(&start.turn_id)
            || !matches!(&provider.event, RuntimeEvent::ModelRequestCompleted {
                owner: rustx_model::snapshot::ModelRequestOwner::Agent { .. },
                request_id, ..
            } if request_id == &start.request_id)
        {
            return Err(StoreError::PublicationViolation(
                "workflow answer does not own the request".into(),
            ));
        }
        let store = self.clone();
        let generation = start.clone();
        let (provider, completed) = self.write_batch(move |tx| {
            let (mut tail, spent) = tx.query_row_cached(
                concat!("SELECT ",super::journal::tail_columns!(),
                   ", c.record->>'$.workflow_correction' IS NOT NULL FROM conversations c WHERE c.id=rustx_conversation_row() AND c.key=?1"),
                [store.conversation_id.as_str()],
                |row| Ok((super::journal::JournalTail::from_row(row)?, row.get::<_,bool>(24)?)),
            ).map_err(|error|super::sqlite_error(&error,"reserve workflow correction"))?;
            process_death::reach_event("before:event", &provider.event);
            let provider = tail.batched(&store, tx, provider, Append::Single)?.event;
            if spent {
                return Ok((provider, None));
            }
            let completed = store.close_workflow_turn(tx, generation, &mut tail, Append::WorkflowCorrection)?;
            Ok((provider, Some(completed)))
        })?;
        process_death::reach_event("after:event", &provider.event);
        if let Some(turn) = &completed {
            self.close_output(start);
            process_death::reach_event("after:event", &turn.event);
        }
        Ok((provider, completed))
    }

    pub fn finish_workflow_turn(
        &self,
        start: &PublicationStreamStart,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        let store = self.clone();
        let generation = start.clone();
        let event = self.write_batch(move |tx| {
            let mut tail = super::journal::read_tail(tx, &store.conversation_id)?;
            store.close_workflow_turn(tx, generation, &mut tail, super::journal::Append::Single)
        })?;
        self.close_output(start);
        process_death::reach_event("after:event", &event.event);
        Ok(event)
    }

    fn close_workflow_turn(
        &self,
        tx: &super::WriteTx<'_, '_>,
        generation: PublicationStreamStart,
        tail: &mut super::journal::JournalTail,
        append: super::journal::Append<'_>,
    ) -> Result<RuntimeEventEnvelope, StoreError> {
        let held = self.conn.held_publication.lock().expect("live output");
        let output = held
            .as_ref()
            .filter(|live| live.matches(&generation))
            .ok_or_else(|| {
                StoreError::PublicationViolation("workflow turn does not own this output".into())
            })?;
        if output.checkpointed() {
            chunks::clear(tx, &generation.stream_id)?;
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_event_remaining) {
            return Err(storage("fault injected: workflow turn completion"));
        }
        process_death::reach_event("before:event", &RuntimeEvent::TurnCompleted);
        tail.batched(
            self,
            tx,
            RuntimeEventEnvelope {
                conversation_id: self.conversation_id.clone(),
                attempt_id: Some(generation.attempt_id),
                turn_id: Some(generation.turn_id),
                timestamp: chrono::Utc::now(),
                event_id: EventId::new(""),
                sequence: 0,
                event: RuntimeEvent::TurnCompleted,
                observation: None,
                tool_occurrence: None,
            },
            append,
        )
        .map(|entry| entry.event)
    }

    pub fn settle_interrupted_publication(
        &self,
        start: Option<&PublicationStreamStart>,
        timestamp: chrono::DateTime<chrono::Utc>,
        failure: Option<FailedRequest>,
    ) -> Result<(Option<crate::AbortedPublication>, Option<FailedRequest>), StoreError> {
        process_death::reach("before:abort_publication");
        let store = self.clone();
        let generation = start;
        let start = start.cloned();
        let (aborted, failure) = self.write_batch(move |transaction| {
            use super::journal::Append;
            let commit = |event: RuntimeEventEnvelope, append| {
                process_death::reach_event("before:event", &event.event);
                super::journal::append_entry(
                    &store.conn,
                    transaction,
                    &store.conversation_id,
                    event,
                    append,
                )
                .map(|persisted| persisted.event)
            };
            let mut failure = failure;
            if let Some(failed) = failure.take() {
                failure = Some(FailedRequest {
                    failure: commit(
                        failed.failure,
                        if failed.compact {
                            Append::Compact
                        } else {
                            Append::Single
                        },
                    )?,
                    ..failed
                });
            }
            let aborted = match start {
                Some(start) => store.commit_partial(transaction, &start, timestamp)?,
                None => None,
            };
            if let Some(failed) = &mut failure
                && let Some(retry) = failed.retry.take()
            {
                process_death::reach("before:model_retry_commit");
                failed.retry = Some(commit(retry, Append::Retry(failed.failure.sequence))?);
            }
            Ok((aborted, failure))
        })?;
        if let Some(generation) = generation {
            self.close_output(generation);
        }
        if let Some(failed) = &failure {
            process_death::reach_event("after:event", &failed.failure.event);
            if let Some(retry) = &failed.retry {
                process_death::reach("after:model_retry_commit");
                process_death::reach_event("after:event", &retry.event);
            }
        }
        process_death::reach("after:abort_publication");
        Ok((aborted, failure))
    }

    fn commit_partial(
        &self,
        transaction: &super::WriteTx<'_, '_>,
        start: &PublicationStreamStart,
        timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<crate::AbortedPublication>, StoreError> {
        let held = self.conn.held_publication.lock().expect("live output");
        let live = held.as_ref().filter(|live| live.matches(start));
        let aborted = if let Some((message, arguments)) = abort_stream(transaction, start, live)? {
            let message = MessageBlock::Assistant(message);
            let arguments = arguments
                .into_iter()
                .map(|argument| {
                    String::from_utf8(argument.bytes)
                        .map(|bytes| (argument.block_index.get(), bytes))
                        .map_err(|error| storage(error.to_string()))
                })
                .collect::<Result<std::collections::BTreeMap<_, _>, _>>()?;
            let envelope = RuntimeEventEnvelope {
                event_id: EventId::new(String::new()),
                sequence: 0,
                tool_occurrence: None,
                observation: None,
                conversation_id: self.conversation_id.clone(),
                attempt_id: Some(start.attempt_id.clone()),
                turn_id: Some(start.turn_id.clone()),
                timestamp,
                event: RuntimeEvent::AssistantMessageCommitted {
                    message_id: start.message_id.clone(),
                    aborted: true,
                },
            };
            let mut tail = super::journal::read_tail(transaction, &self.conversation_id)?;
            let (cursor, persisted) = crate::sqlite::canonical::ledger::append_with(
                &mut tail,
                transaction,
                &self.conversation_id,
                &message,
                super::canonical::ledger::Origin::Generation {
                    request: &start.request_id,
                    arguments: &arguments,
                },
                |tail, entry| {
                    tail.batched(
                        self,
                        transaction,
                        envelope,
                        super::journal::Append::Message(entry),
                    )
                },
            )?;
            let mut event = persisted.event;
            let receipt = canonical_observation_receipt(transaction, self, &tail, cursor)?;
            event.observation = observation_receipt::canonical(
                transaction,
                &event,
                persisted.witness,
                receipt.observation.clone(),
            )
            .map(EphemeralObservation::new);
            Some(crate::AbortedPublication {
                message,
                event,
                receipt,
            })
        } else {
            None
        };
        Ok(aborted)
    }

    /// Loads stream generations still open after the last committed transition.
    pub fn load_unsettled_publication_streams(
        &self,
    ) -> Result<Vec<PublicationStreamStart>, StoreError> {
        let connection = self.lock()?;
        chunks::active(&connection)
    }
}

fn abort_stream(
    transaction: &Transaction<'_>,
    start: &PublicationStreamStart,
    live: Option<&HeldPublication>,
) -> Result<
    Option<(
        rustx_transcript::message::types::AssistantMessageBlock,
        Vec<crate::CanonicalRawToolArguments>,
    )>,
    StoreError,
> {
    if let Some(live) = live {
        if live.checkpointed() {
            chunks::clear(transaction, &start.stream_id)?;
        }
        return Ok(partial::message(&start.message_id, live.frames()));
    }
    let frames = chunks::frames(transaction, start)?;
    if frames.is_empty() {
        return Ok(None);
    }
    chunks::clear(transaction, &start.stream_id)?;
    if super::journal::turn_is_complete(transaction, &start.attempt_id, &start.turn_id)? {
        return Ok(None);
    }
    Ok(partial::message(&start.message_id, frames.iter()))
}

pub fn validate_canonical_publication_event(
    conversation_id: &ConversationId,
    start: &PublicationStreamStart,
    message: &MessageBlock,
    event: &RuntimeEventEnvelope,
) -> Result<(), StoreError> {
    validate_canonical_event_for_message(message, &event.event)?;
    if !matches!(message, MessageBlock::Assistant(_))
        || !matches!(
            &event.event,
            RuntimeEvent::AssistantMessageCommitted { message_id, .. }
                if message_id == &start.message_id
        )
        || crate::working_set::message_id_of(message) != start.message_id
        || event.conversation_id != *conversation_id
        || event.attempt_id.as_ref() != Some(&start.attempt_id)
        || event.turn_id.as_ref() != Some(&start.turn_id)
    {
        return Err(StoreError::PublicationViolation(format!(
            "canonical acceptance of publication stream {} does not identify its exact Assistant generation",
            start.stream_id
        )));
    }
    Ok(())
}

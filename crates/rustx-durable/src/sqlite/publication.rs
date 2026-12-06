//! The durable publication plane: live checkpoints and Assistant settlement.

use super::request::configuration;
use super::request::snapshot::ensure_publication_stream_tx;
use crate::sqlite::statements::FixedStatements;
use rusqlite::OptionalExtension;
pub(in crate::sqlite) mod document;
mod held;
mod live_content;
mod partial;
pub(super) use held::{HeldPublication, retire_committed_prefix};

use super::journal::validate_canonical_event_for_message;
use super::request::snapshot::require_started_request_tx;
use super::{
    SqliteConversationStore, append_validation, decode, encode, nonnegative, observation,
    observation_receipt, optional_display_layout, seq_to_i64, storage,
};
use crate::model::snapshot::RequestSnapshot;
use crate::process_death;
use crate::{ConversationStoreError, PublicationStore, TranscriptCommitReceipt};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use rustx_publication::{
    PublicationFrame, PublicationSettlement, PublicationStreamRecord, PublicationStreamStart,
};
use rustx_types::events::types::{EphemeralObservation, RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::message::types::MessageBlock;
use rustx_types::runtime::identity::{ConversationId, EventId, PublicationStreamId};
use std::sync::Arc;

impl PublicationStore for SqliteConversationStore {
    fn open_publication_stream(
        &self,
        start: &PublicationStreamStart,
    ) -> Result<(), ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(
                    &error,
                    format!("publication open transaction: {error}"),
                )
            })?;
        // The first open is the publication generation admission boundary.
        // Prove the complete Request Snapshot/start-event identity before an
        // idempotent reopen probe or any publication row can be written.
        let (snapshot, _, _) =
            require_started_request_tx(&transaction, &self.conversation_id, &start.request_id)?;
        validate_publication_generation(&snapshot, start)?;
        if let Some(existing) = read_publication_stream(&transaction, &start.stream_id)? {
            // Re-opening is idempotent only for the identical frozen identity:
            // a stream may never be re-associated with another request,
            // attempt, turn, or provisional message.
            if existing.start != *start {
                return Err(ConversationStoreError::PublicationViolation(format!(
                    "publication stream {} is already open under a different request generation",
                    start.stream_id
                )));
            }
            if existing.settlement.is_some() {
                return Err(ConversationStoreError::PublicationViolation(format!(
                    "publication stream {} already settled and cannot reopen",
                    start.stream_id
                )));
            }
            return Ok(());
        }
        document::create(&transaction, &self.conversation_id, start)?;
        process_death::reach("before:open_publication_stream");
        transaction.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("publication open commit: {error}"))
        })?;
        process_death::reach("after:open_publication_stream");
        Ok(())
    }
    fn hold_publication_frames(
        &self,
        start: &PublicationStreamStart,
        frames: &[PublicationFrame],
    ) -> Result<(Vec<rustx_publication::PublicationFrameReceipt>, bool), ConversationStoreError>
    {
        let mut connection = self.lock()?;
        let mut held = self.conn.held_publication.lock().expect("held publication");
        if held.as_ref().is_none_or(|live| !live.matches(start)) {
            let tx = connection
                .transaction()
                .map_err(|e| storage(e.to_string()))?;
            let (snapshot, _, _) =
                require_started_request_tx(&tx, &self.conversation_id, &start.request_id)?;
            validate_publication_generation(&snapshot, start)?;
            if read_publication_stream(&tx, &start.stream_id)?
                .is_some_and(|s| s.settlement.is_some() || s.terminal_sequence.is_some())
            {
                return Err(ConversationStoreError::PublicationViolation(
                    "publication generation already closed".into(),
                ));
            }
            // A different live generation is abandoned: its unread in-memory
            // prefix must not fence the generation that replaces it.
            *held = Some(HeldPublication::load(&tx, &self.conversation_id, start)?);
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_publication_frames_remaining) {
            return Err(storage("fault injected: live publication"));
        }
        held.as_mut()
            .expect("open publication")
            .hold(&self.conversation_id, start, frames)
    }
    fn persist_held_publication(
        &self,
        start: &PublicationStreamStart,
    ) -> Result<(), ConversationStoreError> {
        let mut connection = self.lock()?;
        if !self
            .conn
            .held_publication
            .lock()
            .expect("held publication")
            .as_ref()
            .is_some_and(|live| live.matches(start) && !live.pending.is_empty())
        {
            return Ok(());
        }
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| storage(e.to_string()))?;
        process_death::reach("before:stage_publication_frames");
        tx.commit().map_err(|e| storage(e.to_string()))?;
        process_death::reach("after:stage_publication_frames");
        Ok(())
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn stage_publication_frames(
        &self,
        start: &PublicationStreamStart,
        frames: &[PublicationFrame],
    ) -> Result<Vec<rustx_publication::PublicationFrameReceipt>, ConversationStoreError> {
        if frames.is_empty() {
            return Err(ConversationStoreError::PublicationViolation(
                "a publication staging transaction must carry at least one frame".to_owned(),
            ));
        }
        if frames
            .iter()
            .any(|frame| frame.stream_id != start.stream_id)
        {
            return Err(ConversationStoreError::PublicationViolation(
                "publication frames do not belong to their supplied request generation".into(),
            ));
        }
        let mut connection = self.lock()?;
        // Fixtures supply the complete prefix themselves. The store already
        // carries held frames into ordinary writers, so doing that here would
        // stage the same frames a second time in this transaction.
        let transaction = rusqlite::Connection::transaction_with_behavior(
            &mut connection,
            TransactionBehavior::Immediate,
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("publication staging transaction: {error}"))
        })?;
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_publication_frames_remaining) {
            return Err(storage("fault injected: publication staging commit"));
        }
        ensure_publication_stream_tx(
            &mut configuration::Validation::new(&transaction),
            &self.conversation_id,
            start,
        )?;
        let (stream, receipts) = stage_frames_tx(&transaction, frames, &self.conversation_id)?;
        if stream.terminal_sequence.is_some() {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication stream {} already reached its terminal boundary",
                stream.start.stream_id
            )));
        }
        process_death::reach("before:stage_publication_frames");
        transaction.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("publication staging commit: {error}"))
        })?;
        process_death::reach("after:stage_publication_frames");
        Ok(receipts)
    }
    fn commit_publication_terminal(
        &self,
        start: &PublicationStreamStart,
        frames: &[PublicationFrame],
    ) -> Result<Vec<rustx_publication::PublicationFrameReceipt>, ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(
                    &error,
                    format!("publication terminal transaction: {error}"),
                )
            })?;
        let receipts = self.publication_terminal_tx(&transaction, start, frames)?;
        process_death::reach("before:commit_publication_terminal");
        transaction.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("publication terminal commit: {error}"))
        })?;
        process_death::reach("after:commit_publication_terminal");
        Ok(receipts)
    }
    fn settle_model_turn(
        &self,
        settlement: crate::ModelTurnSettlement<'_>,
    ) -> Result<crate::CommittedModelTurn, ConversationStoreError> {
        self.settle_model_turn_native(settlement)
    }

    // Workflow preparation uses the same canonical transaction body.
    fn commit_canonical_publication(
        &self,
        stream_id: &PublicationStreamId,
        message: &MessageBlock,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCommitReceipt), ConversationStoreError> {
        let mut connection = self.lock()?;
        let mut validation = append_validation::Batch::begin(&self.conn.append_validation);
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(
                    &error,
                    format!("canonical publication transaction: {error}"),
                )
            })?;
        let (mut persisted, receipt) = self.canonical_publication_tx(
            &mut configuration::Validation::new(&transaction),
            &mut validation,
            stream_id,
            message,
            event,
            &[],
        )?;
        persisted.event.observation = observation_receipt::canonical(
            &transaction,
            &self.conversation_id,
            &persisted.event,
            Arc::clone(&receipt.observation),
        )
        .map(EphemeralObservation::new);
        process_death::reach("before:commit_canonical_publication");
        transaction.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("canonical publication commit: {error}"))
        })?;
        validation.committed(&connection);
        process_death::reach("after:commit_canonical_publication");
        Ok((persisted.event, receipt))
    }
    fn settle_interrupted_publication(
        &self,
        start: &PublicationStreamStart,
        timestamp: chrono::DateTime<chrono::Utc>,
        failure: Option<RuntimeEventEnvelope>,
    ) -> Result<
        (
            Option<crate::AbortedPublication>,
            Option<RuntimeEventEnvelope>,
        ),
        ConversationStoreError,
    > {
        process_death::reach("before:abort_publication");
        let mut connection = self.lock()?;
        let mut validation = append_validation::Batch::begin(&self.conn.append_validation);
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let failure = failure
            .map(|event| {
                super::journal::persist_event_tx(
                    &self.conn.event_guard,
                    &transaction,
                    &self.conversation_id,
                    event,
                )
                .map(|persisted| persisted.event)
            })
            .transpose()?;
        let aborted = if let Some((message, arguments)) = abort_stream(&transaction, start)? {
            let message = MessageBlock::Assistant(message);
            super::canonical::ledger::ensure_surface_head(&transaction)?;
            let cursor = validation.append(&transaction, &message, None)?;
            for item in &arguments {
                super::content::store_raw_arguments(&transaction, item)?;
            }
            if !arguments.is_empty() {
                rebind_canonical_display(&transaction, &message, None)?;
            }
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
            let mut event = super::journal::persist_event_tx_deferred(
                &self.conn.event_guard,
                &transaction,
                &self.conversation_id,
                envelope,
            )?
            .event;
            let mut receipt = super::canonical::canonical_observation_receipt(
                &transaction,
                &self.conversation_id,
                &message,
                cursor,
                None,
            )?;
            super::canonical::set_canonical_range(
                &mut receipt,
                Some((event.sequence, event.sequence)),
            );
            event.observation = observation_receipt::canonical(
                &transaction,
                &self.conversation_id,
                &event,
                Arc::clone(&receipt.observation),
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
        transaction
            .commit()
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        validation.committed(&connection);
        process_death::reach("after:abort_publication");
        Ok((aborted, failure))
    }

    fn load_unsettled_publication_streams(
        &self,
    ) -> Result<Vec<PublicationStreamRecord>, ConversationStoreError> {
        let connection = self.lock()?;
        document::unsettled(&connection, &self.conversation_id)
    }
}

fn abort_stream(
    transaction: &Transaction<'_>,
    start: &PublicationStreamStart,
) -> Result<
    Option<(
        rustx_types::message::types::AssistantMessageBlock,
        Vec<crate::CanonicalRawToolArguments>,
    )>,
    ConversationStoreError,
> {
    let Some(stream) = document::read(transaction, &start.stream_id)? else {
        return Ok(None);
    };
    if &stream.start != start || stream.settlement.is_some() {
        return Err(ConversationStoreError::PublicationViolation(format!(
            "cannot abort publication {} outside its open generation",
            start.stream_id,
        )));
    }
    // Workflow output can complete a turn without an Assistant entry.
    let partial =
        if super::journal::turn_is_complete(transaction, &start.attempt_id, &start.turn_id)? {
            None
        } else {
            partial::message(
                &start.message_id,
                document::frames(transaction, &start.stream_id)?,
            )
        };
    document::settle(
        transaction,
        &start.stream_id,
        PublicationSettlement::Aborted,
    )?;
    Ok(partial)
}

/// Reads one publication stream record, when it exists.
pub fn read_publication_stream(
    transaction: &Connection,
    stream_id: &PublicationStreamId,
) -> Result<Option<PublicationStreamRecord>, ConversationStoreError> {
    document::read(transaction, stream_id)
}

pub fn require_publication_stream(
    transaction: &Connection,
    stream_id: &PublicationStreamId,
) -> Result<PublicationStreamRecord, ConversationStoreError> {
    read_publication_stream(transaction, stream_id)?.ok_or_else(|| {
        ConversationStoreError::PublicationViolation(format!(
            "publication stream {stream_id} was never opened"
        ))
    })
}

pub fn rebind_canonical_display(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
    prepared: Option<observation::PublicationHeader>,
) -> Result<(), ConversationStoreError> {
    // Rebind deferred Tool arguments to their retained original raw encoding at C.
    let position: i64 = transaction
        .query_row_cached(
            "SELECT position FROM message_ledger WHERE message_id=?1",
            [message.id().as_str()],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let position = nonnegative(position, "header ledger position")?;
    let _ = optional_display_layout(transaction, || {
        if let Some(prepared) = prepared {
            prepared.rebind(transaction, message, position)
        } else {
            // Initial capture failure, an unretained draft, or custom SQL
            // still gets the original independent complete repair attempt.
            observation::index::index_message(transaction, message, Some(position))
        }
    })?;
    Ok(())
}

pub fn prepare_publication_frames_tx(
    transaction: &Transaction<'_>,
    frames: &[PublicationFrame],
) -> Result<PublicationStreamRecord, ConversationStoreError> {
    let stream_id = &frames[0].stream_id;
    if frames.iter().any(|frame| frame.stream_id != *stream_id) {
        return Err(ConversationStoreError::PublicationViolation(
            "one publication transaction may only stage frames of one stream".to_owned(),
        ));
    }
    let stream = require_publication_stream(transaction, stream_id)?;
    if let Some(settlement) = stream.settlement {
        return Err(ConversationStoreError::PublicationViolation(format!(
            "publication stream {stream_id} already settled as {}",
            settlement.as_str()
        )));
    }
    let mut next = document::next_frame(transaction, stream_id)?;
    for frame in frames {
        if frame.message_id != stream.start.message_id {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication frame of {stream_id} names a foreign message identity"
            )));
        }
        if frame.sequence != next {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication frame of {stream_id} is sequence {} where {next} was required",
                frame.sequence
            )));
        }
        next = next
            .checked_add(1)
            .ok_or_else(|| storage("publication frame sequence overflow"))?;
    }
    Ok(stream)
}

/// Stages one contiguous run of frames onto an open unsettled stream and
/// returns the prior stream and finite per-frame committed source evidence.
pub fn stage_frames_tx(
    transaction: &Transaction<'_>,
    frames: &[PublicationFrame],
    conversation_id: &ConversationId,
) -> Result<
    (
        PublicationStreamRecord,
        Vec<rustx_publication::PublicationFrameReceipt>,
    ),
    ConversationStoreError,
> {
    let stream = prepare_publication_frames_tx(transaction, frames)?;
    let mut content = live_content::LiveContent::load(transaction, conversation_id, &stream.start)?;
    let receipts = content.apply(conversation_id, &stream.start, frames)?;
    document::append(
        transaction,
        conversation_id,
        &stream.start.stream_id,
        frames,
    )?;
    Ok((stream, receipts))
}

/// Whether **P** is durable for one exact provider request.
pub fn request_outcome_is_durable(
    transaction: &Transaction<'_>,
    conversation_id: &ConversationId,
    snapshot: &RequestSnapshot,
    completed_sequence: Option<u64>,
) -> Result<bool, ConversationStoreError> {
    // The caller has already validated this exact immutable row and its start
    // in this transaction, before generation/envelope checks. Reuse its P marker.
    let request_id = &snapshot.request_id;
    let Some(completed_sequence) = completed_sequence else {
        return Ok(false);
    };
    let event_json: String = transaction
        .query_row_cached(
            "SELECT event_json FROM events WHERE sequence=?1",
            [seq_to_i64(completed_sequence)?],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("request outcome lookup: {error}"))
        })?
        .ok_or_else(|| {
            ConversationStoreError::InvalidReference(format!(
                "request {request_id} completed marker has no Event Journal fact"
            ))
        })?;
    let event: RuntimeEventEnvelope = decode(&event_json, "request outcome")?;
    if event.sequence != completed_sequence
        || event.conversation_id != *conversation_id
        || event.attempt_id.as_ref() != Some(&snapshot.identity.attempt_id)
        || event.turn_id.as_ref() != Some(&snapshot.identity.turn)
        || !matches!(
            &event.event,
            RuntimeEvent::ModelRequestCompleted {
                request_id: completed_request,
                ..
            } if completed_request == request_id
        )
    {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request {request_id} completed marker does not identify its exact successful provider outcome"
        )));
    }
    Ok(true)
}

/// Validates the complete immutable identity of a publication stream against
/// the Request Snapshot that owns it.
pub fn validate_publication_generation(
    snapshot: &RequestSnapshot,
    start: &PublicationStreamStart,
) -> Result<(), ConversationStoreError> {
    let expected_stream = PublicationStreamId::for_request(
        &snapshot.identity.attempt_id,
        &snapshot.provisional_message_id,
    );
    if start.request_id != snapshot.request_id
        || start.attempt_id != snapshot.identity.attempt_id
        || start.turn_id != snapshot.identity.turn
        || start.message_id != snapshot.provisional_message_id
        || start.stream_id != expected_stream
    {
        return Err(ConversationStoreError::PublicationViolation(format!(
            "publication stream {} does not identify the exact Request Snapshot generation {}",
            start.stream_id, snapshot.request_id
        )));
    }
    Ok(())
}

/// Validates C's event envelope and message identity against the frozen
/// publication generation before the compound Ledger/Surface/Journal
/// transaction can mutate anything.
pub fn validate_canonical_publication_event(
    conversation_id: &ConversationId,
    start: &PublicationStreamStart,
    message: &MessageBlock,
    event: &RuntimeEventEnvelope,
) -> Result<(), ConversationStoreError> {
    validate_canonical_event_for_message(message, &event.event)?;
    if !matches!(message, MessageBlock::Assistant(_))
        || !matches!(
            &event.event,
            RuntimeEvent::AssistantMessageCommitted { message_id, .. }
                if message_id == &start.message_id
        )
        || rustx_conversation::message_id_of(message) != start.message_id
        || event.conversation_id != *conversation_id
        || event.attempt_id.as_ref() != Some(&start.attempt_id)
        || event.turn_id.as_ref() != Some(&start.turn_id)
    {
        return Err(ConversationStoreError::PublicationViolation(format!(
            "canonical acceptance of publication stream {} does not identify its exact Assistant generation",
            start.stream_id
        )));
    }
    Ok(())
}

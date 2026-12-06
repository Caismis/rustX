//! The durable publication plane: streams, staged frames, terminals, and audits.

use self::proposal::PublicationProposalOwner;
use super::request::configuration;
use super::request::snapshot::{
    ensure_publication_stream_tx, require_started_request_with_validation,
};
use crate::sqlite::statements::FixedStatements;
use rusqlite::OptionalExtension;
pub(in crate::sqlite) mod document;
mod held;
mod live_content;
pub mod proposal;
pub(super) use held::{HeldPublication, retire_committed_prefix};

use self::proposal::{
    load_publication_proposal_owners, validate_audit_proposal_ownership, validate_proposal_frames,
};
use super::canonical::ledger::append_transcript_reference;
use super::journal::validate_canonical_event_for_message;
use super::request::snapshot::require_started_request_tx;
use super::{
    SqliteConversationStore, append_validation, content, decode, encode, nonnegative, observation,
    observation_receipt, optional_display_layout, seq_to_i64, storage,
};
use crate::model::snapshot::RequestSnapshot;
use crate::process_death;
use crate::{ConversationStoreError, PublicationStore, TranscriptCommitReceipt, TranscriptCursor};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use rustx_publication::{
    PublicationAudit, PublicationFrame, PublicationSettlement, PublicationStreamRecord,
    PublicationStreamStart, consolidate_audit_content,
};
use rustx_types::events::types::{EphemeralObservation, RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::message::types::MessageBlock;
use rustx_types::runtime::identity::{ConversationId, PublicationStreamId};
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
    #[allow(clippy::too_many_lines)] // One transaction validates the complete publication settlement before commit.
    fn terminalize_publication_audit(
        &self,
        start: &PublicationStreamStart,
        timestamp: DateTime<Utc>,
    ) -> Result<(PublicationAudit, crate::PublicationAuditReceipt), ConversationStoreError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                crate::sqlite::sqlite_error(
                    &error,
                    format!("publication audit transaction: {error}"),
                )
            })?;
        #[cfg(any(test, feature = "test-hooks"))]
        if Self::consume(&self.fail_publication_audit_remaining) {
            return Err(storage("fault injected: publication audit commit"));
        }
        let stream_id = &start.stream_id;
        let mut requests = configuration::Validation::new(&transaction);
        let stream = ensure_publication_stream_tx(&mut requests, &self.conversation_id, start)?;
        let (snapshot, _, completed_sequence) = require_started_request_with_validation(
            &mut requests,
            &self.conversation_id,
            &stream.start.request_id,
        )?;
        validate_publication_generation(&snapshot, &stream.start)?;
        if let Some(settlement) = stream.settlement {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication stream {stream_id} already settled as {}",
                settlement.as_str()
            )));
        }
        if stream.terminal_sequence.is_some()
            && !request_outcome_is_durable(
                &transaction,
                &self.conversation_id,
                &snapshot,
                completed_sequence,
            )?
        {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication audit for {stream_id} has U without the exact successful provider outcome"
            )));
        }
        // The kind is derived from durable evidence, never supplied: U
        // present means the released output was complete but never accepted;
        // U absent means publication never reached its own terminal boundary.
        let kind = stream.audit_kind();
        let executed: Option<String> = transaction
            .query_row(
                "SELECT call_id FROM publication_proposals WHERE stream_id=?1 AND executed=1 LIMIT 1",
                [stream_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| crate::sqlite::sqlite_error(&error,format!("publication proposal execution probe: {error}")))?;
        if let Some(call_id) = executed {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication stream {stream_id} cannot terminalize as an audit: proposal {call_id} already has a Tool Plane execution fact"
            )));
        }
        let frames = document::frames(&transaction, stream_id)?;
        let content = consolidate_audit_content(&frames);
        validate_audit_proposal_ownership(&transaction, stream_id, &content)?;
        let audit = PublicationAudit {
            stream_id: stream_id.clone(),
            attempt_id: stream.start.attempt_id.clone(),
            turn_id: stream.start.turn_id.clone(),
            request_id: stream.start.request_id.clone(),
            message_id: stream.start.message_id.clone(),
            kind,
            content,
            settled_at: timestamp,
        };
        let _ = optional_display_layout(&transaction, || {
            content::settle_audit(&transaction, &audit, &frames)
        })?;
        let settlement = PublicationSettlement::from(kind);
        transaction
            .execute(
                "INSERT INTO publication_audits(stream_id,audit_json) VALUES(?1,?2)",
                params![stream_id.as_str(), encode(&audit, "publication audit")?],
            )
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("insert publication audit: {error}"))
            })?;
        let transcript_cursor =
            append_transcript_reference(&transaction, "publication_audit", stream_id.as_str())?;
        // Consolidation replaces the transient frames: the durable footprint
        // of a settled audit is one bounded object, never O(frames) rows.
        transaction
            .execute_cached(
                "UPDATE publication_proposals SET settlement=?1 WHERE stream_id=?2",
                params![settlement.as_str(), stream_id.as_str()],
            )
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("ban audited tool proposals: {error}"))
            })?;
        document::settle(&transaction, stream_id, settlement)?;
        let receipt = audit_observation_receipt(
            &transaction,
            &self.conversation_id,
            &audit,
            transcript_cursor,
        )?;
        process_death::reach("before:terminalize_publication_audit");
        transaction.commit().map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("publication audit commit: {error}"))
        })?;
        process_death::reach("after:terminalize_publication_audit");
        Ok((audit, receipt))
    }
    fn load_unsettled_publication_streams(
        &self,
    ) -> Result<Vec<PublicationStreamRecord>, ConversationStoreError> {
        let connection = self.lock()?;
        document::unsettled(&connection, &self.conversation_id)
    }
    fn load_publication_audit(
        &self,
        stream_id: &PublicationStreamId,
    ) -> Result<Option<PublicationAudit>, ConversationStoreError> {
        let connection = self.lock()?;
        let json: Option<String> = connection
            .query_row(
                "SELECT audit_json FROM publication_audits WHERE stream_id=?1",
                [stream_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| {
                crate::sqlite::sqlite_error(&error, format!("publication audit read: {error}"))
            })?;
        json.map(|json| decode(&json, "publication audit"))
            .transpose()
    }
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

pub fn audit_observation_receipt(
    connection: &Connection,
    conversation: &ConversationId,
    audit: &PublicationAudit,
    cursor: TranscriptCursor,
) -> Result<crate::PublicationAuditReceipt, ConversationStoreError> {
    let read_cut = observation::cut(connection, conversation)?;
    let summary = observation::audit_summary(audit);
    let _ = optional_display_layout(connection, || {
        observation::index::index_audit(connection, audit, cursor)?;
        connection.execute("UPDATE transcript_entries SET journal_position=?1 WHERE reference_kind='publication_audit' AND reference_id=?2",params![read_cut.read.journal,audit.stream_id.as_str()]).map_err(|error|crate::sqlite::sqlite_error(&error,error.to_string()))?;
        Ok(())
    })?;
    let bytes:Option<Vec<u8>>=connection.query_row("SELECT header_json FROM transcript_entries WHERE reference_kind='publication_audit' AND reference_id=?1",[audit.stream_id.as_str()],|row|row.get(0)).optional().ok().flatten();
    let header = bytes
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| crate::observation::TranscriptHeader {
            tool_calls: Vec::new(),
            publication_settlement: Some(
                crate::observation::transcript::RuntimeClientPublicationSettlementRecord {
                    settlement: summary.clone().into(),
                    transcript_cursor: cursor.into(),
                    read_cut: read_cut.clone(),
                },
            ),
            cursor,
            reference_kind: "publication_audit".into(),
            reference_id: format!("transcript:{}", cursor.get()),
            message: None,
            display: None,
            content: Vec::new(),
            collections: Vec::new(),
            deferred: true,
        });
    Ok(crate::PublicationAuditReceipt {
        summary,
        transcript_cursor: cursor,
        header,
        read_cut,
    })
}

pub struct PreparedPublicationFrames {
    pub stream: PublicationStreamRecord,
    owners: Vec<PublicationProposalOwner>,
}

/// Validate sequence, stream identity and proposal ownership before either
/// retaining a live prefix or consuming final frames in canonical settlement.
pub fn prepare_publication_frames_tx(
    transaction: &Transaction<'_>,
    frames: &[PublicationFrame],
) -> Result<PreparedPublicationFrames, ConversationStoreError> {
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
    let mut owners = load_publication_proposal_owners(transaction, stream_id)?;

    // Preflight the complete transaction before inserting a frame or changing
    // an ownership row. In particular, a suffix/completion cannot become an
    // orphaned audit proposal merely because it appeared in a later batch.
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
    validate_proposal_frames(stream_id, frames, &mut owners)?;

    Ok(PreparedPublicationFrames { stream, owners })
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
    let prepared = prepare_publication_frames_tx(transaction, frames)?;
    let mut content =
        live_content::LiveContent::load(transaction, conversation_id, &prepared.stream.start)?;
    let receipts = content.apply(conversation_id, &prepared.stream.start, frames)?;
    persist_publication_progress_tx(transaction, &prepared)?;
    document::append(
        transaction,
        conversation_id,
        &prepared.stream.start.stream_id,
        frames,
    )?;
    Ok((prepared.stream, receipts))
}

pub fn persist_publication_progress_tx(
    transaction: &Transaction<'_>,
    prepared: &PreparedPublicationFrames,
) -> Result<(), ConversationStoreError> {
    let stream_id = &prepared.stream.start.stream_id;
    for owner in &prepared.owners {
        match owner.persisted_state {
            None => {
                transaction
                    .execute(
                        "INSERT INTO publication_proposals(stream_id,call_id,block_index,tool_id,tool_name,state,executed,settlement)
                         VALUES(?1,?2,?3,?4,?5,?6,0,NULL)",
                        params![
                            stream_id.as_str(),
                            owner.call_id.as_str(),
                            i64::from(owner.block_index.get()),
                            owner.tool_id.as_str(),
                            owner.name,
                            owner.state.as_str(),
                        ],
                    )
                    .map_err(|error| crate::sqlite::sqlite_error(&error,format!("register tool proposal: {error}")))?;
            }
            Some(previous) if previous != owner.state => {
                transaction
                    .execute(
                        "UPDATE publication_proposals SET state=?1 WHERE stream_id=?2 AND call_id=?3",
                        params![owner.state.as_str(), stream_id.as_str(), owner.call_id.as_str()],
                    )
                    .map_err(|error| crate::sqlite::sqlite_error(&error,format!("advance tool proposal state: {error}")))?;
            }
            Some(_) => {}
        }
    }
    Ok(())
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
            RuntimeEvent::AssistantMessageCommitted { message_id }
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

//! Immutable Request Snapshot storage, bounded reads, and identity validation.

use super::{configuration, validate_request_start_metadata};
use crate::ConversationStoreError;
use crate::model::snapshot::RequestSnapshot;
use crate::sqlite::canonical::ledger::load_message;
use crate::sqlite::journal::validate_event_identity;
use crate::sqlite::publication::{
    read_publication_stream, require_publication_stream, validate_publication_generation,
};
use crate::sqlite::request::contribution::validate_carryover_snapshot;
use crate::sqlite::statements::FixedStatements;
#[cfg(any(test, feature = "test-hooks"))]
use crate::sqlite::storage;
use crate::sqlite::{decode, sequence_from_i64, sqlite_error};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, Transaction, params};
use rustx_publication::{PublicationStreamRecord, PublicationStreamStart};
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::model::types::ModelRequest;
use rustx_types::runtime::identity::AttemptId;
use rustx_types::runtime::identity::TurnId;
use rustx_types::runtime::identity::{ConversationId, RequestId};
use sha2::Digest;
use sha2::Sha256;
use std::sync::Arc;

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    pub static REQUEST_INPUT_RECONSTRUCTIONS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn take_request_input_reconstructions() -> (usize, usize) {
    REQUEST_INPUT_RECONSTRUCTIONS.with(|count| count.replace((0, 0)))
}

pub fn reconstruct_snapshot_input(
    connection: &Connection,
    conversation: &ConversationId,
    snapshot: &RequestSnapshot,
) -> Result<ModelRequest, ConversationStoreError> {
    #[cfg(feature = "issue-387-profile")]
    crate::sqlite::session_profile::RECONSTRUCTIONS
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    #[cfg(any(test, feature = "test-hooks"))]
    REQUEST_INPUT_RECONSTRUCTIONS.with(|count| {
        let (requests, originals) = count.get();
        count.set((requests + 1, originals));
    });
    snapshot
        .reconstruct_with(|source| load_original(connection, conversation, source))
        .map_err(|e| ConversationStoreError::InvalidReference(e.to_string()))
}

pub(in crate::sqlite) fn load_original(
    connection: &Connection,
    conversation: &ConversationId,
    source: &rustx_types::model::projected::CanonicalMessageRef,
) -> Result<
    rustx_types::message::types::MessageBlock,
    crate::model::snapshot::RequestReconstructionError,
> {
    if &source.conversation_id != conversation {
        return Err(
            crate::model::snapshot::RequestReconstructionError::Conversation(
                "frozen source scope mismatch".into(),
            ),
        );
    }
    #[cfg(any(test, feature = "test-hooks"))]
    REQUEST_INPUT_RECONSTRUCTIONS.with(|count| {
        let (requests, originals) = count.get();
        count.set((requests, originals + 1));
    });
    #[cfg(feature = "issue-387-profile")]
    crate::sqlite::session_profile::ORIGINALS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    load_message(connection, &source.message_id).map_err(|e| {
        crate::model::snapshot::RequestReconstructionError::Conversation(e.to_string())
    })
}

pub fn validate_accepted_continuation_source(
    connection: &Connection,
    conversation: &ConversationId,
    snapshot: &RequestSnapshot,
) -> Result<(), ConversationStoreError> {
    let Some(source) = &snapshot.continuation_source else {
        return if snapshot.continuation.is_none() {
            Ok(())
        } else {
            Err(ConversationStoreError::InvalidReference(
                "continuation has no accepted-output source".into(),
            ))
        };
    };
    if snapshot.continuation.is_none()
        || source.request_id == snapshot.request_id
        || &source.assistant.conversation_id != conversation
    {
        return Err(ConversationStoreError::InvalidReference(
            "invalid actual continuation source ownership".into(),
        ));
    }
    let previous = load_request_snapshot(connection, conversation, &source.request_id)?;
    if previous.provisional_message_id != source.assistant.message_id {
        return Err(ConversationStoreError::InvalidReference(
            "continuation source is not the prior request's accepted output".into(),
        ));
    }
    let output = load_message(connection, &source.assistant.message_id)?;
    let input = reconstruct_snapshot_input(connection, conversation, &previous)?;
    let expected =
        rustx_types::runtime::continuation::AcceptedOutputContinuationSource::from_accepted_output(
            previous.request_id,
            conversation,
            input.messages.semantic_fingerprint(),
            &output,
        )
        .map_err(ConversationStoreError::InvalidReference)?;
    if source != &expected {
        return Err(ConversationStoreError::InvalidReference(
            "continuation accepted-output or covered-input integrity mismatch".into(),
        ));
    }
    Ok(())
}

pub fn load_request_snapshot(
    connection: &Connection,
    conversation: &ConversationId,
    request_id: &RequestId,
) -> Result<RequestSnapshot, ConversationStoreError> {
    load_request_snapshot_bounded(
        connection,
        conversation,
        request_id,
        configuration::MAX_BYTES,
    )
}

fn load_snapshot_start(
    connection: &Connection,
    conversation: &ConversationId,
    request_id: &RequestId,
    started_position: Option<i64>,
    observed_start: Option<u64>,
) -> Result<RuntimeEventEnvelope, ConversationStoreError> {
    let missing = || {
        ConversationStoreError::InvalidReference(format!(
            "request snapshot {request_id} start event is unavailable"
        ))
    };
    let lookup = |error| sqlite_error(&error, format!("request start event lookup: {error}"));
    let mut statement = connection
        .prepare_cached(
            "SELECT wire_sequence,event_id,wire_conversation_id,attempt_id,turn_id,event_json,
                event_json_digest,trace_anchor_total
         FROM conversation_entries WHERE position=?1 AND wire_sequence IS NOT NULL",
        )
        .map_err(lookup)?;
    let mut rows = statement
        .query([started_position.ok_or_else(missing)?])
        .map_err(lookup)?;
    let row = rows.next().map_err(lookup)?.ok_or_else(missing)?;
    let event = crate::sqlite::journal::decode_journal_row(row, conversation)?;
    if let Some(start) = observed_start {
        let json = row
            .get_ref(5)
            .map_err(lookup)?
            .as_str()
            .map_err(|_| missing())?;
        let digest: Option<[u8; 32]> = row.get(6).map_err(lookup)?;
        let anchor: Option<u64> = row.get(7).map_err(lookup)?;
        if event.sequence != start
            || start == 0
            || digest != Some(crate::sqlite::observation_event::event_digest(json))
            || anchor
                != crate::sqlite::observation_statistics::trace_total(connection, start - 1)?
                    .checked_add(1)
        {
            return Err(ConversationStoreError::InvalidReference(
                "request start event integrity mismatch".into(),
            ));
        }
    }
    Ok(event)
}

pub fn load_request_snapshot_bounded(
    connection: &Connection,
    conversation: &ConversationId,
    request_id: &RequestId,
    max_bytes: usize,
) -> Result<RequestSnapshot, ConversationStoreError> {
    read_frozen_bounded(connection, conversation, request_id, max_bytes, None)?
        .select(connection, conversation, super::input::Selection::Complete)
        .map(|(snapshot, _)| snapshot)
}

pub(in crate::sqlite) struct FrozenRequest {
    pub metadata: RequestSnapshot,
    input: super::input::Stored,
}

impl FrozenRequest {
    pub(in crate::sqlite) fn select(
        mut self,
        connection: &Connection,
        scope: &ConversationId,
        selection: super::input::Selection<'_>,
    ) -> Result<(RequestSnapshot, usize), ConversationStoreError> {
        let (input, total) = self
            .input
            .select(connection, scope, &self.metadata, selection)?;
        self.metadata.input = input;
        Ok((self.metadata, total))
    }
}

pub(in crate::sqlite) fn read_observed(
    connection: &Connection,
    conversation: &ConversationId,
    request_id: &RequestId,
    start: u64,
) -> Result<FrozenRequest, ConversationStoreError> {
    read_frozen_bounded(
        connection,
        conversation,
        request_id,
        configuration::MAX_BYTES,
        Some(start),
    )
}

macro_rules! request_metadata {
    ($select:literal) => {
        concat!(
            "WITH envelope AS MATERIALIZED (
                SELECT json_extract(content,'$.snapshot','$.manifest_digest','$.input_digest') AS parts, position, scope
                FROM addressed_revisions WHERE kind='request' AND key=?1 AND scope=rustx_conversation_row()
            ), request AS (
                SELECT parts->0 AS snapshot_json, parts->>1 AS digest, parts->>2 AS input_digest,
                       position, scope FROM envelope
            ) ",
            $select
        )
    };
}

#[allow(clippy::too_many_lines)]
fn read_frozen_bounded(
    connection: &Connection,
    conversation: &ConversationId,
    request_id: &RequestId,
    max_bytes: usize,
    observed_start: Option<u64>,
) -> Result<FrozenRequest, ConversationStoreError> {
    // Check the metadata budget before SQLite returns an owned JSON value.
    let metadata_limit = max_bytes.min(64 * 1024 * 1024);
    #[cfg(any(test, feature = "test-hooks"))]
    REQUEST_SNAPSHOT_READ_WORK.with(|work| {
        let (queries, bytes) = work.get();
        work.set((queries + 1, bytes));
    });
    let sql = format!(
        request_metadata!(
            "SELECT CASE WHEN ({size})<=?2 THEN snapshot_json END,position,
                CASE WHEN typeof(digest)='text' AND octet_length(digest)=64 THEN digest ELSE '' END,
                coalesce(({size})>67108864,1),
                CASE WHEN typeof(input_digest)='text' AND octet_length(input_digest)=64
                     THEN input_digest ELSE '' END
          FROM request"
        ),
        size = configuration::MATERIALIZED_BYTES_SQL
    );
    let (json, started_sequence, digest, native_oversized, input_digest): (
        Option<String>,
        Option<i64>,
        String,
        bool,
        String,
    ) = connection
        .query_row(
            &sql,
            params![
                request_id.as_str(),
                metadata_limit,
                configuration::NORMALIZATION_OVERHEAD
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    read_manifest_digest(row, 2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("request snapshot lookup: {error}"))
        })?
        .ok_or_else(|| ConversationStoreError::RequestNotFound(request_id.clone()))?;
    let json = json.ok_or_else(|| {
        if native_oversized {
            ConversationStoreError::InvalidReference(
                "frozen request record exceeds the byte budget".into(),
            )
        } else {
            crate::context_resources::bound(
                "historical frozen request exceeds materialization bound",
            )
        }
    })?;
    #[cfg(any(test, feature = "test-hooks"))]
    REQUEST_SNAPSHOT_READ_WORK.with(|work| {
        let (queries, bytes) = work.get();
        work.set((queries, bytes + json.len()));
    });
    if input_digest.is_empty() || stored_snapshot_digest(&json, &input_digest) != digest {
        return Err(ConversationStoreError::InvalidReference(
            "frozen request manifest integrity mismatch".into(),
        ));
    }
    let event = load_snapshot_start(
        connection,
        conversation,
        request_id,
        started_sequence,
        observed_start,
    )?;
    let (snapshot, metadata_bytes) = configuration::full(connection, &json, max_bytes)?;
    let input_budget = max_bytes
        .min(configuration::MAX_BYTES)
        .checked_sub(metadata_bytes.saturating_sub(2))
        .ok_or_else(|| {
            crate::context_resources::bound(
                "historical frozen request exceeds materialization bound",
            )
        })?;
    validate_snapshot_identity(&snapshot)?;
    if snapshot.request_id != *request_id {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request snapshot row {request_id} contains a different RequestId"
        )));
    }
    validate_request_start_metadata(&snapshot, &event)?;
    if !snapshot.input.is_empty() {
        return Err(ConversationStoreError::InvalidReference(
            "normalized frozen request metadata contains selected input".into(),
        ));
    }
    let input = super::input::read(connection, &snapshot, &input_digest, input_budget)?;
    Ok(FrozenRequest {
        metadata: snapshot,
        input,
    })
}

pub const REQUEST_START_PROBE_SQL: &str =
    "SELECT wire_sequence,event_id,wire_conversation_id,attempt_id,turn_id,event_json
    FROM entries INDEXED BY entries_journal_request_id_kind_idx
    WHERE conversation_id=rustx_conversation_row() AND event_request_id=?1
      AND event_kind='model_request_started'
    ORDER BY wire_sequence LIMIT 2";

pub const REQUEST_OUTCOME_PROBE_SQL: &str =
    "SELECT event_json FROM conversation_entries WHERE wire_sequence=(SELECT min(wire_sequence) FROM (
    SELECT (SELECT wire_sequence FROM entries INDEXED BY entries_journal_request_id_kind_idx
        WHERE conversation_id=rustx_conversation_row() AND event_request_id=?1
          AND event_kind='model_request_completed'
        ORDER BY wire_sequence LIMIT 1) AS wire_sequence
    UNION ALL
    SELECT (SELECT wire_sequence FROM entries INDEXED BY entries_journal_request_id_kind_idx
        WHERE conversation_id=rustx_conversation_row() AND event_request_id=?1
          AND event_kind='model_request_failed'
        ORDER BY wire_sequence LIMIT 1)))";

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    pub static REQUEST_PROBE_WORK: std::cell::Cell<(usize,usize)> = const { std::cell::Cell::new((0,0)) };
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn record_start_probe_work(json: &str) {
    REQUEST_PROBE_WORK.with(|work| {
        let (rows, bytes) = work.get();
        work.set((rows + 1, bytes + json.len()));
    });
}

pub fn has_request_journal_fact_tx(
    transaction: &Transaction<'_>,
    request_id: &RequestId,
) -> Result<bool, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    let _probe = crate::sqlite::start_probe::activate(
        request_id.as_str(),
        crate::sqlite::AuxiliaryStartProbe::Orphan,
    );

    transaction
        .query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM entries INDEXED BY entries_journal_request_id_kind_idx
             WHERE conversation_id=rustx_conversation_row() AND event_request_id=?1 LIMIT 1)",
            [request_id.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("request owner orphan probe: {error}")))
}

pub fn find_request_start_event(
    transaction: &Connection,
    request_id: &RequestId,
) -> Result<Option<RuntimeEventEnvelope>, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    let _probe = crate::sqlite::start_probe::activate(
        request_id.as_str(),
        crate::sqlite::AuxiliaryStartProbe::StartEvent,
    );

    let mut statement = transaction
        .prepare_cached(REQUEST_START_PROBE_SQL)
        .map_err(|error| sqlite_error(&error, format!("request-start event probe: {error}")))?;
    let rows = statement
        .query_map([request_id.as_str()], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .map_err(|error| sqlite_error(&error, format!("request-start event query: {error}")))?;
    let mut found = None;
    for row in rows {
        let (sequence, event_id, conversation_id, attempt_id, turn_id, json) =
            row.map_err(|error| sqlite_error(&error, format!("request-start event row: {error}")))?;
        #[cfg(any(test, feature = "test-hooks"))]
        record_start_probe_work(&json);
        if found.is_some() {
            return Err(ConversationStoreError::InvalidReference(format!(
                "request {request_id} has duplicate request-start facts"
            )));
        }
        let event: RuntimeEventEnvelope = decode(&json, "request-start event")?;
        if !matches!(
            &event.event,
            RuntimeEvent::ModelRequestStarted {
                request_id: candidate,
                ..
            } if candidate == request_id
        ) {
            return Err(ConversationStoreError::InvalidReference(format!(
                "request-start lookup for {request_id} returned a different fact"
            )));
        }
        if event.sequence != sequence_from_i64(sequence)?
            || event.event_id.as_str() != event_id
            || event.conversation_id.as_str() != conversation_id
            || event.attempt_id.as_ref().map(AttemptId::as_str) != attempt_id.as_deref()
            || event.turn_id.as_ref().map(TurnId::as_str) != turn_id.as_deref()
        {
            return Err(ConversationStoreError::InvalidReference(format!(
                "request-start fact for {request_id} disagrees with its stored envelope"
            )));
        }
        validate_event_identity(&event)?;
        found = Some(event);
    }
    Ok(found)
}

/// Reads one Request Snapshot row through the same durable decoder used by
/// request history. The row's denormalized Surface and sequence columns are
/// checked against the frozen JSON so publication cannot trust a mismatched
/// tuple assembled by a caller.
/// Scalar request identity and configuration, with no selected-input hydration.
/// Full reads decode the selected input from its field in the request document.
#[derive(Debug)]
pub struct StoredRequestMetadata(pub Arc<RequestSnapshot>);

impl std::ops::Deref for StoredRequestMetadata {
    type Target = RequestSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

pub type RequestSnapshotRow = (StoredRequestMetadata, Option<u64>, Option<u64>);

pub type StartedRequestRow = (StoredRequestMetadata, u64, Option<u64>);

type StoredSnapshotRow = (Option<String>, Option<i64>, Option<i64>, String, String);

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    pub static REQUEST_SNAPSHOT_READ_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    pub static MANIFEST_DIGEST_READ_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

pub fn read_manifest_digest(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<String> {
    let digest: String = row.get(index)?;
    #[cfg(any(test, feature = "test-hooks"))]
    MANIFEST_DIGEST_READ_WORK.with(|work| {
        let (rows, bytes) = work.get();
        work.set((rows + 1, bytes + digest.len()));
    });
    Ok(digest)
}

pub fn read_request_snapshot_with_validation(
    validation: &mut configuration::Validation<'_, '_>,
    request_id: &RequestId,
) -> Result<Option<RequestSnapshotRow>, ConversationStoreError> {
    let transaction = validation.transaction();
    #[cfg(any(test, feature = "test-hooks"))]
    REQUEST_SNAPSHOT_READ_WORK.with(|work| {
        let (queries, bytes) = work.get();
        work.set((queries + 1, bytes));
    });
    let row: Option<StoredSnapshotRow> = transaction
        .query_row_cached(
            request_metadata!(
                "SELECT CASE WHEN octet_length(snapshot_json)<=67125850 THEN snapshot_json END, started.wire_sequence,
                    (SELECT wire_sequence FROM conversation_entries WHERE event_request_id=?1 AND event_kind='model_request_completed' ORDER BY wire_sequence LIMIT 1),
                    CASE WHEN typeof(digest)='text' AND octet_length(digest)=64 THEN digest ELSE '' END,
                    CASE WHEN typeof(input_digest)='text' AND octet_length(input_digest)=64 THEN input_digest ELSE '' END
                 FROM request d LEFT JOIN conversation_entries started ON started.position=d.position AND started.conversation_id=d.scope"
            ),
            [request_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, read_manifest_digest(row, 3)?, row.get(4)?)),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, format!("request snapshot transaction lookup: {error}")))?;
    let Some((json, started_sequence, completed_sequence, digest, input_digest)) = row else {
        return Ok(None);
    };
    let json = json.ok_or_else(|| {
        ConversationStoreError::InvalidReference(
            "frozen request record exceeds the byte budget".into(),
        )
    })?;
    #[cfg(any(test, feature = "test-hooks"))]
    REQUEST_SNAPSHOT_READ_WORK.with(|work| {
        let (queries, bytes) = work.get();
        work.set((queries, bytes + json.len()));
    });
    if input_digest.is_empty() || stored_snapshot_digest(&json, &input_digest) != digest {
        return Err(ConversationStoreError::InvalidReference(
            "frozen request manifest integrity mismatch".into(),
        ));
    }
    let snapshot = validation.metadata(&json)?;
    validate_snapshot_identity(&snapshot)?;
    if !snapshot.input.is_empty() {
        return Err(ConversationStoreError::InvalidReference(
            "normalized frozen request metadata contains selected input".into(),
        ));
    }
    if snapshot.request_id != *request_id {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request snapshot row {request_id} contains a different RequestId"
        )));
    }
    Ok(Some((
        StoredRequestMetadata(snapshot),
        started_sequence.map(sequence_from_i64).transpose()?,
        completed_sequence.map(sequence_from_i64).transpose()?,
    )))
}

pub fn read_request_snapshot_tx(
    transaction: &Transaction<'_>,
    request_id: &RequestId,
) -> Result<Option<RequestSnapshotRow>, ConversationStoreError> {
    read_request_snapshot_with_validation(
        &mut configuration::Validation::new(transaction),
        request_id,
    )
}

pub fn require_started_request_with_validation(
    validation: &mut configuration::Validation<'_, '_>,
    conversation_id: &ConversationId,
    request_id: &RequestId,
) -> Result<StartedRequestRow, ConversationStoreError> {
    let transaction = validation.transaction();
    let Some(row) = read_request_snapshot_with_validation(validation, request_id)? else {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request snapshot {request_id} does not exist"
        )));
    };
    validate_started_request_row_tx(transaction, conversation_id, request_id, row)
}

/// First durable output owns stream admission. A request with no durable output
/// needs no separate stream-opening transaction or recovery-only empty row.
/// Existing streams must retain the exact generation supplied by their owner.
pub fn ensure_publication_stream_tx(
    requests: &mut configuration::Validation<'_, '_>,
    conversation_id: &ConversationId,
    start: &PublicationStreamStart,
) -> Result<PublicationStreamRecord, ConversationStoreError> {
    let transaction = requests.transaction();
    if let Some(existing) = read_publication_stream(transaction, &start.stream_id)? {
        if existing.start != *start {
            return Err(ConversationStoreError::PublicationViolation(format!(
                "publication stream {} does not identify the exact Request Snapshot generation",
                start.stream_id
            )));
        }
        return Ok(existing);
    }
    let (snapshot, _, _) =
        require_started_request_with_validation(requests, conversation_id, &start.request_id)?;
    validate_publication_generation(&snapshot, start)?;
    crate::sqlite::publication::document::create(transaction, conversation_id, start)?;
    let inserted = require_publication_stream(transaction, &start.stream_id)?;
    if inserted.start != *start
        || inserted.terminal_sequence.is_some()
        || inserted.settlement.is_some()
    {
        return Err(ConversationStoreError::PublicationViolation(
            "publication admission changed the request generation or settlement".into(),
        ));
    }
    Ok(inserted)
}

/// Proves that a Request Snapshot has exactly one durable request-start fact
/// and that the fact's envelope identifies the same conversation, attempt,
/// turn, request, and model.
pub fn require_started_request_tx(
    transaction: &Transaction<'_>,
    conversation_id: &ConversationId,
    request_id: &RequestId,
) -> Result<StartedRequestRow, ConversationStoreError> {
    require_started_request_with_validation(
        &mut configuration::Validation::new(transaction),
        conversation_id,
        request_id,
    )
}

pub fn verified_started_request_tx(
    transaction: &Transaction<'_>,
    conversation_id: &ConversationId,
    request_id: &RequestId,
) -> Result<(RequestSnapshot, RuntimeEventEnvelope), ConversationStoreError> {
    let Some((snapshot, started_sequence, _)) = read_request_snapshot_tx(transaction, request_id)?
    else {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request snapshot {request_id} does not exist"
        )));
    };
    let Some(started_sequence) = started_sequence else {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request snapshot {request_id} has no durable start sequence"
        )));
    };
    let started = find_request_start_event(transaction, request_id)?.ok_or_else(|| {
        ConversationStoreError::InvalidReference(format!(
            "request snapshot {request_id} has no durable request-start fact"
        ))
    })?;
    if started.sequence != started_sequence {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request snapshot {request_id} start sequence disagrees with its request-start fact"
        )));
    }
    if started.conversation_id != *conversation_id {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request-start fact for {request_id} belongs to a foreign conversation"
        )));
    }
    validate_request_start_metadata(&snapshot, &started)?;
    Ok((Arc::unwrap_or_clone(snapshot.0), started))
}

/// Reuses a row decoded in this same transaction, preserving all original start
/// checks. Callers retain their operation-specific missing-row diagnostic.
pub fn validate_started_request_row_tx(
    transaction: &Transaction<'_>,
    conversation_id: &ConversationId,
    request_id: &RequestId,
    (snapshot, started_sequence, completed_sequence): RequestSnapshotRow,
) -> Result<StartedRequestRow, ConversationStoreError> {
    let Some(started_sequence) = started_sequence else {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request snapshot {request_id} has no durable start sequence"
        )));
    };
    let Some(started) = find_request_start_event(transaction, request_id)? else {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request snapshot {request_id} has no durable request-start fact"
        )));
    };
    if started.sequence != started_sequence {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request snapshot {request_id} start sequence disagrees with its request-start fact"
        )));
    }
    if started.conversation_id != *conversation_id {
        return Err(ConversationStoreError::InvalidReference(format!(
            "request-start fact for {request_id} belongs to a foreign conversation"
        )));
    }
    validate_request_start_metadata(&snapshot, &started)?;
    Ok((snapshot, started_sequence, completed_sequence))
}

/// Finds any already durable provider terminal for one request. Both success
/// and failure are terminal outcomes: a contradictory second outcome is never
/// accepted, while only a successful outcome establishes P.
pub fn find_request_outcome_event(
    transaction: &Connection,
    request_id: &RequestId,
) -> Result<Option<RuntimeEventEnvelope>, ConversationStoreError> {
    let mut statement = transaction
        .prepare_cached(REQUEST_OUTCOME_PROBE_SQL)
        .map_err(|error| sqlite_error(&error, format!("request outcome probe: {error}")))?;
    let rows = statement
        .query_map([request_id.as_str()], |row| row.get::<_, String>(0))
        .map_err(|error| sqlite_error(&error, format!("request outcome query: {error}")))?;
    for row in rows {
        let json =
            row.map_err(|error| sqlite_error(&error, format!("request outcome row: {error}")))?;
        #[cfg(any(test, feature = "test-hooks"))]
        record_start_probe_work(&json);
        let event: RuntimeEventEnvelope = decode(&json, "request outcome")?;
        if matches!(
            &event.event,
            RuntimeEvent::ModelRequestCompleted {
                request_id: candidate,
                ..
            }
                | RuntimeEvent::ModelRequestFailed {
                    request_id: candidate,
                    ..
                } if candidate == request_id
        ) {
            return Ok(Some(event));
        }
    }
    Ok(None)
}

pub fn validate_snapshot_identity(
    snapshot: &RequestSnapshot,
) -> Result<(), ConversationStoreError> {
    let derived = snapshot.identity.request_id();
    if snapshot.request_id != derived {
        return Err(ConversationStoreError::InvalidReference(format!(
            "Request Snapshot identity {} disagrees with its RequestIdentity-derived id {derived}",
            snapshot.request_id
        )));
    }
    let derived_message = snapshot.identity.provisional_message_id();
    if snapshot.provisional_message_id != derived_message {
        return Err(ConversationStoreError::InvalidReference(format!(
            "Request Snapshot {} provisional message identity disagrees with its RequestIdentity-derived id {derived_message}",
            snapshot.request_id
        )));
    }
    validate_carryover_snapshot(snapshot)?;
    Ok(())
}

/// Binds normalized metadata to the exact selected input in the same document.
#[must_use]
pub fn stored_snapshot_digest(json: &str, input_digest: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"rustx-frozen-request\0");
    digest.update((json.len() as u64).to_le_bytes());
    digest.update(json.as_bytes());
    digest.update(input_digest.as_bytes());
    format!("{:x}", digest.finalize())
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn encode_snapshot(snapshot: &RequestSnapshot) -> Result<String, ConversationStoreError> {
    struct SnapshotBytes(Vec<u8>);
    impl std::io::Write for SnapshotBytes {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self
                .0
                .len()
                .checked_add(bytes.len())
                .is_none_or(|size| size > 64 * 1024 * 1024)
            {
                return Err(std::io::Error::other(
                    "frozen request exceeds storage byte budget",
                ));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut metadata = snapshot.clone();
    metadata.input.clear();
    let mut writer = SnapshotBytes(Vec::new());
    serde_json::to_writer(&mut writer, &metadata)
        .map_err(|error| storage(format!("request snapshot encoding: {error}")))?;
    String::from_utf8(writer.0).map_err(|error| storage(error.to_string()))
}

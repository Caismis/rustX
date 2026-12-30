//! Message Ledger and Surface appends and replay inside the caller's transaction.

pub(super) mod seed_copy;

use crate::sqlite::history::{LedgerSegment, load_ledger_segments};
use crate::sqlite::history_cache;
use crate::sqlite::inbox::pending_message_exists;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{
    decode, encode, map_insert_error, nonnegative, observation, observation_state,
    optional_display_layout, projection, seq_to_i64, storage,
};
use crate::{ConversationStoreError, DurableConversationHead, TranscriptCursor};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, Transaction, params};
use rustx_conversation::{SurfaceOp, SurfaceRevision};
use rustx_types::events::types::RuntimeEventEnvelope;
use rustx_types::message::types::{InboundKind, MessageBlock, UserSource};
use rustx_types::runtime::identity::{AttemptId, MessageId, ToolCallId, ToolId, TurnId};
use std::collections::BTreeSet;

pub fn ensure_surface_head(transaction: &Transaction<'_>) -> Result<(), ConversationStoreError> {
    let (surface, ledger) = surface_and_ledger(transaction, None)?;
    if surface.is_some() {
        return Ok(());
    }
    if ledger.ordinal != 0 {
        return Err(ConversationStoreError::InvalidReference(
            "canonical frontier metadata missing".into(),
        ));
    }
    transaction
        .execute(
            "UPDATE conversations SET record=json_set(record,'$.surface_revision',0,'$.surface_generation',0) WHERE rowid=rustx_conversation_row()",
            [],
        )
        .map_err(|e| storage(e.to_string()))?;
    Ok(())
}

pub(in crate::sqlite) struct Ledger {
    pub ordinal: i64,
    segments: Vec<LedgerSegment>,
}

fn surface_and_ledger(
    connection: &Connection,
    cache: Option<&history_cache::Owner>,
) -> Result<(Option<i64>, Ledger), ConversationStoreError> {
    let (revision, generation, local): (Option<i64>, Option<i64>, Option<i64>) = connection
        .query_row_cached(
            "SELECT c.record->>'$.surface_revision',c.record->>'$.surface_generation',
                    CASE WHEN c.parent_id IS NULL THEN coalesce(e.message_ordinal,0) END
             FROM main.conversations c LEFT JOIN main.entries e INDEXED BY entries_message_ordinal
               ON e.conversation_id=c.id AND e.message_ordinal IS NOT NULL
             WHERE c.id=rustx_conversation_row()
             ORDER BY e.message_ordinal DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("load Surface head: {error}"))
        })?;
    if revision.is_some() != generation.is_some() {
        return Err(ConversationStoreError::InvalidReference(
            "canonical frontier metadata is incomplete".into(),
        ));
    }
    let ledger = if let Some(ordinal) = local {
        Ledger {
            ordinal,
            segments: Vec::new(),
        }
    } else {
        let segments = match cache {
            Some(cache) => cache.ledger_segments(connection)?,
            None => load_ledger_segments(connection, None)?,
        };
        let ordinal = seq_to_i64(
            segments
                .iter()
                .map(|segment| segment.ordinal)
                .max()
                .unwrap_or_default(),
        )?;
        Ledger { ordinal, segments }
    };
    Ok((revision, ledger))
}

pub(in crate::sqlite) fn head_frontier(
    connection: &Connection,
    cache: Option<&history_cache::Owner>,
) -> Result<(Ledger, Option<crate::projection::ProjectionCheckpoint>), ConversationStoreError> {
    let (revision, ledger) = surface_and_ledger(connection, cache)?;
    if revision.is_none_or(|revision| revision != ledger.ordinal) && ledger.ordinal != 0 {
        return Err(ConversationStoreError::InvalidReference(
            "canonical frontier metadata is missing or inconsistent".into(),
        ));
    }
    let checkpoint = projection::head(connection)?;
    let base = checkpoint
        .as_ref()
        .map_or(0, |checkpoint| checkpoint.candidate.base_frontier.0);
    if base > nonnegative(ledger.ordinal, "canonical frontier")? {
        return Err(ConversationStoreError::InvalidReference(
            "checkpoint base exceeds canonical frontier".into(),
        ));
    }
    Ok((ledger, checkpoint))
}

pub fn load_head(
    connection: &Connection,
) -> Result<DurableConversationHead, ConversationStoreError> {
    let (ledger, checkpoint) = head_frontier(connection, None)?;
    materialize_head(connection, &ledger, checkpoint)
}

fn visit_suffix(
    connection: &Connection,
    mut after: i64,
    ledger: &Ledger,
    mut visit: impl FnMut(&str) -> Result<(), ConversationStoreError>,
) -> Result<(), ConversationStoreError> {
    if after >= ledger.ordinal {
        return Ok(());
    }
    let mut statement = connection
        .prepare_cached(
            "SELECT message_ordinal, CASE WHEN octet_length(message_id)<=4096 THEN message_id END
         FROM main.entries INDEXED BY entries_message_ordinal
         WHERE conversation_id=coalesce(?1,rustx_conversation_row()) AND id<=?2 AND message_ordinal>?3 AND message_ordinal<=?4
         ORDER BY message_ordinal",
        )
        .map_err(|e| storage(e.to_string()))?;
    let mut scan =
        |row: Option<i64>, entry: i64, through: i64| -> Result<(), ConversationStoreError> {
            if through <= after {
                return Ok(());
            }
            let mut rows = statement
                .query(params![row, entry, after, through])
                .map_err(|e| storage(e.to_string()))?;
            while let Some(row) = rows.next().map_err(|e| storage(e.to_string()))? {
                after = row.get(0).map_err(|e| storage(e.to_string()))?;
                let value = row.get_ref(1).map_err(|e| storage(e.to_string()))?;
                if value == rusqlite::types::ValueRef::Null {
                    return Err(crate::context_resources::bound(
                        "canonical identity record exceeds bound",
                    ));
                }
                visit(value.as_str().map_err(|e| storage(e.to_string()))?)?;
            }
            Ok(())
        };
    if ledger.segments.is_empty() {
        scan(None, i64::MAX, ledger.ordinal)?;
    } else {
        for segment in &ledger.segments {
            scan(
                Some(segment.row),
                seq_to_i64(segment.lineage.entry_through)?,
                seq_to_i64(segment.ordinal)?,
            )?;
        }
    }
    if after != ledger.ordinal {
        return Err(ConversationStoreError::InvalidReference(
            "missing canonical frontier".into(),
        ));
    }
    Ok(())
}

pub(super) fn visit_active(
    connection: &Connection,
    ledger: &Ledger,
    checkpoint: Option<&crate::projection::ProjectionCheckpoint>,
    mut visit: impl FnMut(&str) -> Result<(), ConversationStoreError>,
) -> Result<(), ConversationStoreError> {
    use rustx_types::context::checkpoint::CheckpointMessage;
    let mut base = 0;
    if let Some(checkpoint) = checkpoint {
        base = seq_to_i64(checkpoint.candidate.base_frontier.0)?;
        for item in checkpoint.candidate.items.iter() {
            let item = item?;
            if let CheckpointMessage::Original(reference) = &item.message {
                if !ledger_message_exists(connection, &reference.message_id)? {
                    return Err(ConversationStoreError::InvalidReference(
                        "missing checkpoint Original dependency".into(),
                    ));
                }
                visit(reference.message_id.as_str())?;
            }
        }
    }
    visit_suffix(connection, base, ledger, visit)
}

pub(in crate::sqlite) fn active_owner(
    connection: &Connection,
    owner: &MessageId,
) -> Result<bool, ConversationStoreError> {
    use rustx_types::context::checkpoint::CheckpointMessage;
    let (ledger, checkpoint) = head_frontier(connection, None)?;
    let mut base = 0;
    if let Some(checkpoint) = checkpoint {
        for item in checkpoint.candidate.items.iter() {
            if matches!(&item?.message, CheckpointMessage::Original(reference) if &reference.message_id == owner)
            {
                return ledger_message_exists(connection, owner);
            }
        }
        base = seq_to_i64(checkpoint.candidate.base_frontier.0)?;
    }
    connection.query_row_cached("SELECT EXISTS(SELECT 1 FROM ledger_entries WHERE message_id=?1 AND message_ordinal>?2 AND message_ordinal<=?3)", params![owner.as_str(), base, ledger.ordinal], |row| row.get(0)).map_err(|error| storage(error.to_string()))
}

pub(in crate::sqlite) fn validate_checkpoint_head(
    connection: &Connection,
    ledger: &Ledger,
    checkpoint: &crate::projection::ProjectionCheckpoint,
) -> Result<(), ConversationStoreError> {
    visit_active(connection, ledger, Some(checkpoint), |_| Ok(()))
}

pub(super) fn materialize_head(
    connection: &Connection,
    ledger: &Ledger,
    checkpoint: Option<crate::projection::ProjectionCheckpoint>,
) -> Result<DurableConversationHead, ConversationStoreError> {
    #[cfg(any(test, feature = "test-hooks"))]
    HEAD_MATERIALIZATIONS.with(|count| count.set(count.get() + 1));
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    let mut remaining = crate::context_resources::ResourceLimits::default().total_bytes;
    visit_active(connection, ledger, checkpoint.as_ref(), |value| {
        let id = MessageId::new(value);
        if seen.insert(id.clone()) {
            remaining = remaining
                .checked_sub(2 * (value.len() + std::mem::size_of::<MessageId>()))
                .ok_or_else(|| {
                    crate::context_resources::bound(
                        "canonical identity materialization exceeds byte budget",
                    )
                })?;
            ids.push(id);
        }
        Ok(())
    })?;
    Ok(DurableConversationHead {
        revision: SurfaceRevision::new(nonnegative(ledger.ordinal, "canonical frontier")?),
        compaction_generation: checkpoint
            .map_or(0, |checkpoint| checkpoint.activation.activation.0),
        active_message_ids: ids,
    })
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static HEAD_MATERIALIZATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(any(test, feature = "test-hooks"))]
pub fn take_head_materializations() -> usize {
    HEAD_MATERIALIZATIONS.with(|count| count.replace(0))
}

/// Appending needs the frontier, not an owned copy of every active identity.
/// Without a checkpoint the ledger UNIQUE identity constraint supplies the
/// uniqueness proof, and the durable identity frontier records how far every
/// identity has already been validated; only the tail after it is visited.
pub fn append_head(
    connection: &Connection,
) -> Result<(SurfaceRevision, u64), ConversationStoreError> {
    let (ledger, checkpoint) = head_frontier(connection, None)?;
    if let Some(checkpoint) = checkpoint {
        validate_checkpoint_head(connection, &ledger, &checkpoint)?;
        return Ok((
            SurfaceRevision::new(nonnegative(ledger.ordinal, "canonical frontier")?),
            checkpoint.activation.activation.0,
        ));
    }
    let count = validate_append_identities(connection, &ledger, false)?;
    record_identity_frontier(connection, ledger.ordinal, count)?;
    Ok((
        SurfaceRevision::new(nonnegative(ledger.ordinal, "canonical frontier")?),
        0,
    ))
}

/// Read-only validation of the same head an append would use.
pub(super) fn validate_head(
    connection: &Connection,
    cache: &history_cache::Owner,
) -> Result<SurfaceRevision, ConversationStoreError> {
    let (ledger, checkpoint) = head_frontier(connection, Some(cache))?;
    if let Some(checkpoint) = checkpoint {
        validate_checkpoint_head(connection, &ledger, &checkpoint)?;
    } else {
        validate_append_identities(connection, &ledger, false)?;
    }
    Ok(SurfaceRevision::new(nonnegative(
        ledger.ordinal,
        "canonical frontier",
    )?))
}

/// Records that every identity through `ledger` was validated, inside the
/// writer transaction that validated them.
pub fn record_identity_frontier(
    connection: &Connection,
    ledger: i64,
    count: usize,
) -> Result<(), ConversationStoreError> {
    connection
        .execute_cached(
            "UPDATE conversations SET record=json_set(record,'$.identity_through',?1,'$.identity_count',?2) WHERE rowid=rustx_conversation_row() AND ((record->>'$.identity_through')!=?1 OR (record->>'$.identity_count')!=?2)",
            params![ledger, i64::try_from(count).map_err(|_| storage("canonical identity count"))?],
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(
                &error,
                format!("record canonical identity frontier: {error}"),
            )
        })?;
    Ok(())
}

/// Validates every canonical identity through `ledger` and returns their
/// count.
///
/// The store root records the Ledger position through which identities were
/// validated when they were appended, and how many there are. That frontier
/// must name an existing row at or before the Ledger frontier; only the rows
/// after it are read, with the same per-identity and working-set bounds.
/// `from_start` ignores the frontier and validates every row.
pub(in crate::sqlite) fn validate_append_identities(
    connection: &Connection,
    ledger: &Ledger,
    from_start: bool,
) -> Result<usize, ConversationStoreError> {
    let (through, validated): (i64, i64) = if from_start {
        (0, 0)
    } else {
        connection
        .query_row_cached(
            "SELECT (record->>'$.identity_through'),(record->>'$.identity_count') FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|e| storage(e.to_string()))?
    };
    if through > ledger.ordinal || (through > 0 && !ledger_position_exists(connection, through)?) {
        return Err(ConversationStoreError::InvalidReference(
            "canonical identity frontier disagrees with the Ledger".into(),
        ));
    }
    let mut count =
        usize::try_from(validated).map_err(|_| storage("negative canonical identity count"))?;
    visit_suffix(connection, through, ledger, |_| {
        count = count
            .checked_add(1)
            .ok_or_else(|| storage("canonical identity count"))?;
        Ok(())
    })?;
    Ok(count)
}

fn ledger_position_exists(
    connection: &Connection,
    position: i64,
) -> Result<bool, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM ledger_entries WHERE message_ordinal=?1)",
            [position],
            |row| row.get(0),
        )
        .map_err(|e| storage(e.to_string()))
}

fn advance_identity_frontier(
    transaction: &Transaction<'_>,
    previous: SurfaceRevision,
    appended: SurfaceRevision,
    id: &MessageId,
) -> Result<(), ConversationStoreError> {
    if id.as_str().len() > 4096 {
        return Ok(());
    }
    transaction
        .execute_cached(
            "UPDATE conversations SET record=json_set(record,'$.identity_through',?2,'$.identity_count',(record->>'$.identity_count')+1) WHERE rowid=rustx_conversation_row() AND (record->>'$.identity_through')=?1",
            params![seq_to_i64(previous.get())?, seq_to_i64(appended.get())?],
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(
                &error,
                format!("advance canonical identity frontier: {error}"),
            )
        })?;
    Ok(())
}

pub fn update_surface_head(
    transaction: &Transaction<'_>,
    revision: SurfaceRevision,
    generation: u64,
    transcript: Option<TranscriptCursor>,
) -> Result<(), ConversationStoreError> {
    transaction
        .execute_cached(
            "UPDATE conversations SET record=json_set(record,'$.surface_revision',?1,'$.surface_generation',?2,'$.transcript',max((record->>'$.transcript'),coalesce(?3,0)),'$.transcript_count',(record->>'$.transcript_count')+coalesce(?3>(record->>'$.transcript'),0)) WHERE rowid=rustx_conversation_row() AND (record->>'$.surface_revision') IS NOT NULL",
            params![seq_to_i64(revision.get())?, seq_to_i64(generation)?, transcript.map(TranscriptCursor::get)],
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("update Surface head: {error}"))
        })?;
    Ok(())
}

/// Resolves the latest canonical occurrence of a provider call alias in its turn.
pub fn canonical_generation_owner(
    transaction: &Transaction<'_>,
    call_id: &ToolCallId,
    attempt_id: &AttemptId,
    turn_id: &TurnId,
) -> Result<Option<MessageId>, ConversationStoreError> {
    super::tools::scoped_call(
        transaction,
        attempt_id,
        call_id,
        i64::MAX as u64,
        i64::MAX as u64,
        Some(turn_id),
    )
    .map(|call| call.map(|(message, _, _)| message))
}

pub fn validate_tool_dependency(
    transaction: &Transaction<'_>,
    call_id: &ToolCallId,
    envelope: &RuntimeEventEnvelope,
    expected: Option<&ToolId>,
    detached: bool,
) -> Result<(), ConversationStoreError> {
    let owner = match (&envelope.attempt_id, &envelope.turn_id) {
        (Some(attempt), Some(turn)) => {
            match canonical_generation_owner(transaction, call_id, attempt, turn)? {
                Some(owner) => canonical_message_tool_id(transaction, &owner, call_id)?,
                None => seeded_surface_tool_id(transaction, call_id)?,
            }
        }
        _ => canonical_surface_tool_id(transaction, call_id)?,
    };
    let dependency = crate::sqlite::journal::runtime_event_dependency_name(&envelope.event);
    match (owner, expected) {
        (Some(tool), Some(expected)) if &tool != expected => {
            Err(ConversationStoreError::PublicationViolation(format!(
                "{dependency} for tool call {call_id} uses tool id {expected}, but the canonical Assistant owner freezes {tool}"
            )))
        }
        (None, _) if !detached => Err(ConversationStoreError::PublicationViolation(format!(
            "{dependency} for tool call {call_id} has no canonical Assistant owner"
        ))),
        _ => Ok(()),
    }
}

fn seeded_surface_tool_id(
    transaction: &Transaction<'_>,
    call_id: &ToolCallId,
) -> Result<Option<ToolId>, ConversationStoreError> {
    let exists = transaction.query_row_cached(
        "SELECT EXISTS(SELECT 1 FROM entries m INDEXED BY entries_tool_owner
         CROSS JOIN json_each(m.record,'$.message.content') b
         WHERE m.conversation_id=rustx_conversation_row() AND m.record->>'$.message.role'='assistant'
         AND NOT coalesce(m.record->>'$.message.aborted',0)
         AND json_extract(b.value,'$.type')='tool_call' AND json_extract(b.value,'$.id')=?1
         AND NOT EXISTS(SELECT 1 FROM conversation_entries WHERE event_message_id=m.message_id AND event_kind='assistant_message_committed'))",
        [call_id.as_str()],
        |row| row.get(0),
    ).map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    if exists {
        canonical_surface_tool_id(transaction, call_id)
    } else {
        Ok(None)
    }
}

pub fn canonical_surface_tool_id(
    transaction: &Transaction<'_>,
    call_id: &ToolCallId,
) -> Result<Option<ToolId>, ConversationStoreError> {
    let (ledger, checkpoint) = head_frontier(transaction, None)?;
    let base = checkpoint
        .as_ref()
        .map_or(0, |checkpoint| checkpoint.candidate.base_frontier.0);
    for item in checkpoint.iter().flat_map(|c| c.candidate.items.iter()) {
        if let rustx_types::context::checkpoint::CheckpointMessage::Original(reference) =
            &item?.message
            && let Some(tool) =
                canonical_message_tool_id(transaction, &reference.message_id, call_id)?
        {
            return Ok(Some(tool));
        }
    }
    let owner: Option<String> = transaction
        .query_row_cached(
            CANONICAL_SURFACE_TOOL_SQL,
            params![call_id.as_str(), base, ledger.ordinal],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    owner
        .map(|owner| canonical_message_tool_id(transaction, &MessageId::new(owner), call_id))
        .transpose()
        .map(Option::flatten)
}

pub const CANONICAL_SURFACE_TOOL_SQL: &str =
    "SELECT m.message_id FROM entries m INDEXED BY entries_tool_owner
     CROSS JOIN json_each(m.record,'$.message.content') b
     WHERE m.conversation_id=rustx_conversation_row() AND m.message_ordinal>?2 AND m.message_ordinal<=?3
     AND m.record->>'$.message.role'='assistant' AND NOT coalesce(m.record->>'$.message.aborted',0)
     AND json_extract(b.value,'$.type')='tool_call' AND json_extract(b.value,'$.id')=?1
     ORDER BY m.message_ordinal LIMIT 1";

fn canonical_message_tool_id(
    transaction: &Transaction<'_>,
    message_id: &MessageId,
    call_id: &ToolCallId,
) -> Result<Option<ToolId>, ConversationStoreError> {
    let message = load_message_tx(transaction, message_id)?;
    Ok(match message {
        MessageBlock::Assistant(assistant) => super::tools::calls(&assistant)
            .find(|(_, call)| call.id == *call_id)
            .map(|(_, call)| call.tool_id.clone()),
        _ => None,
    })
}

pub fn append_message_and_surface(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
) -> Result<Option<TranscriptCursor>, ConversationStoreError> {
    append_message_with_head(
        transaction,
        message,
        None,
        append_head(transaction)?,
        false,
        |entry| entry.insert(transaction, None),
    )
    .map(|(cursor, ())| cursor)
}

pub fn append_message_with_head<T>(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
    adopting: Option<&crate::PendingInboundItem>,
    (head_revision, generation): (SurfaceRevision, u64),
    final_publication: bool,
    insert: impl FnOnce(&PendingMessage<'_>) -> Result<T, ConversationStoreError>,
) -> Result<(Option<TranscriptCursor>, T), ConversationStoreError> {
    if head_revision.get() == 0 {
        ensure_surface_head(transaction)?;
    }
    let id = rustx_conversation::message_id_of(message);
    let revision = head_revision.next();
    let appended = append_message_entry(
        transaction,
        message,
        revision,
        adopting,
        final_publication,
        insert,
    )?;
    advance_identity_frontier(transaction, head_revision, revision, &id)?;
    update_surface_head(transaction, revision, generation, appended.0)?;
    Ok(appended)
}

fn human_activity_max(
    connection: &Connection,
    position: i64,
    time: chrono::DateTime<chrono::Utc>,
) -> Result<(i64, u32), ConversationStoreError> {
    let previous: Option<(i64, u32)> = connection
        .query_row_cached(super::HUMAN_ACTIVITY_SQL, [position], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let current = (time.timestamp(), time.timestamp_subsec_nanos());
    Ok(previous.unwrap_or(current).max(current))
}

#[derive(serde::Serialize)]
struct MessageRecord<'a> {
    id: &'a MessageId,
    message_ordinal: i64,
    surface_revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    inherited_adoption: Option<usize>,
    message: &'a MessageBlock,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_result: Option<&'a super::tools::ExecutionResultReference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    child_report: Option<&'a rustx_types::runtime::subagent::ChildReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code_mode_store: Option<&'a std::collections::BTreeMap<String, serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    producing_request_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw_tool_arguments: Option<&'a std::collections::BTreeMap<u32, String>>,
}

pub struct PendingMessage<'a> {
    pub message: &'a MessageBlock,
    pub ordinal: u64,
    revision: SurfaceRevision,
    pub context: u8,
    pub position: u64,
    pub transcript: Option<TranscriptCursor>,
    tool_result: Option<super::tools::ExecutionResultReference>,
    ordinary_user: bool,
    human_activity_at: Option<chrono::DateTime<chrono::Utc>>,
    activity_max: Option<(i64, u32)>,
    opening_preview: Option<String>,
    ordinary_human: bool,
    title_source_text: Option<String>,
}

impl PendingMessage<'_> {
    pub fn references_tool_result(&self) -> bool {
        self.tool_result.is_some()
    }
    pub fn record(
        &self,
        producing_request_id: Option<&str>,
        raw_tool_arguments: Option<&std::collections::BTreeMap<u32, String>>,
        code_mode_store: Option<&crate::CodeModeStore>,
        inherited_adoption: Option<usize>,
    ) -> Result<String, ConversationStoreError> {
        encode(
            &MessageRecord {
                id: self.message.id(),
                message_ordinal: seq_to_i64(self.ordinal)?,
                surface_revision: self.revision.get(),
                inherited_adoption,
                message: self.message,
                tool_result: self.tool_result.as_ref(),
                child_report: None,
                code_mode_store: code_mode_store.map(|snapshot| &snapshot.values),
                producing_request_id,
                raw_tool_arguments: raw_tool_arguments.filter(|arguments| !arguments.is_empty()),
            },
            "canonical entry",
        )
    }

    pub fn insert(
        &self,
        transaction: &Transaction<'_>,
        inherited_adoption: Option<usize>,
    ) -> Result<(), ConversationStoreError> {
        transaction.execute_cached("INSERT INTO entries(id,context,kind,at,record,ordinary_user,human_activity_at,human_activity_max_seconds,human_activity_max_nanos,opening_preview,native_todo,ordinary_human,title_source_text,todo_publication,transcript_kind,transcript_rank,observation_identity_digest)
             VALUES(?15,?1,'message',CAST(unixepoch('subsec')*1000 AS INTEGER),
                    CASE WHEN ?12 THEN json_remove(?2,'$.message.result') ELSE ?2 END,
                    ?3,?4,?5,?6,?7,?8,?9,?10,?11,?13,
                    CASE WHEN ?13 IS NOT NULL THEN coalesce((SELECT transcript_rank FROM conversation_entries WHERE transcript_kind IS NOT NULL ORDER BY position DESC LIMIT 1),0)+1 END,?14)",
            params![self.context,self.record(None, None, None, inherited_adoption)?,self.ordinary_user,self.human_activity_at.map(|time|time.to_rfc3339()),self.activity_max.map(|value|value.0),self.activity_max.map(|value|value.1),self.opening_preview,observation_state::todo_value(self.message).is_some(),self.ordinary_human,self.title_source_text,rustx_types::tools::todo::is_publication(self.message),self.tool_result.is_some(),self.transcript.map(|_| "message"),crate::sqlite::observation_membership::identity(self.message.id()).as_slice(),self.position],
        ).map_err(|error| map_insert_error(&error, self.message.id()))?;
        Ok(())
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn append_message_entry<T>(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
    revision: SurfaceRevision,
    adopting: Option<&crate::PendingInboundItem>,
    final_publication: bool,
    insert: impl FnOnce(&PendingMessage<'_>) -> Result<T, ConversationStoreError>,
) -> Result<(Option<TranscriptCursor>, T), ConversationStoreError> {
    let id = rustx_conversation::message_id_of(message);
    if pending_message_exists(transaction, &id)?
        && adopting.map(|item| &item.message_id) != Some(&id)
    {
        return Err(ConversationStoreError::DuplicateMessageId(id));
    }
    if ledger_message_exists(transaction, &id)? {
        return Err(ConversationStoreError::DuplicateMessageId(id));
    }
    super::tools::validate_message(transaction, message)?;
    let ordinal = seq_to_i64(revision.get())?;
    let position: u64 = transaction
        .query_row_cached(
            "SELECT coalesce(max(id),0)+1 FROM main.entries",
            [],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("next Ledger position: {error}"))
        })?;
    let (ordinary_user, human_activity_at, opening_preview) = match message {
        MessageBlock::User(user) if user.kind == InboundKind::Message => (
            true,
            matches!(user.source, UserSource::Human)
                .then_some(user.timestamp)
                .flatten(),
            crate::preview::preview_of(user),
        ),
        _ => (false, None, None),
    };
    let ordinary_human = matches!(message, MessageBlock::User(user) if user.kind == InboundKind::Message && user.source == UserSource::Human);
    let title_source_text = if ordinary_human {
        super::first_human::bounded_text(message)
    } else {
        None
    };
    let activity_max = human_activity_at
        .map(|time| human_activity_max(transaction, ordinal, time))
        .transpose()?;
    let tool_result = match message {
        MessageBlock::Tool(tool) => super::tools::completed_result(transaction, tool)?,
        _ => None,
    };
    let context = if matches!(message, MessageBlock::User(user) if matches!(user.kind, InboundKind::Context(_)))
    {
        2
    } else {
        1
    };
    let ordinal = revision.get();
    let transcript_cursor =
        transcript_visible_message(message).then(|| TranscriptCursor::new(position));
    crate::sqlite::content::pages::index_message(transaction, ordinal, message)?;
    let inserted = insert(&PendingMessage {
        message,
        ordinal,
        revision,
        context,
        position,
        transcript: transcript_cursor,
        tool_result,
        ordinary_user,
        human_activity_at,
        activity_max,
        opening_preview,
        ordinary_human,
        title_source_text,
    })?;
    let _ = optional_display_layout(transaction, || {
        observation::index::index_message_capture(
            transaction,
            message,
            Some(ordinal),
            false,
            transcript_cursor,
            adopting.map(observation::index::Adoption::Live),
            !final_publication,
        )
    })?;
    record_pending_change(transaction, message)?;
    Ok((transcript_cursor, inserted))
}

fn record_pending_change(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
) -> Result<(), ConversationStoreError> {
    let change = match message {
        MessageBlock::Assistant(assistant) => i64::try_from(super::tools::calls(assistant).count())
            .map_err(|_| storage("canonical tool call count exceeds integer range"))?,
        MessageBlock::Tool(_) => -1,
        MessageBlock::User(_) => 0,
    };
    if change != 0 {
        transaction
            .execute_cached(
                "UPDATE conversations SET record=json_set(record,'$.open_tools',(record->>'$.open_tools')+?1) WHERE rowid=rustx_conversation_row()",
                [change],
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    }
    Ok(())
}

/// Whether one canonical message is ordinary user-facing transcript content.
///
/// Context messages remain durable model history but are deliberately absent
/// from the normal transcript. Canonical conversation messages,
/// Assistant generations, and Tool results are visible semantic content.
#[must_use]
pub fn transcript_visible_message(message: &MessageBlock) -> bool {
    !matches!(
        message,
        MessageBlock::User(user)
            if matches!(user.kind, InboundKind::Context(_))
    )
}

pub fn load_transcript_reference(
    connection: &Connection,
    reference_kind: &str,
    reference_id: &str,
) -> Result<Option<TranscriptCursor>, ConversationStoreError> {
    let position = match reference_kind {
        "message" => connection.query_row_cached(
            "SELECT position FROM ledger_entries WHERE message_id=?1 AND transcript_kind='message'",
            [reference_id],
            |row| row.get(0),
        ).optional(),
        "inherited_turn" => connection.query_row_cached(
            "SELECT position FROM conversation_entries WHERE transcript_kind='inherited_turn' AND CAST(record->>'$.provenance_id' AS TEXT)=?1",
            [reference_id],
            |row| row.get(0),
        ).optional(),
        _ => {
            let Some(sequence) = crate::sqlite::journal::find_event_sequence(connection, reference_id)? else {
                return Ok(None);
            };
            connection.query_row_cached(
                "SELECT position FROM conversation_entries WHERE wire_sequence=?1 AND transcript_kind=?2",
                params![sequence, reference_kind],
                |row| row.get(0),
            ).optional()
        }
    }.map_err(|error| crate::sqlite::sqlite_error(&error, format!("transcript reference lookup: {error}")))?;
    Ok(position.map(TranscriptCursor::new))
}

pub fn message_exists(
    connection: &Connection,
    message_id: &MessageId,
) -> Result<bool, ConversationStoreError> {
    Ok(pending_message_exists(connection, message_id)?
        || ledger_message_exists(connection, message_id)?)
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! { static BODY_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_body_loads() -> usize {
    BODY_LOADS.with(|count| count.replace(0))
}

/// Both lookups use existing unique Ledger identity and Journal sequence keys.
pub fn load_message(
    connection: &Connection,
    message_id: &MessageId,
) -> Result<MessageBlock, ConversationStoreError> {
    let json: String = connection
        .prepare_cached("SELECT resolved_message_json FROM canonical_messages WHERE message_id=?1")
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("Ledger lookup prepare: {error}"))
        })?
        .query_row([message_id.as_str()], |row| row.get(0))
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("Ledger message lookup: {error}"))
        })?
        .ok_or_else(|| {
            ConversationStoreError::InvalidReference(format!("message {message_id} is unavailable"))
        })?;
    #[cfg(any(test, feature = "test-hooks"))]
    BODY_LOADS.with(|count| count.set(count.get() + 1));
    let message: MessageBlock = decode(&json, "Ledger message")?;
    if rustx_conversation::message_id_of(&message) != *message_id {
        return Err(ConversationStoreError::InvalidReference(format!(
            "Ledger row for {message_id} contains a different message identity"
        )));
    }
    Ok(message)
}

pub fn load_message_tx(
    transaction: &Transaction<'_>,
    message_id: &MessageId,
) -> Result<MessageBlock, ConversationStoreError> {
    load_message(transaction, message_id)
}

pub fn reconstruct_surface(
    connection: &Connection,
    revision: SurfaceRevision,
) -> Result<Vec<MessageId>, ConversationStoreError> {
    Ok(replay_surface_history(connection, revision)?.0)
}

pub fn surface_append_operation(
    message_id: String,
    ledger_message_id: Option<&str>,
) -> Result<SurfaceOp, ConversationStoreError> {
    if ledger_message_id != Some(message_id.as_str()) {
        return Err(ConversationStoreError::InvalidReference(format!(
            "Surface operation references missing or mismatched Ledger message {message_id}"
        )));
    }
    Ok(SurfaceOp::Append {
        message_id: MessageId::new(message_id),
    })
}

pub fn replay_surface_history(
    connection: &Connection,
    revision: SurfaceRevision,
) -> Result<(Vec<MessageId>, Vec<SurfaceOp>), ConversationStoreError> {
    let history = load_surface_history(connection, revision)?;
    let active = history
        .iter()
        .map(|entry| entry.introduces().clone())
        .collect();
    Ok((active, history))
}

/// Reconstructs the logical append history from canonical entry positions.
pub fn load_surface_history(
    connection: &Connection,
    revision: SurfaceRevision,
) -> Result<Vec<SurfaceOp>, ConversationStoreError> {
    let (Some(head_revision), _) = surface_and_ledger(connection, None)? else {
        if revision == SurfaceRevision::INITIAL {
            return Ok(Vec::new());
        }
        return Err(ConversationStoreError::InvalidReference(format!(
            "Surface revision {revision} has no durable head"
        )));
    };
    let head_revision = SurfaceRevision::new(nonnegative(head_revision, "Surface revision")?);
    if revision > head_revision {
        return Err(ConversationStoreError::InvalidReference(format!(
            "Surface revision {revision} is newer than head {head_revision}"
        )));
    }
    let mut statement = connection
        .prepare_cached(
            "SELECT surface_revision, message_id, CASE WHEN surface_revision=message_ordinal THEN json_extract(message_json,'$.id') END
             FROM ledger_entries WHERE wire_conversation_id=rustx_conversation()
             AND surface_revision<=?1 ORDER BY surface_revision",
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("read Surface history: {error}"))
        })?;
    let rows = statement
        .query_map([seq_to_i64(revision.get())?], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("read Surface history query: {error}"))
        })?;
    let mut history = Vec::new();
    for row in rows {
        let (position, message_id, ledger_message_id) = row.map_err(|error| {
            ConversationStoreError::InvalidReference(format!("invalid Surface entry: {error}"))
        })?;
        if position != history.len() as u64 + 1 {
            return Err(ConversationStoreError::InvalidReference(
                "Surface entry positions are not contiguous from revision 1".to_owned(),
            ));
        }
        history.push(surface_append_operation(
            message_id,
            ledger_message_id.as_deref(),
        )?);
    }
    if history.len() as u64 != revision.get() {
        return Err(ConversationStoreError::InvalidReference(format!(
            "Surface revision {revision} has a non-contiguous entry history"
        )));
    }
    Ok(history)
}

pub fn validate_canonical_frontier(
    connection: &Connection,
    frontier: rustx_types::context::resources::LedgerFrontier,
) -> Result<(), ConversationStoreError> {
    if frontier.0 == 0 {
        return Ok(());
    }
    let reaches_frontier: bool = connection
        .query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM ledger_entries WHERE message_ordinal>=?1)",
            [seq_to_i64(frontier.0)?],
            |row| row.get(0),
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, "check canonical frontier"))?;
    if !reaches_frontier {
        return Err(ConversationStoreError::InvalidReference(
            "snapshot canonical frontier is beyond durable history".into(),
        ));
    }
    Ok(())
}

pub fn ledger_message_exists(
    connection: &Connection,
    message_id: &MessageId,
) -> Result<bool, ConversationStoreError> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM ledger_entries WHERE message_id=?1)")
        .and_then(|mut statement| statement.query_row([message_id.as_str()], |row| row.get(0)))
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("event Ledger reference: {error}"))
        })
}

//! Message Ledger and Surface appends and replay inside the caller's transaction.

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
    let (has_revision, has_generation): (bool, bool) = transaction
        .query_row_cached(
            "SELECT surface_revision IS NOT NULL,surface_compaction_generation IS NOT NULL FROM rustx_store WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|e| storage(e.to_string()))?;
    if has_revision != has_generation {
        return Err(ConversationStoreError::InvalidReference(
            "canonical frontier metadata is incomplete".into(),
        ));
    }
    if has_revision {
        return Ok(());
    }
    let ledger: i64 = transaction
        .query_row_cached(
            "SELECT coalesce(max(message_ordinal),0) FROM entries WHERE message_ordinal IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|e| storage(e.to_string()))?;
    if ledger != 0 {
        return Err(ConversationStoreError::InvalidReference(
            "canonical frontier metadata missing".into(),
        ));
    }
    transaction
        .execute(
            "UPDATE rustx_store SET surface_revision=0,surface_compaction_generation=0 WHERE id=1",
            [],
        )
        .map_err(|e| storage(e.to_string()))?;
    Ok(())
}

pub fn read_surface_head(
    connection: &Connection,
) -> Result<Option<(i64, i64)>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT surface_revision,surface_compaction_generation FROM rustx_store WHERE id=1 AND (surface_revision IS NOT NULL OR surface_compaction_generation IS NOT NULL)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("load Surface head: {error}"))
        })
}

pub fn head_frontier(
    connection: &Connection,
) -> Result<(i64, Option<crate::projection::ProjectionCheckpoint>), ConversationStoreError> {
    let ledger: i64 = connection
        .query_row_cached(
            "SELECT coalesce(max(message_ordinal),0) FROM entries WHERE message_ordinal IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|e| storage(e.to_string()))?;
    let revision: Option<i64> = connection
        .query_row_cached(
            "SELECT surface_revision,surface_compaction_generation FROM rustx_store WHERE id=1 AND (surface_revision IS NOT NULL OR surface_compaction_generation IS NOT NULL)",
            [],
            |row| {
                let _: i64 = row.get(1)?;
                row.get(0)
            },
        )
        .optional()
        .map_err(|e| storage(e.to_string()))?;
    if revision.is_none_or(|revision| revision != ledger) && ledger != 0 {
        return Err(ConversationStoreError::InvalidReference(
            "canonical frontier metadata is missing or inconsistent".into(),
        ));
    }
    let checkpoint = projection::head(connection)?;
    let base = checkpoint
        .as_ref()
        .map_or(0, |checkpoint| checkpoint.candidate.base_frontier.0);
    if base > nonnegative(ledger, "canonical frontier")? {
        return Err(ConversationStoreError::InvalidReference(
            "checkpoint base exceeds canonical frontier".into(),
        ));
    }
    Ok((ledger, checkpoint))
}

pub fn load_head(
    connection: &Connection,
) -> Result<DurableConversationHead, ConversationStoreError> {
    let (ledger, checkpoint) = head_frontier(connection)?;
    materialize_head(connection, ledger, checkpoint)
}

pub const CANONICAL_SUFFIX_IDS: &str = "SELECT CASE WHEN octet_length(message_id)<=4096 THEN message_id END FROM entries WHERE message_ordinal>?1 AND message_ordinal<=?2 ORDER BY message_ordinal LIMIT 8193";

pub fn materialize_head(
    connection: &Connection,
    ledger: i64,
    checkpoint: Option<crate::projection::ProjectionCheckpoint>,
) -> Result<DurableConversationHead, ConversationStoreError> {
    use rustx_types::context::checkpoint::CheckpointMessage;
    #[cfg(any(test, feature = "test-hooks"))]
    HEAD_MATERIALIZATIONS.with(|count| count.set(count.get() + 1));
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    let base = checkpoint
        .as_ref()
        .map_or(0, |checkpoint| checkpoint.candidate.base_frontier.0);
    if let Some(checkpoint) = &checkpoint {
        for item in &checkpoint.candidate.items {
            if let CheckpointMessage::Original(reference) = &item.message {
                if !ledger_message_exists(connection, &reference.message_id)? {
                    return Err(ConversationStoreError::InvalidReference(
                        "missing checkpoint Original dependency".into(),
                    ));
                }
                if seen.insert(reference.message_id.clone()) {
                    ids.push(reference.message_id.clone());
                }
            }
        }
    }
    let mut statement = connection
        .prepare_cached(CANONICAL_SUFFIX_IDS)
        .map_err(|e| storage(e.to_string()))?;
    let rows = statement
        .query_map(params![seq_to_i64(base)?, ledger], |row| {
            row.get::<_, Option<String>>(0)
        })
        .map_err(|e| storage(e.to_string()))?;
    for row in rows {
        if ids.len() >= 8192 {
            return Err(crate::context_resources::bound(
                "canonical working set exceeds bounded projection size",
            ));
        }
        let id = MessageId::new(row.map_err(|e| storage(e.to_string()))?.ok_or_else(|| {
            crate::context_resources::bound("canonical identity record exceeds bound")
        })?);
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    Ok(DurableConversationHead {
        revision: SurfaceRevision::new(nonnegative(ledger, "canonical frontier")?),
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
    let (ledger, checkpoint) = head_frontier(connection)?;
    if checkpoint.is_some() {
        // Original dependencies, duplicate suppression and suffix bounds retain
        // exactly the same checkpoint validation as full historical readers.
        let head = materialize_head(connection, ledger, checkpoint)?;
        return Ok((head.revision, head.compaction_generation));
    }
    let count = validate_append_identities(connection, ledger, false)?;
    record_identity_frontier(connection, ledger, count)?;
    Ok((
        SurfaceRevision::new(nonnegative(ledger, "canonical frontier")?),
        0,
    ))
}

/// Read-only validation of the same head an append would use.
pub fn validate_head(connection: &Connection) -> Result<(), ConversationStoreError> {
    let (ledger, checkpoint) = head_frontier(connection)?;
    if checkpoint.is_some() {
        materialize_head(connection, ledger, checkpoint)?;
    } else {
        validate_append_identities(connection, ledger, false)?;
    }
    Ok(())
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
            "UPDATE rustx_store SET canonical_identity_through=?1,canonical_identity_count=?2 WHERE id=1 AND (canonical_identity_through!=?1 OR canonical_identity_count!=?2)",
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
pub fn validate_append_identities(
    connection: &Connection,
    ledger: i64,
    from_start: bool,
) -> Result<usize, ConversationStoreError> {
    let (through, validated): (i64, i64) = if from_start {
        (0, 0)
    } else {
        connection
        .query_row_cached(
            "SELECT canonical_identity_through,canonical_identity_count FROM rustx_store WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|e| storage(e.to_string()))?
    };
    if through > ledger || (through > 0 && !ledger_position_exists(connection, through)?) {
        return Err(ConversationStoreError::InvalidReference(
            "canonical identity frontier disagrees with the Ledger".into(),
        ));
    }
    let mut count =
        usize::try_from(validated).map_err(|_| storage("negative canonical identity count"))?;
    if count > 8192 {
        return Err(crate::context_resources::bound(
            "canonical working set exceeds bounded projection size",
        ));
    }
    let mut statement = connection
        .prepare_cached(CANONICAL_SUFFIX_IDS)
        .map_err(|e| storage(e.to_string()))?;
    let mut rows = statement
        .query(params![through, ledger])
        .map_err(|e| storage(e.to_string()))?;
    while let Some(row) = rows.next().map_err(|e| storage(e.to_string()))? {
        if count >= 8192 {
            return Err(crate::context_resources::bound(
                "canonical working set exceeds bounded projection size",
            ));
        }
        let value = row.get_ref(0).map_err(|e| storage(e.to_string()))?;
        if value == rusqlite::types::ValueRef::Null {
            return Err(crate::context_resources::bound(
                "canonical identity record exceeds bound",
            ));
        }
        value.as_str().map_err(|e| storage(e.to_string()))?;
        count += 1;
    }
    Ok(count)
}

fn ledger_position_exists(
    connection: &Connection,
    position: i64,
) -> Result<bool, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM entries WHERE message_ordinal=?1)",
            [position],
            |row| row.get(0),
        )
        .map_err(|e| storage(e.to_string()))
}

/// Advances the durable identity frontier over one appended identity that
/// directly follows it. An identity over the bound is never covered, so the
/// next validation reaches it and rejects the head as before.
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
            "UPDATE rustx_store SET canonical_identity_through=?2,canonical_identity_count=canonical_identity_count+1 WHERE id=1 AND canonical_identity_through=?1",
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
) -> Result<(), ConversationStoreError> {
    transaction
        .execute_cached(
            "UPDATE rustx_store SET surface_revision=?1,surface_compaction_generation=?2 WHERE id=1 AND surface_revision IS NOT NULL",
            params![seq_to_i64(revision.get())?, seq_to_i64(generation)?],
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
        "SELECT EXISTS(SELECT 1 FROM entries m
         CROSS JOIN json_each(m.message_json,'$.content') b
         WHERE json_extract(m.message_json,'$.role')='assistant'
         AND NOT coalesce(json_extract(m.message_json,'$.aborted'),0)
         AND json_extract(b.value,'$.type')='tool_call' AND json_extract(b.value,'$.id')=?1
         AND NOT EXISTS(SELECT 1 FROM entries WHERE event_message_id=m.message_id AND event_kind='assistant_message_committed'))",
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
    let (ledger, checkpoint) = crate::sqlite::canonical::ledger::head_frontier(transaction)?;
    let base = checkpoint
        .as_ref()
        .map_or(0, |checkpoint| checkpoint.candidate.base_frontier.0);
    // A checkpoint's Original order precedes the appended suffix. Only probe
    // its explicitly selected identities; never materialize the suffix.
    let originals = checkpoint
        .iter()
        .flat_map(|checkpoint| &checkpoint.candidate.items)
        .filter_map(|item| {
            if let rustx_types::context::checkpoint::CheckpointMessage::Original(reference) =
                &item.message
            {
                Some(&reference.message_id)
            } else {
                None
            }
        });
    for message_id in originals {
        if let Some(tool) = canonical_message_tool_id(transaction, message_id, call_id)? {
            return Ok(Some(tool));
        }
    }
    let owner: Option<String> = transaction
        .query_row_cached(
            CANONICAL_SURFACE_TOOL_SQL,
            params![call_id.as_str(), base, ledger],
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
    "SELECT m.message_id FROM entries m CROSS JOIN json_each(m.message_json,'$.content') b
     WHERE m.message_ordinal>?2 AND m.message_ordinal<=?3 AND json_extract(m.message_json,'$.role')='assistant'
     AND NOT coalesce(json_extract(m.message_json,'$.aborted'),0)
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
        |entry| entry.insert(transaction),
    )
    .map(|(cursor, ())| cursor)
}

/// Appends a destination-owned immutable canonical fact during lineage bootstrap.
/// Typed projections and historical activations are installed independently in
/// the same bootstrap transaction, without replaying source execution events.
pub fn append_seeded_ledger_message(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
    revision: SurfaceRevision,
) -> Result<(), ConversationStoreError> {
    append_message_entry(transaction, message, revision, None, false, |entry| {
        entry.insert(transaction)
    })
    .map(|_| ())
}

pub fn append_message_with_head<T>(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
    allowed_pending_message_id: Option<&MessageId>,
    (head_revision, generation): (SurfaceRevision, u64),
    final_publication: bool,
    insert: impl FnOnce(&PendingMessage<'_>) -> Result<T, ConversationStoreError>,
) -> Result<(Option<TranscriptCursor>, T), ConversationStoreError> {
    let id = rustx_conversation::message_id_of(message);
    let revision = head_revision.next();
    let appended = append_message_entry(
        transaction,
        message,
        revision,
        allowed_pending_message_id,
        final_publication,
        insert,
    )?;
    advance_identity_frontier(transaction, head_revision, revision, &id)?;
    update_surface_head(transaction, revision, generation)?;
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
    message: &'a MessageBlock,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_result: Option<&'a super::tools::ExecutionResultReference>,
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
    ) -> Result<String, ConversationStoreError> {
        encode(
            &MessageRecord {
                id: self.message.id(),
                message_ordinal: seq_to_i64(self.ordinal)?,
                surface_revision: self.revision.get(),
                message: self.message,
                tool_result: self.tool_result.as_ref(),
                producing_request_id,
                raw_tool_arguments: raw_tool_arguments.filter(|arguments| !arguments.is_empty()),
            },
            "canonical entry",
        )
    }

    pub fn insert(&self, transaction: &Transaction<'_>) -> Result<(), ConversationStoreError> {
        transaction.execute_cached("INSERT INTO entries(conversation_id,position,context,kind,at,record,ordinary_user,human_activity_at,human_activity_max_seconds,human_activity_max_nanos,opening_preview,native_todo,ordinary_human,title_source_text,todo_publication,native_transcript,observation_identity_digest)
             SELECT s.conversation_id,
                    (SELECT coalesce(max(position),0)+1 FROM entries),
                    ?1,'message',CAST(unixepoch('subsec')*1000 AS INTEGER),
                    CASE WHEN ?12 THEN json_remove(?2,'$.message.result') ELSE ?2 END,
                    ?3,?4,?5,?6,?7,?8,?9,?10,?11,?13,?14
             FROM rustx_store s WHERE s.id=1",
            params![self.context,self.record(None, None)?,self.ordinary_user,self.human_activity_at.map(|time|time.to_rfc3339()),self.activity_max.map(|value|value.0),self.activity_max.map(|value|value.1),self.opening_preview,observation_state::todo_value(self.message).is_some(),self.ordinary_human,self.title_source_text,rustx_types::tools::todo::is_publication(self.message),self.tool_result.is_some(),self.transcript.map(TranscriptCursor::get),crate::sqlite::observation_membership::identity(self.message.id()).as_slice()],
        ).map_err(|error| map_insert_error(&error, self.message.id()))?;
        Ok(())
    }
}

#[allow(clippy::too_many_lines)]
fn append_message_entry<T>(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
    revision: SurfaceRevision,
    allowed_pending_message_id: Option<&MessageId>,
    final_publication: bool,
    insert: impl FnOnce(&PendingMessage<'_>) -> Result<T, ConversationStoreError>,
) -> Result<(Option<TranscriptCursor>, T), ConversationStoreError> {
    let id = rustx_conversation::message_id_of(message);
    if pending_message_exists(transaction, &id)? && allowed_pending_message_id != Some(&id) {
        return Err(ConversationStoreError::DuplicateMessageId(id));
    }
    if ledger_message_exists(transaction, &id)? {
        return Err(ConversationStoreError::DuplicateMessageId(id));
    }
    super::tools::validate_message(transaction, message)?;
    let position: i64 = transaction
        .query_row_cached(
            "SELECT COALESCE(MAX(message_ordinal),0)+1 FROM entries WHERE message_ordinal IS NOT NULL",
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
        .map(|time| human_activity_max(transaction, position, time))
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
    let prior_cursor = if final_publication {
        Ok(None)
    } else {
        match load_transcript_reference(transaction, "message", id.as_str()) {
            Err(error @ ConversationStoreError::OperationCancelled) => return Err(error),
            result => result,
        }
    };
    let ordinal = nonnegative(position, "header ledger position")?;
    let transcript_cursor = transcript_visible_message(message)
        .then(|| insert_transcript_reference(transaction, "message", id.as_str()))
        .transpose()?;
    let inserted = insert(&PendingMessage {
        message,
        ordinal,
        revision,
        context,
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
        let cursor = if final_publication {
            transcript_cursor
        } else {
            prior_cursor?
        };
        observation::index::index_message_capture(
            transaction,
            message,
            Some(ordinal),
            false,
            cursor,
        )
    })?;
    if !final_publication && let Some(cursor) = transcript_cursor {
        patch_message_transcript(transaction, &id, cursor)?;
    }
    record_pending_change(transaction, message)?;
    Ok((transcript_cursor, inserted))
}

/// Keep the zero-pending check on the existing root page. Recovery only reads
/// canonical proposal bodies when there is at least one unresolved call.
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
                "UPDATE rustx_store SET unsettled_tool_calls=unsettled_tool_calls+?1 WHERE id=1",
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

/// Appends one low-frequency transcript reference, or verifies the existing
/// reference when an accepted Pending Inbound message is adopted into the
/// Ledger. No message, audit, or event body is stored here.
pub fn append_transcript_reference(
    transaction: &Connection,
    reference_kind: &str,
    reference_id: &str,
) -> Result<TranscriptCursor, ConversationStoreError> {
    let cursor = insert_transcript_reference(transaction, reference_kind, reference_id)?;
    if reference_kind == "message" {
        transaction
            .execute_cached(
                "UPDATE entries SET native_transcript=?1 WHERE message_id=?2",
                params![cursor.get(), reference_id],
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    }
    Ok(cursor)
}

fn insert_transcript_reference(
    transaction: &Connection,
    reference_kind: &str,
    reference_id: &str,
) -> Result<TranscriptCursor, ConversationStoreError> {
    let existing: Option<i64> = transaction
        .query_row_cached(
            "SELECT position FROM transcript_entries
             WHERE native_reference_kind=?1 AND native_reference_id=?2",
            params![reference_kind, reference_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("transcript reference probe: {error}"))
        })?;
    if let Some(position) = existing {
        return Ok(TranscriptCursor::new(
            u64::try_from(position).map_err(|_| storage("negative transcript position"))?,
        ));
    }
    let current: i64 = transaction
        .query_row_cached(
            "SELECT next_transcript_position FROM rustx_store WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("read transcript position: {error}"))
        })?;
    let position = current
        .checked_add(1)
        .ok_or_else(|| storage("transcript position exhausted"))?;
    transaction
        .execute_cached(
            "INSERT INTO transcript_entries(position,native_reference_kind,native_reference_id) VALUES(?1,?2,?3)",
            params![position, reference_kind, reference_id],
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(
                &error,
                format!("insert transcript reference: {error}"),
            )
        })?;
    transaction . execute_cached ( "UPDATE rustx_store SET next_transcript_position=?1,retained_transcript_count=retained_transcript_count+1 WHERE id=1" , [ position ] , ) . map_err ( | error | crate::sqlite::sqlite_error(&error, format ! ( "update transcript position: {error}" ) ) ) ? ;
    Ok(TranscriptCursor::new(
        u64::try_from(position).map_err(|_| storage("negative transcript position"))?,
    ))
}

pub fn load_transcript_reference(
    transaction: &Connection,
    reference_kind: &str,
    reference_id: &str,
) -> Result<Option<TranscriptCursor>, ConversationStoreError> {
    transaction
        .query_row_cached(
            "SELECT position FROM transcript_entries
             WHERE native_reference_kind=?1 AND native_reference_id=?2",
            params![reference_kind, reference_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("transcript reference lookup: {error}"))
        })?
        .map(|position| {
            u64::try_from(position)
                .map(TranscriptCursor::new)
                .map_err(|_| storage("negative transcript position"))
        })
        .transpose()
}

pub fn patch_message_transcript(
    connection: &Connection,
    id: &MessageId,
    cursor: TranscriptCursor,
) -> Result<(), ConversationStoreError> {
    // Preserve the separate, optional post-admission JSON patch and its failure
    // boundary. It must not rerun typed admission or roll back native authority.
    let _ = optional_display_layout(connection, || {
        connection.execute_cached(
            "UPDATE transcript_entries SET header_json=CAST(json_set(header_json,'$.transcript_cursor',?1) AS BLOB) WHERE reference_kind='message' AND reference_id=?2",
            params![cursor.get(), id.as_str()],
        ).map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        Ok(())
    })?;
    Ok(())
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
    let Some((head_revision, _)) = read_surface_head(connection)? else {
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
             FROM entries WHERE conversation_id=(SELECT conversation_id FROM rustx_store WHERE id=1)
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
    let head: i64 = connection
        .query_row_cached(
            "SELECT coalesce(max(message_ordinal),0) FROM entries WHERE message_ordinal IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|e| storage(e.to_string()))?;
    if frontier.0 > nonnegative(head, "canonical frontier")? {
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
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM entries WHERE message_id=?1)")
        .and_then(|mut statement| statement.query_row([message_id.as_str()], |row| row.get(0)))
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("event Ledger reference: {error}"))
        })
}

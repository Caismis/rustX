//! Message Ledger and Surface appends and replay inside the caller's transaction.

use crate::sqlite::inbox::pending_message_exists;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{
    content, decode, encode, map_insert_error, nonnegative, observation, observation_state,
    observation_tools, observation_trace, optional_display_layout, projection, seq_to_i64, storage,
};
use crate::{ConversationStoreError, DurableConversationHead, TranscriptCursor};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, Transaction, params};
use rustx_conversation::{SurfaceOp, SurfaceRevision};
use rustx_types::events::types::RuntimeEventEnvelope;
use rustx_types::message::types::{AssistantContentBlock, InboundKind, MessageBlock, UserSource};
use rustx_types::runtime::identity::{
    AttemptId, ConversationId, MessageId, ToolCallId, ToolId, TurnId,
};
use std::collections::{BTreeMap, BTreeSet};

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
            "SELECT coalesce(max(position),0) FROM message_ledger",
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
            "SELECT coalesce(max(position),0) FROM message_ledger",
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

pub const CANONICAL_SUFFIX_IDS: &str = "SELECT CASE WHEN octet_length(message_id)<=4096 THEN message_id END FROM message_ledger WHERE position>?1 AND position<=?2 ORDER BY position LIMIT 8193";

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
            "SELECT EXISTS(SELECT 1 FROM message_ledger WHERE position=?1)",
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

/// Resolves an approved call from the canonical Assistant commit that owns it.
pub fn canonical_generation_owner(
    transaction: &Transaction<'_>,
    call_id: &ToolCallId,
    attempt_id: &AttemptId,
    turn_id: &TurnId,
) -> Result<Option<MessageId>, ConversationStoreError> {
    let mut statement = transaction
        .prepare_cached(
            "SELECT t.assistant_message_id FROM canonical_tool_calls t
         JOIN events e ON e.sequence=t.commit_sequence
         WHERE t.attempt_id=?1 AND t.call_id=?2 AND e.turn_id=?3 LIMIT 2",
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    let owners = statement
        .query_map(
            params![attempt_id.as_str(), call_id.as_str(), turn_id.as_str()],
            |row| row.get::<_, String>(0),
        )
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    match owners.as_slice() {
        [] => Ok(None),
        [owner] => Ok(Some(MessageId::new(owner.clone()))),
        _ => Err(ConversationStoreError::PublicationViolation(format!(
            "tool call {call_id} has ambiguous canonical ownership in attempt {attempt_id} turn {turn_id}"
        ))),
    }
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
        "SELECT EXISTS(SELECT 1 FROM canonical_tool_calls WHERE call_id=?1 AND commit_sequence IS NULL)",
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
    let mut selected = None;
    for message_id in originals {
        let (exists, owns): (bool, bool) = transaction.query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM message_ledger WHERE message_id=?1),EXISTS(SELECT 1 FROM canonical_tool_calls WHERE assistant_message_id=?1 AND call_id=?2)",
            params![message_id.as_str(),call_id.as_str()], |row|Ok((row.get(0)?,row.get(1)?)),
        ).map_err(|error| crate::sqlite::sqlite_error(&error,error.to_string()))?;
        if !exists {
            return Err(ConversationStoreError::InvalidReference(
                "missing checkpoint Original dependency".into(),
            ));
        }
        if owns && selected.is_none() {
            selected = Some(message_id);
        }
    }
    if let Some(owner) = selected {
        return canonical_message_tool_id(transaction, owner, call_id);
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
    "SELECT c.assistant_message_id FROM canonical_tool_calls c INDEXED BY canonical_tool_calls_call_ledger_idx
     JOIN message_ledger m ON m.position=c.assistant_ledger_position AND m.message_id=c.assistant_message_id
     WHERE c.call_id=?1 AND c.assistant_ledger_position>?2 AND c.assistant_ledger_position<=?3
     ORDER BY c.assistant_ledger_position,c.block_index LIMIT 1";

fn canonical_message_tool_id(
    transaction: &Transaction<'_>,
    message_id: &MessageId,
    call_id: &ToolCallId,
) -> Result<Option<ToolId>, ConversationStoreError> {
    let message = load_message_tx(transaction, message_id)?;
    let MessageBlock::Assistant(assistant) = message else {
        return Err(storage("canonical tool owner is not an Assistant"));
    };
    if let Some(tool_id) = assistant.content.iter().find_map(|block| match block {
        AssistantContentBlock::ToolCall(call) if call.id == *call_id => Some(call.tool_id.clone()),
        _ => None,
    }) {
        return Ok(Some(tool_id));
    }
    Err(storage("canonical tool index disagrees with its Assistant"))
}

/// Validates explicit canonical ownership; this index contains no independent
/// relationship evidence. Both ordinary commits and lineage seeds derive it from
/// the canonical Tool message itself, atomically with its Ledger append.
pub fn associate_canonical_tool_result(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
) -> Result<(), ConversationStoreError> {
    let MessageBlock::Tool(tool) = message else {
        return Ok(());
    };
    let owner = &tool.occurrence;
    let association: Option<(String, String, Option<String>)> = transaction
        .query_row_cached(
            "SELECT call_id,tool_id,result_message_id FROM canonical_tool_calls
         WHERE assistant_message_id=?1 AND block_index=?2",
            params![owner.assistant_message_id.as_str(), owner.block_index.get()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("canonical Tool occurrence: {error}"))
        })?;
    let Some((call_id, tool_id, previous)) = association else {
        return Err(ConversationStoreError::InvalidReference(
            "Tool result occurrence does not name a canonical ToolCall block".into(),
        ));
    };
    if call_id != tool.tool_call_id.as_str() || tool_id != tool.tool_id.as_str() {
        return Err(ConversationStoreError::InvalidReference(
            "Tool result correlation differs from its canonical occurrence".into(),
        ));
    }
    if previous.is_some() {
        return Err(ConversationStoreError::InvalidReference(
            "canonical Tool occurrence already has a result".into(),
        ));
    }
    transaction.execute_cached("UPDATE canonical_tool_calls SET result_message_id=?1,result_ledger_position=(SELECT position FROM message_ledger WHERE message_id=?1) WHERE assistant_message_id=?2 AND block_index=?3", params![tool.id.as_str(), owner.assistant_message_id.as_str(), owner.block_index.get()])
        .map_err(|error| crate::sqlite::sqlite_error(&error,format!("canonical Tool result index: {error}")))?;
    Ok(())
}

pub fn append_message_and_surface(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
) -> Result<Option<TranscriptCursor>, ConversationStoreError> {
    append_message_with_head(transaction, message, None, append_head(transaction)?, None)
}

/// Appends a destination-owned immutable canonical fact during lineage bootstrap.
/// Typed projections and historical activations are installed independently in
/// the same bootstrap transaction, without replaying source execution events.
pub fn append_seeded_ledger_message(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
) -> Result<(), ConversationStoreError> {
    append_message_ledger(transaction, message, None).map(|_| ())
}

pub fn append_message_with_head(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
    allowed_pending_message_id: Option<&MessageId>,
    (head_revision, generation): (SurfaceRevision, u64),
    publication_header: Option<&mut Option<observation::PublicationHeader>>,
) -> Result<Option<TranscriptCursor>, ConversationStoreError> {
    let id = rustx_conversation::message_id_of(message);
    let transcript_cursor = append_message_ledger_with_capture(
        transaction,
        message,
        allowed_pending_message_id,
        publication_header,
    )?;
    let revision = head_revision.next();
    advance_identity_frontier(transaction, head_revision, revision, &id)?;
    append_surface_op(
        transaction,
        revision,
        generation,
        &SurfaceOp::Append { message_id: id },
    )?;
    update_surface_head(transaction, revision, generation)?;
    Ok(transcript_cursor)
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

#[allow(clippy::too_many_lines)] // Identity, canonical append, and observation capture share one transaction.
fn append_message_ledger_with_capture(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
    allowed_pending_message_id: Option<&MessageId>,
    publication_header: Option<&mut Option<observation::PublicationHeader>>,
) -> Result<Option<TranscriptCursor>, ConversationStoreError> {
    let id = rustx_conversation::message_id_of(message);
    if pending_message_exists(transaction, &id)? && allowed_pending_message_id != Some(&id) {
        return Err(ConversationStoreError::DuplicateMessageId(id));
    }
    if ledger_message_exists(transaction, &id)? {
        return Err(ConversationStoreError::DuplicateMessageId(id));
    }
    let position: i64 = transaction
        .query_row_cached(
            "SELECT COALESCE(MAX(position),0)+1 FROM message_ledger",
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
    transaction
        .execute_cached(
            "INSERT INTO message_ledger(position,message_id,message_json,ordinary_user,human_activity_at,human_activity_max_seconds,human_activity_max_nanos,opening_preview,native_todo,ordinary_human,title_source_text,todo_publication) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![position, id.as_str(), encode(message, "canonical message")?,ordinary_user,human_activity_at.map(|time|time.to_rfc3339()),activity_max.map(|value|value.0),activity_max.map(|value|value.1),opening_preview,observation_state::todo_value(message).is_some(),ordinary_human,title_source_text,rustx_types::tools::todo::is_publication(message)],
        )
        .map_err(|error| map_insert_error(&error, &id))?;
    // The physical carrier is allocated first, but descriptor admission must
    // still see the cursor that existed before this append, as it did before
    // co-location. Admitting the new cursor early can discard an inline body.
    let prior_cursor = match load_transcript_reference(transaction, "message", id.as_str()) {
        Err(error @ ConversationStoreError::OperationCancelled) => return Err(error),
        result => result,
    };
    let transcript_cursor = transcript_visible_message(message)
        .then(|| append_transcript_reference(transaction, "message", id.as_str()))
        .transpose()?;
    let retain_publication = publication_header.is_some();
    let captured = optional_display_layout(transaction, || {
        content::index_message(transaction, message)?;
        let position = nonnegative(position, "header ledger position")?;
        observation::index::index_message_capture(
            transaction,
            message,
            Some(position),
            retain_publication,
            prior_cursor?,
        )
    })?;
    if let Some(publication_header) = publication_header {
        // A proof escapes only after the whole original optional domain commits.
        *publication_header = captured.flatten();
    }
    if let MessageBlock::Assistant(assistant) = message {
        let mut tool_ordinal = 0_u64;
        for (index, block) in assistant.content.iter().enumerate() {
            if let AssistantContentBlock::ToolCall(call) = block {
                let block_index =
                    u32::try_from(index).map_err(|_| storage("Tool block index overflow"))?;
                transaction
                    .execute_cached(
                        "INSERT INTO canonical_tool_calls(assistant_message_id,block_index,call_id,tool_id,observation_ledger,observation_call_id,observation_tool_id,observation_tool_ordinal,observation_name,assistant_ledger_position)
                         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?5)",
                        params![assistant.id.as_str(), block_index, call.id.as_str(), call.tool_id.as_str(),position,(call.id.as_str().len()<=256).then_some(call.id.as_str()),(call.tool_id.as_str().len()<=256).then_some(call.tool_id.as_str()),tool_ordinal, observation_tools::name_preview(&call.name)],
                    )
                    .map_err(|error| crate::sqlite::sqlite_error(&error,format!("canonical Tool occurrence: {error}")))?;
                tool_ordinal = tool_ordinal
                    .checked_add(1)
                    .ok_or_else(|| storage("Tool ordinal overflow"))?;
            }
        }
    }
    associate_canonical_tool_result(transaction, message)?;
    let _ = optional_display_layout(transaction, || {
        let conversation: String = transaction
            .query_row_cached(
                "SELECT conversation_id FROM rustx_store WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        let conversation = ConversationId::parse(conversation).map_err(storage)?;
        let position = nonnegative(position, "native Trace C position")?;
        observation_trace::index_proposals(transaction, &conversation, position, message)?;
        observation_trace::index_canonical(transaction, &conversation, position, message)
    })?;
    if let Some(cursor) = transcript_cursor {
        patch_message_transcript(transaction, &id, cursor)?;
    }
    Ok(transcript_cursor)
}

pub fn append_message_ledger(
    transaction: &Transaction<'_>,
    message: &MessageBlock,
    allowed_pending_message_id: Option<&MessageId>,
) -> Result<Option<TranscriptCursor>, ConversationStoreError> {
    append_message_ledger_with_capture(transaction, message, allowed_pending_message_id, None)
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
    transaction: &Transaction<'_>,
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
        if reference_kind == "message" {
            transaction
                .execute_cached(
                    "UPDATE message_ledger SET native_transcript=?1 WHERE message_id=?2",
                    params![position, reference_id],
                )
                .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
        }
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
    if reference_kind == "message" {
        transaction
            .execute_cached(
                "UPDATE message_ledger SET native_transcript=?1 WHERE message_id=?2",
                params![position, reference_id],
            )
            .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
    }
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

pub fn append_surface_op(
    transaction: &Transaction<'_>,
    revision: SurfaceRevision,
    generation: u64,
    operation: &SurfaceOp,
) -> Result<(), ConversationStoreError> {
    let SurfaceOp::Append { message_id } = operation;
    let inserted=transaction
        .execute_cached(
            "INSERT INTO surface_ops(revision,compaction_generation,ledger_position,message_id) SELECT ?1,?2,position,?3 FROM message_ledger WHERE message_id=?3",
            params![
                seq_to_i64(revision.get())?,
                seq_to_i64(generation)?,
                message_id.as_str()
            ],
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(
                &error,
                format!("append Surface operation: {error}"),
            )
        })?;
    if inserted != 1 {
        return Err(ConversationStoreError::InvalidReference(
            "Surface append requires a canonical Ledger position".into(),
        ));
    }
    transaction
        .execute_cached(
            "UPDATE message_ledger SET first_append_revision=COALESCE(first_append_revision,?1) WHERE message_id=?2",
            params![revision.get(), message_id.as_str()],
        )
        .map_err(|error| crate::sqlite::sqlite_error(&error, error.to_string()))?;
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
        .prepare_cached("SELECT message_json FROM message_ledger WHERE message_id=?1")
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

pub fn validate_surface_operation_references_from_ledger(
    ledger: &BTreeMap<MessageId, MessageBlock>,
    operation: &SurfaceOp,
) -> Result<(), ConversationStoreError> {
    let SurfaceOp::Append { message_id } = operation;
    let references = [message_id];
    for message_id in references {
        if !ledger.contains_key(message_id) {
            return Err(ConversationStoreError::InvalidReference(format!(
                "Surface operation references missing Ledger message {message_id}"
            )));
        }
    }

    Ok(())
}

pub fn reconstruct_surface(
    connection: &Connection,
    revision: SurfaceRevision,
) -> Result<Vec<MessageId>, ConversationStoreError> {
    Ok(replay_surface_history(connection, revision)?.0)
}

/// Reads the retained operations through `revision`, validating the same
/// contiguity, generation, and reference invariants a reconstruction does,
/// and returns both the Surface they denote and the operations themselves.
///
/// The operations are the half a lineage copy needs: they are what a later
/// fork or tree of the copy reads when it looks for its own branch points.
pub fn load_surface_history(
    connection: &Connection,
    through: SurfaceRevision,
) -> Result<Vec<SurfaceOp>, ConversationStoreError> {
    Ok(replay_surface_history(connection, through)?.1)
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
    let Some((head_revision, _)) = read_surface_head(connection)? else {
        if revision == SurfaceRevision::INITIAL {
            return Ok((Vec::new(), Vec::new()));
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
    let mut active = Vec::new();
    let mut history = Vec::new();
    let mut statement = connection
        .prepare(
            "SELECT s.revision,s.compaction_generation,s.message_id,m.message_id
             FROM surface_ops s LEFT JOIN message_ledger m ON m.position=s.ledger_position AND m.message_id=s.message_id WHERE s.revision <= ?1 ORDER BY s.revision",
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("read Surface history: {error}"))
        })?;
    let rows = statement
        .query_map([seq_to_i64(revision.get())?], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("read Surface history query: {error}"))
        })?;
    let mut expected_revision = 1_u64;
    for row in rows {
        let (stored_revision, stored_generation, message_id, ledger_message_id) =
            row.map_err(|error| storage(format!("Surface history row: {error}")))?;
        if u64::try_from(stored_revision).ok() != Some(expected_revision) {
            return Err(ConversationStoreError::InvalidReference(
                "Surface operation revisions are not contiguous from revision 1".to_owned(),
            ));
        }
        let _ = nonnegative(stored_generation, "canonical append metadata")?;
        let operation = surface_append_operation(message_id, ledger_message_id.as_deref())?;
        apply_surface_op(&mut active, &operation)?;
        history.push(operation);
        expected_revision = expected_revision
            .checked_add(1)
            .ok_or_else(|| storage("Surface revision is exhausted"))?;
    }
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM surface_ops WHERE revision <= ?1",
            [seq_to_i64(revision.get())?],
            |row| row.get(0),
        )
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("Surface history count: {error}"))
        })?;
    let expected_next_revision = revision
        .get()
        .checked_add(1)
        .ok_or_else(|| storage("Surface revision is exhausted"))?;
    if expected_revision != expected_next_revision || count != seq_to_i64(revision.get())? {
        return Err(ConversationStoreError::InvalidReference(format!(
            "Surface revision {revision} has a non-contiguous operation history"
        )));
    }
    Ok((active, history))
}

pub fn validate_surface_operation_references(
    connection: &Connection,
    operation: &SurfaceOp,
) -> Result<(), ConversationStoreError> {
    let SurfaceOp::Append { message_id } = operation;
    let references = [message_id];
    for message_id in references {
        if !ledger_message_exists(connection, message_id)? {
            return Err(ConversationStoreError::InvalidReference(format!(
                "Surface operation references missing Ledger message {message_id}"
            )));
        }
    }

    Ok(())
}

pub fn validate_canonical_frontier(
    connection: &Connection,
    frontier: rustx_types::context::resources::LedgerFrontier,
) -> Result<(), ConversationStoreError> {
    let head: i64 = connection
        .query_row_cached(
            "SELECT coalesce(max(position),0) FROM message_ledger",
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

/// The one definition of what a Surface operation means lives in
/// `conversation::surface`; this is the durable domain's error wrapper for
/// it, so a reconstruction here and a seed validation there can never
/// disagree about the Surface an operation log denotes.
pub fn apply_surface_op(
    active: &mut Vec<MessageId>,
    operation: &SurfaceOp,
) -> Result<(), ConversationStoreError> {
    rustx_conversation::apply_surface_op(active, operation)
        .map_err(ConversationStoreError::InvalidReference)
}

pub fn ledger_message_exists(
    connection: &Connection,
    message_id: &MessageId,
) -> Result<bool, ConversationStoreError> {
    connection
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM message_ledger WHERE message_id=?1)")
        .and_then(|mut statement| statement.query_row([message_id.as_str()], |row| row.get(0)))
        .map_err(|error| {
            crate::sqlite::sqlite_error(&error, format!("event Ledger reference: {error}"))
        })
}

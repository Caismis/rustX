//! Tool occurrences belong to the assistant block and its matching result message.

use rusqlite::{Connection, OptionalExtension, params};
use rustx_types::{
    events::types::{RuntimeEvent, RuntimeEventEnvelope},
    message::types::{
        AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, MessageBlock,
        ToolCallOccurrenceRef, ToolMessageBlock,
    },
    runtime::identity::{AttemptId, MessageId, ToolCallId, TurnId},
    tools::types::{ToolCall, ToolExecutionResult},
};

use crate::{ConversationStoreError, sqlite::statements::FixedStatements as _};

use super::super::{seq_to_i64, sqlite_error, storage};

pub const RESULT_POSITION: &str = "SELECT message_ordinal FROM ledger_entries
    WHERE CASE WHEN json_valid(message_json) THEN json_extract(message_json,'$.role') END='tool'
    AND json_extract(message_json,'$.occurrence.assistant_message_id')=?1
    AND json_extract(message_json,'$.occurrence.block_index')=?2";

const RESULT_OWNER: &str = "tool result does not name a matching canonical Assistant call";

#[derive(serde::Serialize)]
pub(super) struct ExecutionResultReference {
    position: u64,
    digest: String,
}

pub(super) fn completed_result(
    connection: &Connection,
    message: &ToolMessageBlock,
) -> Result<Option<ExecutionResultReference>, ConversationStoreError> {
    let occurrence = &message.occurrence;
    let recorded: Option<(u64, String, String)> = connection.query_row_cached(
        "SELECT e.position,e.event_json->'$.event.result',rustx_content_digest(e.event_json->'$.event.result')
         FROM conversation_entries a
         CROSS JOIN entries e INDEXED BY entries_journal_observation_tool_lifecycle_idx
           ON e.conversation_id=a.conversation_id AND e.observation_tool_ledger=a.message_ordinal
         WHERE a.message_id=?1 AND e.observation_tool_block=?2 AND e.observation_tool_phase=2
           AND e.event_kind='tool_execution_completed' AND e.event_tool_call_id=?3
           AND e.event_json->>'$.event.tool_id'=?4 AND json_type(e.event_json,'$.event.result')='object'
         ORDER BY e.wire_sequence DESC LIMIT 1",
        params![occurrence.assistant_message_id.as_str(), occurrence.block_index.get(), message.tool_call_id.as_str(), message.tool_id.as_str()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(|error| sqlite_error(&error, error.to_string()))?;
    let Some((position, json, digest)) = recorded else {
        return Ok(None);
    };
    let result: ToolExecutionResult = super::super::decode(&json, "completed Tool result")?;
    Ok((result == *message.result).then_some(ExecutionResultReference { position, digest }))
}

pub fn calls(assistant: &AssistantMessageBlock) -> impl Iterator<Item = (usize, &ToolCall)> {
    assistant
        .content
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            AssistantContentBlock::ToolCall(call) if !assistant.aborted => Some((index, call)),
            _ => None,
        })
}

pub fn assistant(
    connection: &Connection,
    position: u64,
) -> Result<AssistantMessageBlock, ConversationStoreError> {
    match super::super::observation::canonical_blocks::load(connection, position)? {
        MessageBlock::Assistant(assistant) => Ok(assistant),
        _ => Err(storage("canonical Tool owner is not an Assistant")),
    }
}

pub fn call_at(
    assistant: &AssistantMessageBlock,
    block: ContentBlockIndex,
) -> Result<(u64, &ToolCall), ConversationStoreError> {
    calls(assistant)
        .enumerate()
        .find(|(_, (index, _))| *index == block.get() as usize)
        .map(|(ordinal, (_, call))| (ordinal as u64, call))
        .ok_or_else(|| storage("canonical Tool occurrence unavailable"))
}

pub fn assistant_commit(
    connection: &Connection,
    assistant: &MessageId,
) -> Result<Option<RuntimeEventEnvelope>, ConversationStoreError> {
    let row: Option<(u64, Option<String>, String)> = connection
        .query_row_cached(
            "SELECT wire_sequence,attempt_id,event_json FROM conversation_entries
             WHERE event_kind='assistant_message_committed' AND event_message_id=?1
             ORDER BY wire_sequence DESC LIMIT 1",
            [assistant.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    row.map(|(sequence, attempt, json)| {
        let event: RuntimeEventEnvelope = crate::sqlite::decode(&json, "Assistant commit")?;
        if event.sequence != sequence
            || event.attempt_id.as_ref().map(AttemptId::as_str) != attempt.as_deref()
            || !matches!(&event.event, RuntimeEvent::AssistantMessageCommitted { message_id, aborted: false } if message_id == assistant)
        {
            return Err(storage("native Assistant commit disagrees with Journal"));
        }
        Ok(event)
    }).transpose()
}

pub fn scoped_call(
    connection: &Connection,
    attempt: &AttemptId,
    call: &ToolCallId,
    journal: u64,
    ledger: u64,
    turn: Option<&TurnId>,
) -> Result<Option<(MessageId, u64, ContentBlockIndex)>, ConversationStoreError> {
    connection
        .query_row_cached(
            concat!(
                "SELECT m.message_id,m.message_ordinal,b.key FROM conversation_entries e
                 CROSS JOIN conversation_entries m ON m.message_id=e.event_message_id
                 CROSS JOIN json_each(m.message_json,'$.content') b
                 WHERE e.attempt_key=",
                crate::sqlite::event_owner_key::attempt_parameter!("?1"),
                "
                   AND e.event_kind='assistant_message_committed' AND e.wire_sequence<=?3
                   AND m.message_ordinal<=?4 AND (?5 IS NULL OR e.turn_id=?5)
                   AND json_extract(m.message_json,'$.role')='assistant'
                   AND NOT coalesce(json_extract(m.message_json,'$.aborted'),0)
                   AND json_extract(b.value,'$.type')='tool_call'
                   AND json_extract(b.value,'$.id')=?2
                 ORDER BY e.wire_sequence DESC LIMIT 1"
            ),
            params![
                attempt.as_str(),
                call.as_str(),
                seq_to_i64(journal)?,
                seq_to_i64(ledger)?,
                turn.map(TurnId::as_str)
            ],
            |row| {
                Ok((
                    MessageId::new(row.get::<_, String>(0)?),
                    row.get(1)?,
                    ContentBlockIndex::new(row.get(2)?),
                ))
            },
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

pub fn result_position(
    connection: &Connection,
    assistant: &MessageId,
    block: ContentBlockIndex,
) -> Result<Option<u64>, ConversationStoreError> {
    connection
        .query_row_cached(
            RESULT_POSITION,
            params![assistant.as_str(), block.get()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

pub fn validate_message(
    connection: &Connection,
    message: &MessageBlock,
) -> Result<(), ConversationStoreError> {
    match message {
        MessageBlock::Assistant(assistant) => {
            let mut ids = std::collections::HashSet::new();
            for (_, call) in calls(assistant) {
                if !ids.insert(&call.id) {
                    return Err(ConversationStoreError::InvalidReference(format!(
                        "Assistant contains duplicate Tool call {}",
                        call.id
                    )));
                }
            }
        }
        MessageBlock::Tool(result) => {
            let owner = &result.occurrence;
            let assistant = super::ledger::load_message(connection, &owner.assistant_message_id)?;
            let MessageBlock::Assistant(assistant) = assistant else {
                return Err(ConversationStoreError::InvalidReference(
                    RESULT_OWNER.into(),
                ));
            };
            if assistant.aborted
                || !matches!(assistant.content.get(owner.block_index.get() as usize),
                    Some(AssistantContentBlock::ToolCall(call))
                        if call.id == result.tool_call_id && call.tool_id == result.tool_id)
            {
                return Err(ConversationStoreError::InvalidReference(
                    RESULT_OWNER.into(),
                ));
            }
            if result_position(connection, &owner.assistant_message_id, owner.block_index)?
                .is_some()
            {
                return Err(ConversationStoreError::InvalidReference(
                    "canonical Tool occurrence already has a result".into(),
                ));
            }
        }
        MessageBlock::User(_) => {}
    }
    Ok(())
}

/// Reads unresolved calls from canonical Assistants and explicit Tool ownership.
const PENDING: &str = "
    SELECT a.message_ordinal,a.message_id,b.key,json_extract(b.value,'$.id')
    FROM conversation_entries a CROSS JOIN json_each(a.message_json,'$.content') b
    WHERE a.message_ordinal>?1 AND a.message_ordinal<=?2
      AND json_extract(a.message_json,'$.role')='assistant'
      AND NOT coalesce(json_extract(a.message_json,'$.aborted'),0)
      AND json_extract(b.value,'$.type')='tool_call'
      AND NOT EXISTS (
        SELECT 1 FROM conversation_entries r
        WHERE CASE WHEN json_valid(r.message_json) THEN json_extract(r.message_json,'$.role') END='tool'
          AND json_extract(r.message_json,'$.occurrence.assistant_message_id')=a.message_id
          AND json_extract(r.message_json,'$.occurrence.block_index')=b.key
      ) ORDER BY a.message_ordinal,b.key LIMIT ?3";

pub fn pending(
    connection: &Connection,
    after: u64,
    through: u64,
    limit: Option<usize>,
) -> Result<Vec<(u64, ToolCallOccurrenceRef, ToolCallId)>, ConversationStoreError> {
    let open = connection
        .query_row_cached(
            "SELECT (record->>'$.open_tools') FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |row| row.get::<_, u64>(0),
        )
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    if open == 0 {
        return Ok(Vec::new());
    }
    let limit = limit
        .map(i64::try_from)
        .transpose()
        .map_err(|e| storage(e.to_string()))?
        .unwrap_or(-1);
    let mut remaining = crate::context_resources::ResourceLimits::default().total_bytes;
    let mut statement = connection
        .prepare_cached(PENDING)
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    let rows = statement
        .query_map(
            params![seq_to_i64(after)?, seq_to_i64(through)?, limit],
            |row| {
                Ok((
                    row.get::<_, u64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u32>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    rows.map(|row| {
        let (position, assistant, block, call) = row.map_err(|error| storage(error.to_string()))?;
        if assistant.len() > 4096 || call.len() > 4096 {
            return Err(crate::context_resources::bound(
                "canonical Tool occurrence identity exceeds bound",
            ));
        }
        remaining = remaining
            .checked_sub(
                assistant.len()
                    + call.len()
                    + std::mem::size_of::<(u64, ToolCallOccurrenceRef, ToolCallId)>(),
            )
            .ok_or_else(|| {
                crate::context_resources::bound(
                    "unsettled Tool occurrence materialization exceeds byte budget",
                )
            })?;
        Ok((
            position,
            ToolCallOccurrenceRef::new(MessageId::new(assistant), ContentBlockIndex::new(block)),
            ToolCallId::new(call),
        ))
    })
    .collect()
}

pub fn result_transcript(
    connection: &Connection,
    assistant: &MessageId,
    block: ContentBlockIndex,
) -> Result<Option<(String, u64)>, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT message_id,CASE WHEN transcript_kind='message' THEN position END FROM ledger_entries
             WHERE CASE WHEN json_valid(message_json) THEN json_extract(message_json,'$.role') END='tool'
               AND json_extract(message_json,'$.occurrence.assistant_message_id')=?1
               AND json_extract(message_json,'$.occurrence.block_index')=?2
               AND transcript_kind='message'",
            params![assistant.as_str(), block.get()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

pub fn result_assistant_position(
    connection: &Connection,
    result_position: u64,
) -> Result<Option<u64>, ConversationStoreError> {
    connection
        .query_row_cached(
            "SELECT a.message_ordinal FROM ledger_entries r
             JOIN ledger_entries a ON a.message_id=json_extract(r.message_json,'$.occurrence.assistant_message_id')
             WHERE r.message_ordinal=?1 AND json_extract(r.message_json,'$.role')='tool'",
            [result_position],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

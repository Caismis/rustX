use rusqlite::{Connection, OptionalExtension, params};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, MessageId, ToolCallId, TurnId};
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, MessageBlock,
    ToolCallOccurrenceRef, ToolMessageBlock,
};
use rustx_transcript::tools::types::{ToolCall, ToolExecutionResult};

use crate::{StoreError, sqlite::statements::FixedStatements as _};

use super::super::{seq_to_i64, sqlite_error, storage};

pub const RESULT_POSITION: &str = "SELECT m.message_ordinal FROM tool_results tr
    CROSS JOIN entries m ON m.id=tr.entry_id
    WHERE tr.conversation_id=rustx_conversation_row()
      AND tr.assistant_message_id=?1 AND tr.block_index=?2
      AND m.message_role=3 AND m.message_ordinal IS NOT NULL";
const RESULT_POSITION_FORK: &str = "SELECT m.message_ordinal FROM (
    SELECT tr.entry_id FROM tool_results tr
    WHERE tr.conversation_id=rustx_conversation_row() AND tr.assistant_message_id=?1 AND tr.block_index=?2
    UNION ALL
    SELECT tr.entry_id FROM fork_chain c
    CROSS JOIN tool_results tr ON tr.conversation_id=c.id AND tr.assistant_message_id=?1 AND tr.block_index=?2
    WHERE tr.entry_id<=c.through
) r CROSS JOIN main.entries m ON m.id=r.entry_id
    WHERE m.message_role=3 AND m.message_ordinal IS NOT NULL";

const RESULT_OWNER: &str = "tool result does not name a matching canonical Assistant call";

pub(in crate::sqlite) struct BoundTool {
    pub(super) occurrence: rustx_events::types::ToolObservationOccurrence,
    pub(super) result: Option<ExecutionResultReference>,
}

impl crate::ToolOrder {
    pub(in crate::sqlite) fn issue(
        conversation: &rustx_identity::ConversationId,
        attempt: &AttemptId,
        turn: &TurnId,
        ledger_position: u64,
        assistant: &AssistantMessageBlock,
    ) -> Result<Self, StoreError> {
        let mut issued = Vec::new();
        for (index, call) in calls(assistant) {
            let block = ContentBlockIndex::new(
                u32::try_from(index).map_err(|_| storage("Tool block index overflow"))?,
            );
            issued.push(crate::canonical::IssuedCall {
                occurrence: ToolCallOccurrenceRef::new(assistant.id.clone(), block),
                id: call.id.clone(),
                tool: call.tool_id.clone(),
                published: None,
            });
        }
        if issued.is_empty() {
            return Err(StoreError::InvalidReference("empty Tool batch".into()));
        }
        Ok(Self {
            conversation: conversation.clone(),
            attempt: attempt.clone(),
            turn: turn.clone(),
            ledger_position,
            calls: issued,
        })
    }

    pub(in crate::sqlite) fn coordinate(
        &self,
        index: usize,
    ) -> rustx_events::types::ToolObservationOccurrence {
        rustx_events::types::ToolObservationOccurrence {
            ledger_position: self.ledger_position,
            tool_ordinal: index as u64,
            block_index: self.occurrence(index).block_index,
        }
    }

    pub(super) fn bind(
        &self,
        index: usize,
        message: &ToolMessageBlock,
    ) -> Result<BoundTool, StoreError> {
        let call = &self.calls[index];
        if call.occurrence != message.occurrence
            || call.id != message.tool_call_id
            || call.tool != message.tool_id
        {
            return Err(StoreError::InvalidReference(RESULT_OWNER.into()));
        }
        Ok(BoundTool {
            occurrence: self.coordinate(index),
            result: None,
        })
    }
}

impl crate::Session {
    pub fn active_tool_batch(
        &self,
        attempt: &AttemptId,
        owner: &MessageId,
    ) -> Result<(AssistantMessageBlock, crate::ToolOrder), StoreError> {
        let row: Option<(u64,String,String)> = self.lock()?.query_row_cached(
            concat!(
                "SELECT a.message_ordinal,a.record->>'$.message',coalesce(a.turn_id,CAST(a.turn_num AS TEXT))
                 FROM conversations c JOIN entries a ON a.conversation_id=c.rowid AND a.message_id=?2
                 WHERE c.rowid=rustx_conversation_row() AND c.active_attempt=?1 AND c.task->>'$.phase'='tools'
                   AND c.task->>'$.assistant'=?2
                   AND (CASE WHEN a.attempt_id IS NOT NULL THEN a.attempt_id WHEN a.attempt_num IS NOT NULL THEN c.key || '-attempt-' || a.attempt_num END)=?1
                   AND a.kind_code=", journal_key!(assistant_message_committed)
            ),
            [attempt.as_str(), owner.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional().map_err(|error| sqlite_error(&error,"read active tool batch"))?;
        let Some((position, json, turn)) = row else {
            return Err(StoreError::InvalidReference(
                "Tool batch no longer owns the active turn".into(),
            ));
        };
        let MessageBlock::Assistant(assistant) = super::decode(&json, "active tool batch")? else {
            return Err(StoreError::InvalidReference(RESULT_OWNER.into()));
        };
        let order = crate::ToolOrder::issue(
            self.conversation_id(),
            attempt,
            &TurnId::new(turn),
            position,
            &assistant,
        )?;
        Ok((assistant, order))
    }
}

#[derive(Clone, serde::Serialize)]
pub(super) struct ExecutionResultReference {
    pub(super) position: u64,
    digest: String,
}

impl ExecutionResultReference {
    pub(super) fn new(position: u64, result: &ToolExecutionResult) -> Result<Self, StoreError> {
        use sha2::Digest;
        let json = super::encode(result, "tool result")?;
        let digest = format!("{:x}", sha2::Sha256::digest(json.as_bytes()));
        Ok(Self { position, digest })
    }
}

pub(super) fn completed_result(
    connection: &Connection,
    message: &ToolMessageBlock,
) -> Result<Option<ExecutionResultReference>, StoreError> {
    let occurrence = &message.occurrence;
    let recorded: Option<(u64, String, String)> = connection.query_row_cached(
        concat!(
            "SELECT e.id,e.event_json->'$.result',rustx_content_digest(e.event_json->'$.result')
             FROM entries a
             CROSS JOIN tool_events te
               ON te.conversation_id=a.conversation_id AND te.ledger=a.message_ordinal AND te.block_index=?2 AND te.phase=2
             CROSS JOIN entries e INDEXED BY entries_wire
               ON e.conversation_id=te.conversation_id AND e.wire_sequence=te.wire_sequence
             WHERE a.conversation_id=rustx_conversation_row() AND a.message_id=?1
               AND e.kind_code=", journal_key!(tool_execution_completed), "
               AND e.event_json->>'$.tool_call_id'=?3
               AND e.event_json->>'$.tool_id'=?4 AND json_type(e.event_json,'$.result')='object'
             ORDER BY te.wire_sequence DESC LIMIT 1"
        ),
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
) -> Result<AssistantMessageBlock, StoreError> {
    match super::super::observation::canonical_blocks::load(connection, position)? {
        MessageBlock::Assistant(assistant) => Ok(assistant),
        _ => Err(storage("canonical Tool owner is not an Assistant")),
    }
}

pub fn call_at(
    assistant: &AssistantMessageBlock,
    block: ContentBlockIndex,
) -> Result<(u64, &ToolCall), StoreError> {
    calls(assistant)
        .enumerate()
        .find(|(_, (index, _))| *index == block.get() as usize)
        .map(|(ordinal, (_, call))| (ordinal as u64, call))
        .ok_or_else(|| storage("canonical Tool occurrence unavailable"))
}

pub fn assistant_commit(
    connection: &Connection,
    assistant: &MessageId,
) -> Result<Option<RuntimeEventEnvelope>, StoreError> {
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    let row = connection
        .query_row_cached(
            concat!(
                "SELECT e.wire_sequence,e.wire_conversation_id,e.event_id,e.attempt_num,e.attempt_id,e.turn_num,e.turn_id,e.event_timestamp,e.event_json
                 FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire
                   ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
                 WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=2 AND r.ref_key=?1
                   AND r.kind_code=", journal_key!(assistant_message_committed), "
                 ORDER BY r.wire_sequence DESC LIMIT 1"
            ),
            [assistant.as_str()],
            |row| Ok(crate::sqlite::event_envelope::decode_row(row, 0, &conv_key)),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))?
        .transpose()?;
    if let Some(event) = &row
        && !matches!(&event.event, RuntimeEvent::AssistantMessageCommitted { message_id, aborted: false } if message_id == assistant)
    {
        return Err(storage("native Assistant commit disagrees with Journal"));
    }
    Ok(row)
}

pub fn scoped_call(
    connection: &Connection,
    attempt: &AttemptId,
    call: &ToolCallId,
    journal: u64,
    ledger: u64,
    turn: Option<&TurnId>,
) -> Result<Option<(MessageId, u64, ContentBlockIndex)>, StoreError> {
    let conv_key: String = connection
        .query_row_cached("SELECT rustx_conversation()", [], |r| r.get(0))
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    let (attempt_num, attempt_raw) =
        crate::sqlite::event_envelope::parse_attempt_key(&conv_key, Some(attempt));
    let query = if attempt_num.is_some() {
        concat!(
            "SELECT m.message_id,m.message_ordinal,b.key FROM entries e INDEXED BY entries_attempt_seq
             CROSS JOIN entries m INDEXED BY entries_message_id
               ON m.conversation_id=e.conversation_id AND m.message_id=e.event_json->>'$.message_id'
             CROSS JOIN json_each(m.record,'$.message.content') b
             WHERE e.conversation_id=rustx_conversation_row() AND e.attempt_num=?1
               AND e.kind_code=", journal_key!(assistant_message_committed), " AND e.wire_sequence<=?3
               AND m.message_ordinal<=?4 AND (?5 IS NULL OR coalesce(e.turn_id,CAST(e.turn_num AS TEXT))=?5)
               AND m.message_role=2
               AND NOT coalesce(json_extract(m.record,'$.message.aborted'),0)
               AND json_extract(b.value,'$.type')='tool_call'
               AND json_extract(b.value,'$.id')=?2
             ORDER BY e.wire_sequence DESC LIMIT 1"
        )
    } else {
        concat!(
            "SELECT m.message_id,m.message_ordinal,b.key FROM event_refs r
             CROSS JOIN entries e INDEXED BY entries_wire
               ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence
             CROSS JOIN entries m INDEXED BY entries_message_id
               ON m.conversation_id=e.conversation_id AND m.message_id=e.event_json->>'$.message_id'
             CROSS JOIN json_each(m.record,'$.message.content') b
             WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=16 AND r.ref_key=?1
               AND r.kind_code=", journal_key!(assistant_message_committed), " AND r.wire_sequence<=?3
               AND m.message_ordinal<=?4 AND (?5 IS NULL OR coalesce(e.turn_id,CAST(e.turn_num AS TEXT))=?5)
               AND m.message_role=2
               AND NOT coalesce(json_extract(m.record,'$.message.aborted'),0)
               AND json_extract(b.value,'$.type')='tool_call'
               AND json_extract(b.value,'$.id')=?2
             ORDER BY r.wire_sequence DESC LIMIT 1"
        )
    };
    let bound = attempt_num.map_or_else(
        || rusqlite::types::Value::Text(attempt_raw.unwrap_or_default().to_owned()),
        rusqlite::types::Value::Integer,
    );
    connection
        .query_row_cached(
            query,
            params![
                bound,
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
) -> Result<Option<u64>, StoreError> {
    let sql = if crate::sqlite::forks::is_fork(connection)? {
        RESULT_POSITION_FORK
    } else {
        RESULT_POSITION
    };
    connection
        .query_row_cached(
            sql,
            params![assistant.as_str(), block.get()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

pub fn validate_message(
    connection: &Connection,
    message: &MessageBlock,
) -> Result<Option<rustx_events::types::ToolObservationOccurrence>, StoreError> {
    match message {
        MessageBlock::Assistant(assistant) => {
            let mut ids = std::collections::HashSet::new();
            for (_, call) in calls(assistant) {
                if !ids.insert(&call.id) {
                    return Err(StoreError::InvalidReference(format!(
                        "Assistant contains duplicate Tool call {}",
                        call.id
                    )));
                }
            }
        }
        MessageBlock::Tool(result) => {
            let owner = &result.occurrence;
            let (ledger_position, assistant) =
                super::ledger::load_positioned_message(connection, &owner.assistant_message_id)?;
            let MessageBlock::Assistant(assistant) = assistant else {
                return Err(StoreError::InvalidReference(RESULT_OWNER.into()));
            };
            if assistant.aborted
                || !matches!(assistant.content.get(owner.block_index.get() as usize),
                    Some(AssistantContentBlock::ToolCall(call))
                        if call.id == result.tool_call_id && call.tool_id == result.tool_id)
            {
                return Err(StoreError::InvalidReference(RESULT_OWNER.into()));
            }
            if result_position(connection, &owner.assistant_message_id, owner.block_index)?
                .is_some()
            {
                return Err(StoreError::InvalidReference(
                    "canonical Tool occurrence already has a result".into(),
                ));
            }
            let tool_ordinal = calls(&assistant)
                .take_while(|(index, _)| *index < owner.block_index.get() as usize)
                .count() as u64;
            return Ok(Some(rustx_events::types::ToolObservationOccurrence {
                tool_ordinal,
                ledger_position,
                block_index: owner.block_index,
            }));
        }
        MessageBlock::User(_) => {}
    }
    Ok(None)
}

pub(in crate::sqlite) fn import_call(
    db: &Connection,
    position: u64,
    assistant: &MessageId,
    block: u32,
) -> Result<(), StoreError> {
    db.execute_cached(
        "INSERT INTO tasks(conversation_id,kind,task_key,status,record)
        VALUES(rustx_conversation_row(),'imported_call',?1,'pending',?2)",
        params![
            super::encode(&(assistant, block), "inherited call")?,
            position.to_string()
        ],
    )
    .map_err(|error| sqlite_error(&error, "import unmatched call"))?;
    Ok(())
}

pub(super) fn finish_import(
    db: &Connection,
    occurrence: &ToolCallOccurrenceRef,
) -> Result<(), StoreError> {
    db.execute_cached(
        "DELETE FROM tasks WHERE conversation_id=rustx_conversation_row()
         AND kind='imported_call' AND task_key=?1",
        [super::encode(
            &(
                &occurrence.assistant_message_id,
                occurrence.block_index.get(),
            ),
            "inherited call",
        )?],
    )
    .map_err(|error| sqlite_error(&error, "close unmatched call"))?;
    Ok(())
}

macro_rules! live_owner {
    () => {
        "SELECT a.message_ordinal FROM conversations c JOIN entries a
          ON a.conversation_id=c.id AND a.message_id=c.task->>'$.assistant'
          WHERE c.id=rustx_conversation_row() AND c.task->>'$.phase'='tools'"
    };
}

macro_rules! imports {
    () => {
        "SELECT CAST(record AS INTEGER) AS ordinal,task_key->>1 AS block FROM tasks INDEXED BY tasks_open
         WHERE conversation_id=rustx_conversation_row() AND kind='imported_call' AND status<>'terminal'"
    };
}

pub(in crate::sqlite) fn auxiliary_cut(
    db: &Connection,
    after: u64,
    through: u64,
) -> Result<Option<u64>, StoreError> {
    db.query_row_cached(
        concat!(
            "SELECT min(ordinal) FROM (SELECT ordinal FROM (",
            imports!(),
            ") UNION ALL ",
            live_owner!(),
            ") WHERE ordinal>?1 AND ordinal<=?2"
        ),
        params![seq_to_i64(after)?, seq_to_i64(through)?],
        |row| row.get(0),
    )
    .map_err(|error| sqlite_error(&error, "cut auxiliary prompt before unsettled tools"))
}

const PENDING: &str = concat!(
    "WITH pending(ordinal,block) AS (",imports!(),
    " UNION ALL SELECT a.message_ordinal,b.key FROM (",live_owner!(),") owner
      JOIN entries a ON a.conversation_id=rustx_conversation_row() AND a.message_ordinal=owner.message_ordinal
      CROSS JOIN json_each(a.record,'$.message.content') b
      WHERE ?1 AND json_extract(b.value,'$.type')='tool_call')
    SELECT a.message_ordinal,a.message_id,p.block,
           json_extract(a.record,'$.message.content['||p.block||'].id'),
           json_extract(a.record,'$.message.content['||p.block||'].tool_id'),
           CASE WHEN a.attempt_id IS NOT NULL THEN a.attempt_id WHEN a.attempt_num IS NOT NULL THEN rustx_conversation() || '-attempt-' || a.attempt_num END
    FROM pending p CROSS JOIN entries a ON a.conversation_id=rustx_conversation_row() AND a.message_ordinal=p.ordinal
    ORDER BY p.ordinal,p.block LIMIT ?2"
);

pub fn pending(
    connection: &Connection,
    include_live: bool,
    limit: Option<usize>,
) -> Result<Vec<crate::work::PendingCall>, StoreError> {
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
        .query_map(params![include_live, limit], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(|error| sqlite_error(&error, error.to_string()))?;
    rows.map(|row| {
        let (position, assistant, block, call, tool, attempt) =
            row.map_err(|error| storage(error.to_string()))?;
        if assistant.len() > 4096 || call.len() > 4096 {
            return Err(crate::context_resources::bound(
                "canonical Tool occurrence identity exceeds bound",
            ));
        }
        remaining = remaining
            .checked_sub(
                assistant.len()
                    + call.len()
                    + tool.len()
                    + attempt.as_ref().map_or(0, String::len)
                    + std::mem::size_of::<crate::work::PendingCall>(),
            )
            .ok_or_else(|| {
                crate::context_resources::bound(
                    "unsettled Tool occurrence materialization exceeds byte budget",
                )
            })?;
        Ok(crate::work::PendingCall {
            assistant: position,
            occurrence: ToolCallOccurrenceRef::new(
                MessageId::new(assistant),
                ContentBlockIndex::new(block),
            ),
            id: ToolCallId::new(call),
            tool: rustx_identity::ToolId::new(tool),
            attempt: attempt.map(AttemptId::new),
        })
    })
    .collect()
}

pub fn result_transcript(
    connection: &Connection,
    assistant: &MessageId,
    block: ContentBlockIndex,
) -> Result<Option<(String, u64)>, StoreError> {
    connection
        .query_row_cached(
            "SELECT e.message_id,CASE WHEN e.transcript_kind='message' THEN e.id END
             FROM tool_results tr CROSS JOIN entries e ON e.conversation_id=tr.conversation_id AND e.id=tr.entry_id
             WHERE tr.conversation_id=rustx_conversation_row() AND tr.assistant_message_id=?1 AND tr.block_index=?2
               AND e.transcript_kind='message'",
            params![assistant.as_str(), block.get()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

pub fn result_assistant_position(
    connection: &Connection,
    result_position: u64,
) -> Result<Option<u64>, StoreError> {
    connection
        .query_row_cached(
            "SELECT a.message_ordinal FROM ledger_entries r
             JOIN ledger_entries a ON a.message_id=json_extract(r.record,'$.message.occurrence.assistant_message_id')
             WHERE r.message_ordinal=?1 AND r.message_role=3",
            [result_position],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| sqlite_error(&error, error.to_string()))
}

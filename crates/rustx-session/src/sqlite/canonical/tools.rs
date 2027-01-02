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

macro_rules! result_filter {
    () => {
        "CASE WHEN json_valid(message_json) THEN json_extract(message_json,'$.role') END='tool'
         AND json_extract(message_json,'$.occurrence.assistant_message_id')=?1
         AND json_extract(message_json,'$.occurrence.block_index')=?2"
    };
}
pub(crate) use result_filter;

pub const RESULT_POSITION: &str = concat!(
    "SELECT message_ordinal FROM ledger_entries WHERE ",
    result_filter!()
);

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
            "SELECT a.message_ordinal,a.message_json,a.turn_id
             FROM conversations c JOIN entries a ON a.conversation_id=c.rowid AND a.message_id=?2
             WHERE c.rowid=rustx_conversation_row() AND c.active_attempt=?1 AND c.task->>'$.phase'='tools'
               AND c.task->>'$.assistant'=?2 AND a.attempt_id=?1 AND a.event_kind='assistant_message_committed'",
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
    position: u64,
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
) -> Result<Option<(MessageId, u64, ContentBlockIndex)>, StoreError> {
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
) -> Result<Option<u64>, StoreError> {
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
      CROSS JOIN json_each(a.message_json,'$.content') b
      WHERE ?1 AND json_extract(b.value,'$.type')='tool_call')
    SELECT a.message_ordinal,a.message_id,p.block,
           json_extract(a.message_json,'$.content['||p.block||'].id'),
           json_extract(a.message_json,'$.content['||p.block||'].tool_id'),a.attempt_id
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
) -> Result<Option<u64>, StoreError> {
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

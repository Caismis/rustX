//! The recovery frontier stored in the conversation record.
//!
//! Every native Journal append folds its fact into the frontier inside the
//! same transaction, so the frontier and the Journal never disagree after a
//! commit or a crash. A frontier that does not directly precede an appended
//! fact (a Journal row written by any other path) is left where it is: it
//! remains an exact fold through its own sequence, and recovery folds the
//! rows after it.

use crate::ConversationStoreError;
use crate::recovery_frontier::RecoveryFrontier;
use crate::sqlite::statements::FixedStatements;
use crate::sqlite::{seq_to_i64, sqlite_error, storage};
use rusqlite::{Connection, OptionalExtension};
use rustx_types::events::types::RuntimeEventEnvelope;
use rustx_types::runtime::identity::ConversationId;

pub(super) fn read(connection: &Connection) -> Result<RecoveryFrontier, ConversationStoreError> {
    let bytes: Option<Vec<u8>> = connection
        .query_row_cached(
            "SELECT CAST(record->'$.recovery' AS BLOB) FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("read recovery frontier: {error}")))?;
    decode(bytes.as_deref())
}

fn decode(bytes: Option<&[u8]>) -> Result<RecoveryFrontier, ConversationStoreError> {
    bytes.map_or_else(
        || Ok(RecoveryFrontier::default()),
        |bytes| {
            RecoveryFrontier::decode(bytes).map_err(|error| {
                ConversationStoreError::InvalidReference(format!(
                    "recovery frontier is malformed: {error}"
                ))
            })
        },
    )
}

#[derive(Clone, Copy)]
pub enum Advance<'a> {
    Prepared {
        recovery: Option<&'a [u8]>,
        trace_total: u64,
        transcript: Option<crate::TranscriptCursor>,
    },
    Isolated,
}

/// Folds one just-inserted native Journal fact into the frontier.
pub fn advance(
    connection: &Connection,
    conversation: &ConversationId,
    event: &RuntimeEventEnvelope,
    mode: Advance<'_>,
) -> Result<(), ConversationStoreError> {
    let (mut frontier, transcript, trace_total) = match mode {
        Advance::Prepared {
            recovery,
            transcript,
            trace_total,
        } => (
            decode(recovery)?,
            transcript.map(crate::TranscriptCursor::get),
            Some(trace_total),
        ),
        Advance::Isolated => (read(connection)?, None, None),
    };
    if frontier.through().checked_add(1) != Some(event.sequence) {
        if let Some(trace_total) = trace_total {
            connection
                .execute_cached(
                    "UPDATE conversations SET record=json_set(record,'$.event_seq',?1,'$.transcript',coalesce(?2,(record->>'$.transcript')),'$.transcript_count',(record->>'$.transcript_count')+(?2 IS NOT NULL),'$.trace_total',?3) WHERE rowid=rustx_conversation_row()",
                    rusqlite::params![event.sequence, transcript, trace_total],
                )
                .map_err(|error| sqlite_error(&error, format!("update event sequence: {error}")))?;
        }
        return Ok(());
    }
    let owner = match RecoveryFrontier::owner_query(event) {
        Some((message, call)) => {
            super::canonical::tool_result_owner(connection, message, call, event.sequence)?
        }
        None => None,
    };
    frontier.fold(conversation, event, owner.as_ref());
    if let rustx_types::events::types::RuntimeEvent::InboundTurnAdopted { message_ids } =
        &event.event
    {
        let mut adopted = Vec::with_capacity(message_ids.len());
        for message_id in message_ids {
            adopted.push(super::canonical::ledger::load_message(
                connection, message_id,
            )?);
        }
        frontier.reduce_adoption_task(event.sequence, &adopted, |id| {
            super::inbox::verified_fleet(connection, id, false)
        })?;
    }
    let Some(trace_total) = trace_total else {
        return write(connection, &frontier);
    };
    let bytes = frontier
        .encode()
        .map_err(|error| storage(format!("encode recovery frontier: {error}")))?;
    let advanced = if let Some(transcript) = transcript {
        connection.execute_cached(
            "UPDATE conversations SET record=json_set(record,'$.event_seq',?1,'$.recovery',json(CAST(?2 AS TEXT)),'$.transcript',?3,'$.transcript_count',(record->>'$.transcript_count')+1,'$.trace_total',?4) WHERE rowid=rustx_conversation_row()",
            rusqlite::params![event.sequence, bytes.as_slice(), transcript, trace_total],
        )
    } else {
        connection.execute_cached(
            "UPDATE conversations SET record=json_set(record,'$.event_seq',?1,'$.recovery',json(CAST(?2 AS TEXT)),'$.trace_total',?3) WHERE rowid=rustx_conversation_row()",
            rusqlite::params![event.sequence, bytes.as_slice(), trace_total],
        )
    };
    advanced.map_err(|error| sqlite_error(&error, format!("advance Journal frontier: {error}")))?;
    Ok(())
}

pub(super) fn write(
    connection: &Connection,
    frontier: &RecoveryFrontier,
) -> Result<(), ConversationStoreError> {
    let bytes = frontier
        .encode()
        .map_err(|error| storage(format!("encode recovery frontier: {error}")))?;
    connection
        .execute_cached(
            "UPDATE conversations SET record=json_set(record,'$.recovery',json(CAST(?1 AS TEXT))) WHERE rowid=rustx_conversation_row()",
            [bytes.as_slice()],
        )
        .map_err(|error| sqlite_error(&error, format!("write recovery frontier: {error}")))?;
    Ok(())
}

/// Reads the frontier and verifies the Journal row it claims to cover.
pub fn authenticated(connection: &Connection) -> Result<RecoveryFrontier, ConversationStoreError> {
    let frontier = read(connection)?;
    let disagrees = |detail: &str| {
        ConversationStoreError::InvalidReference(format!(
            "recovery frontier disagrees with the Journal: {detail}"
        ))
    };
    let allocated: i64 = connection
        .query_row_cached(
            "SELECT (record->>'$.event_seq') FROM conversations WHERE rowid=rustx_conversation_row()",
            [],
            |row| row.get(0),
        )
        .map_err(|error| sqlite_error(&error, format!("read event sequence: {error}")))?;
    if seq_to_i64(frontier.through())? > allocated {
        return Err(disagrees("frontier is ahead of the Journal"));
    }
    match (frontier.through(), frontier.through_event()) {
        (0, None) => {}
        (0, Some(_)) | (_, None) => return Err(disagrees("anchor identity")),
        (through, Some(expected)) => {
            let stored: Option<String> = connection
                .query_row_cached(
                    "SELECT event_id FROM conversation_entries WHERE wire_sequence=?1",
                    [seq_to_i64(through)?],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| {
                    sqlite_error(&error, format!("read recovery frontier anchor: {error}"))
                })?;
            match stored {
                None => return Err(disagrees("anchor row is missing")),
                Some(stored) if stored != expected.as_str() => {
                    return Err(disagrees("anchor row identity"));
                }
                Some(_) => {}
            }
        }
    }
    Ok(frontier)
}

impl super::SqliteConversationStore {
    pub fn has_idle_history(&self) -> Result<bool, ConversationStoreError> {
        self.read_transaction(|tx| {
            let frontier = authenticated(tx)?;
            if !frontier.attempts.is_empty() || !frontier.repairs.is_empty()
                || !frontier.background.is_empty() || !frontier.subagents.is_empty()
                || frontier.stop_boundary.is_some() || frontier.unanswered_adopted_turn.is_some()
                || frontier.unadopted_goal_round.is_some() || frontier.continuation_task.is_some()
                || crate::records::documents::live_revision(
                    tx, self.conversation_id.as_str(), super::inbox::GOAL_KIND, "",
                )?.is_some()
                || super::observation_state::latest_compaction_operations(tx, frontier.through())?
                    .iter().any(|status| !status.phase.is_terminal())
            {
                return Ok(false);
            }
            tx.query_row_cached(
                "SELECT record->>'$.initialized'=1 AND record->>'$.event_seq'=?1
                    AND (record->>'$.transcript'>0 OR coalesce(parent_through,0)>0)
                    AND record->>'$.pending_count'=0 AND record->>'$.open_tools'=0
                    AND NOT EXISTS(SELECT 1 FROM entries INDEXED BY entries_todo_idx
                        WHERE conversation_id=rustx_conversation_row() AND native_todo=1)
                    AND NOT EXISTS(SELECT 1 FROM tasks INDEXED BY tasks_open
                        WHERE conversation_id=rustx_conversation_row() AND status<>'terminal')
                    AND NOT EXISTS(SELECT 1 FROM document_revisions INDEXED BY live_document_unsettled_idx
                        WHERE scope=rustx_conversation_row() AND kind='live' AND seq=1
                          AND json_extract(content,'$.settlement') IS NULL)
                 FROM conversations WHERE id=rustx_conversation_row()",
                [frontier.through()], |row|row.get(0),
            ).map_err(|error| sqlite_error(&error,"check for idle history"))
        })
    }
}

#[cfg(test)]
mod tests;

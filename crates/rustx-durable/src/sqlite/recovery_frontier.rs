//! The durable recovery frontier on the store root row.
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
            "SELECT recovery_frontier FROM rustx_store WHERE id=1",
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
    let (mut frontier, transcript, advance_sequence) = match mode {
        Advance::Prepared {
            recovery,
            transcript,
        } => (
            decode(recovery)?,
            transcript.map(crate::TranscriptCursor::get),
            true,
        ),
        Advance::Isolated => (read(connection)?, None, false),
    };
    if frontier.through().checked_add(1) != Some(event.sequence) {
        if advance_sequence {
            connection
                .execute_cached(
                    "UPDATE rustx_store SET next_event_sequence=?1,transcript_through=coalesce(?2,transcript_through),transcript_total=transcript_total+(?2 IS NOT NULL) WHERE id=1",
                    rusqlite::params![event.sequence, transcript],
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
        frontier.reduce_adoption_task(event.sequence, &adopted);
    }
    if !advance_sequence {
        return write(connection, &frontier);
    }
    let bytes = frontier
        .encode()
        .map_err(|error| storage(format!("encode recovery frontier: {error}")))?;
    let advanced = if let Some(transcript) = transcript {
        connection.execute_cached(
            "UPDATE rustx_store SET next_event_sequence=?1,recovery_frontier=?2,transcript_through=?3,transcript_total=transcript_total+1 WHERE id=1",
            rusqlite::params![event.sequence, bytes.as_slice(), transcript],
        )
    } else {
        connection.execute_cached(
            "UPDATE rustx_store SET next_event_sequence=?1,recovery_frontier=?2 WHERE id=1",
            rusqlite::params![event.sequence, bytes.as_slice()],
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
            "UPDATE rustx_store SET recovery_frontier=?1 WHERE id=1",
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
            "SELECT next_event_sequence FROM rustx_store WHERE id=1",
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
                    "SELECT event_id FROM entries WHERE wire_sequence=?1",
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

#[cfg(test)]
mod tests;

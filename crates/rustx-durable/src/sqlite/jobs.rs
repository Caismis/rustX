//! Session-wide model-facing Job handles.
//!
//! The Session database is the one allocator for every Conversation it
//! stores, including supervised children and tree forks. A handle is
//! assigned inside the transaction that appends its
//! `BackgroundExecutionCommitted` fact, so a rolled-back dispatch publishes
//! nothing and a committed handle is never reassigned. The unique journal
//! index on the handle is the durable proof; restart continues from it.
//! A copied lineage in a new Session reserves the inherited frontier, and
//! those reservations have no owner to resolve.

use super::{SqliteConversationStore, journal, sqlite_error, storage};
use crate::{ConversationStoreError as Error, process_death, store::journal::BackgroundOwnership};
use rusqlite::{Connection, OptionalExtension, params};
use rustx_types::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_types::runtime::identity::{JobId, ToolExecutionId};

const FRONTIER: &str = "SELECT max(
    coalesce((SELECT CAST(json_extract(event_json,'$.event.job_id') AS INTEGER) FROM entries
        WHERE event_kind='background_execution_committed'
        ORDER BY CAST(json_extract(event_json,'$.event.job_id') AS INTEGER) DESC LIMIT 1), 0),
    coalesce((SELECT CAST(record->>'$.through' AS INTEGER) FROM documents
        WHERE kind='job_handles' AND scope_kind='session' AND owner_id=0 AND family=0
          AND key_value='reserved'), 0))";

fn sql(error: &rusqlite::Error) -> Error {
    sqlite_error(error, format!("Job handle: {error}"))
}

fn integer(job: JobId) -> i64 {
    i64::try_from(job.get()).expect("Job handles fit SQLite integers")
}

pub(super) fn frontier(connection: &Connection) -> Result<Option<JobId>, Error> {
    let value: i64 = connection
        .query_row(FRONTIER, [], |row| row.get(0))
        .map_err(|error| sql(&error))?;
    if value == 0 {
        return Ok(None);
    }
    u64::try_from(value)
        .map_err(|error| storage(error.to_string()))
        .and_then(|value| JobId::new(value).map_err(storage))
        .map(Some)
}

fn next(connection: &Connection) -> Result<JobId, Error> {
    match frontier(connection)? {
        None => Ok(JobId::FIRST),
        Some(last) if last == JobId::MAX => {
            Err(storage("this Session has exhausted its Job handles"))
        }
        Some(last) => JobId::new(last.get() + 1).map_err(storage),
    }
}

/// Resolve a handle only among the Jobs this Conversation owns.
pub(super) fn execution_of(
    connection: &Connection,
    job: JobId,
) -> Result<Option<ToolExecutionId>, Error> {
    connection
        .query_row(
            "SELECT event_execution_id FROM entries
             WHERE event_kind='background_execution_committed'
               AND CAST(json_extract(event_json,'$.event.job_id') AS INTEGER)=?1
               AND conversation_id=rustx_conversation_row()",
            params![integer(job)],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| sql(&error))?
        .map(|id| ToolExecutionId::parse(id).map_err(storage))
        .transpose()
}

/// A child may have exited before the supervisor restarted. Only the
/// committed parent edge grants access, never a fork's lineage or a handle
/// reservation. Match both the execution and the Conversation of the task.
pub(super) fn published_child(
    connection: &Connection,
    job: JobId,
) -> Result<Option<rustx_types::tools::background::JobOutput>, Error> {
    let row = connection
        .query_row(
            "SELECT t.record, c.record->>'$.owner_agent'
         FROM entries e JOIN conversations c ON c.id=e.conversation_id
         JOIN tasks t ON t.conversation_id=c.id AND t.task_key=e.event_execution_id
         WHERE e.event_kind='background_execution_committed'
           AND CAST(json_extract(e.event_json,'$.event.job_id') AS INTEGER)=?1
           AND c.owner_conversation_id=rustx_conversation_row() AND c.retired_at IS NULL
           AND t.kind='job_output' AND t.status='terminal'",
            [integer(job)],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(|error| sql(&error))?;
    let Some((record, agent)) = row else {
        return Ok(None);
    };
    let output: rustx_types::tools::background::JobOutput =
        super::decode(&record, "child Job output")?;
    if output.job.id != job || output.job.owner_agent_id.as_str() != agent {
        return Err(storage(
            "child Job snapshot disagrees with durable ownership",
        ));
    }
    Ok(Some(output))
}

pub(super) fn reserve_through(transaction: &Connection, through: JobId) -> Result<(), Error> {
    transaction
                .execute(
                    "INSERT INTO documents(kind,scope_kind,owner_id,family,key_value,created_at,record)
                     VALUES('job_handles','session',0,0,'reserved',unixepoch(),json_object('through',?1))
                     ON CONFLICT(kind,scope_kind,owner_id,family,key_value) DO UPDATE
                     SET record=json_object('through',max(CAST(documents.record->>'$.through' AS INTEGER),?1))",
                    [integer(through)],
                )
                .map(drop)
                .map_err(|error| sql(&error))
}

impl SqliteConversationStore {
    pub(super) fn allocate_background_ownership(
        &self,
        ownership: BackgroundOwnership,
    ) -> Result<RuntimeEventEnvelope, Error> {
        let owner = self.clone();
        let event = self.write_batch(move |transaction| {
            #[cfg(any(test, feature = "test-hooks"))]
            if Self::consume(&owner.fail_event_remaining) {
                return Err(storage("fault injected: event commit"));
            }
            let job = next(transaction)?;
            let event = ownership(job);
            if !matches!(&event.event, RuntimeEvent::BackgroundExecutionCommitted { job_id, .. } if *job_id == job)
            {
                return Err(Error::InvalidReference(
                    "a background ownership fact must carry its allocated Job handle".into(),
                ));
            }
            process_death::reach_event("before:event", &event.event);
            journal::persist_event_tx(
                &owner.conn.event_guard,
                transaction,
                &owner.conversation_id,
                event,
            )
            .map(|persisted| persisted.event)
        })?;
        process_death::reach_event("after:event", &event.event);
        Ok(event)
    }
}

#[cfg(test)]
mod tests;

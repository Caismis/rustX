use super::{Session, journal, sqlite_error, storage};
use crate::{StoreError as Error, journal::BackgroundOwnership, process_death};
use rusqlite::{Connection, OptionalExtension, params};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{JobId, ToolExecutionId};

const FRONTIER: &str = "SELECT max(
    coalesce((SELECT CAST(json_extract(event_json,'$.event.job_id') AS INTEGER) FROM entries
        WHERE event_kind='background_execution_committed'
        ORDER BY CAST(json_extract(event_json,'$.event.job_id') AS INTEGER) DESC LIMIT 1), 0),
    coalesce((SELECT CAST(record AS INTEGER) FROM session_records
        WHERE kind='job_handles' AND key='reserved'), 0))";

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

pub(super) fn publish_output(
    connection: &Connection,
    conversation: &rustx_identity::ConversationId,
    execution: &ToolExecutionId,
    output: &rustx_transcript::tools::background::JobOutput,
) -> Result<(), Error> {
    if execution_of(connection, output.job.id)?.as_ref() != Some(execution) || output.timed_out {
        return Err(Error::InvalidReference(
            "terminal Job snapshot differs from its publication".into(),
        ));
    }
    crate::records::tasks::create_task(
        connection,
        conversation,
        "job_output",
        execution.as_str(),
        crate::records::tasks::TERMINAL,
        None,
        output,
    )
}

pub(super) fn silent_success(
    connection: &Connection,
    execution: &ToolExecutionId,
) -> Result<bool, Error> {
    let event = rustx_identity::EventId::new(format!("background-committed-event:{execution}"));
    Ok(matches!(
        journal::find_event_by_id(connection, &event)?.map(|entry| entry.event),
        Some(RuntimeEvent::BackgroundExecutionCommitted { intent, .. })
            if intent.trigger(rustx_transcript::tools::background::BackgroundLifecycle::Succeeded).is_none()
    ))
}

pub(super) fn mark_job_delivery_done(connection: &Connection, job: JobId) -> Result<bool, Error> {
    let correlation = match execution_of(connection, job)? {
        Some(execution) => format!("background-terminal:{execution}"),
        None => format!("child-job-terminal:{job}"),
    };
    super::inbox::mark_producer_delivery_done(connection, &correlation)
}

pub(super) fn published_child(
    connection: &Connection,
    job: JobId,
) -> Result<Option<rustx_transcript::tools::background::JobOutput>, Error> {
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
    let output: rustx_transcript::tools::background::JobOutput =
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
            "INSERT INTO session_records(kind,key,record) VALUES('job_handles','reserved',?1)
             ON CONFLICT(kind,key) DO UPDATE SET record=excluded.record
             WHERE CAST(session_records.record AS INTEGER) < ?1",
            [integer(through)],
        )
        .map(drop)
        .map_err(|error| sql(&error))
}

impl crate::SessionReader {
    pub fn active_job_handles(&self) -> Result<Vec<JobId>, Error> {
        let db = self.lock()?;
        let mut statement = db.prepare_cached(
            "SELECT e.event_json->>'$.event.job_id' FROM tasks t INDEXED BY tasks_open
             LEFT JOIN entries e ON e.conversation_id=t.conversation_id
                AND e.wire_sequence=t.record->>0 AND e.event_kind='background_execution_committed'
             WHERE t.conversation_id=rustx_conversation_row() AND t.kind='active_job' AND t.status<>'terminal'"
        ).map_err(|error| sql(&error))?;
        let mut jobs = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| sql(&error))?
            .map(|row| JobId::parse(&row.map_err(|error| sql(&error))?).map_err(storage))
            .collect::<Result<Vec<_>, _>>()?;
        jobs.sort_unstable();
        Ok(jobs)
    }
}

impl Session {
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
                &owner.conn,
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

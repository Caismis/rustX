//! `submissions`: externally correlated input waiting for its owner.
//!
//! One channel per producer. The database id orders submissions in each
//! channel. A producer correlation is unique inside its channel.

use super::{encode, sql_error};
use crate::ConversationStoreError;
use rusqlite::OptionalExtension as _;
use rustx_types::runtime::identity::ConversationId;

pub const QUEUED: &str = "queued";
pub const ADOPTED: &str = "adopted";
pub const DONE: &str = "done";

/// One stored submission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submission {
    pub id: u64,
    pub channel: String,
    pub correlation: Option<String>,
    pub status: String,
    pub record: String,
}

/// Store one submission under its channel and return its id.
///
/// A submission with a `correlation` already stored in that channel is returned
/// unchanged, so a producer retry is exact; a different record under the same
/// correlation is a conflict.
pub fn put_submission(
    transaction: &rusqlite::Transaction<'_>,
    conversation: &ConversationId,
    channel: &str,
    correlation: Option<&str>,
    status: &str,
    record: &impl serde::Serialize,
) -> Result<u64, ConversationStoreError> {
    let record = encode(record, "submission")?;
    if let Some(correlation) = correlation
        && let Some(existing) =
            read_by_correlation(transaction, conversation, channel, correlation)?
    {
        if existing.record != record {
            return Err(ConversationStoreError::CorrelationConflict {
                correlation: correlation.to_owned(),
            });
        }
        return Ok(existing.id);
    }
    transaction
        .query_row(
            "INSERT INTO submissions(conversation_id, channel, correlation, status, record)
             VALUES((CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END), ?2, ?3, ?4, ?5) RETURNING id",
            rusqlite::params![conversation.as_str(), channel, correlation, status, record],
            |row| row.get(0),
        )
        .map_err(|error| sql_error("store submission", &error))
}

/// Move one submission to `status`. A missing submission is an error: the
/// owner believed it existed.
pub fn set_submission_status(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    channel: &str,
    id: u64,
    status: &str,
) -> Result<(), ConversationStoreError> {
    let changed = connection
        .execute(
            "UPDATE submissions SET status = ?5
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND channel = ?2 AND id = ?3 AND status <> ?4",
            rusqlite::params![
                conversation.as_str(),
                channel,
                sequence(id)?,
                status,
                status
            ],
        )
        .map_err(|error| sql_error("update submission status", &error))?;
    if changed == 0 && read_submission(connection, conversation, channel, id)?.is_none() {
        return Err(ConversationStoreError::InvalidReference(
            "submission does not exist".into(),
        ));
    }
    Ok(())
}

/// Replace one submission's status and record in place. The correlation and
/// database id are its identity; they never change.
pub fn update_submission(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    channel: &str,
    id: u64,
    status: &str,
    record: &impl serde::Serialize,
) -> Result<(), ConversationStoreError> {
    let record = encode(record, "submission")?;
    connection
        .execute(
            "UPDATE submissions SET status = ?4, record = ?5
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND channel = ?2 AND id = ?3",
            rusqlite::params![
                conversation.as_str(),
                channel,
                sequence(id)?,
                status,
                record
            ],
        )
        .map_err(|error| sql_error("update submission", &error))?;
    Ok(())
}

/// Read one submission by id in its conversation and channel.
pub fn read_submission(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    channel: &str,
    id: u64,
) -> Result<Option<Submission>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT id, channel, correlation, status, record FROM submissions
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND channel = ?2 AND id = ?3",
            rusqlite::params![conversation.as_str(), channel, sequence(id)?],
            submission_row,
        )
        .optional()
        .map_err(|error| sql_error("read submission", &error))?
        .map(decode_submission)
        .transpose()
}

/// Read one submission by its channel correlation.
pub fn read_by_correlation(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    channel: &str,
    correlation: &str,
) -> Result<Option<Submission>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT id, channel, correlation, status, record FROM submissions
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND channel = ?2 AND correlation = ?3",
            rusqlite::params![conversation.as_str(), channel, correlation],
            submission_row,
        )
        .optional()
        .map_err(|error| sql_error("read submission by correlation", &error))?
        .map(decode_submission)
        .transpose()
}

/// Read the submissions of one channel and status in id order, at most `limit`.
pub fn read_submissions(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    channel: &str,
    status: Option<&str>,
    limit: u32,
) -> Result<Vec<Submission>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT id, channel, correlation, status, record FROM submissions
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND channel = ?2 AND channel <> 'inbound' AND (?3 IS NULL OR status = ?3)
             ORDER BY id LIMIT ?4",
        )
        .map_err(|error| sql_error("prepare submission read", &error))?;
    let rows = statement
        .query_map(
            rusqlite::params![conversation.as_str(), channel, status, limit],
            submission_row,
        )
        .map_err(|error| sql_error("read submissions", &error))?;
    let mut submissions = Vec::new();
    for row in rows {
        let row = row.map_err(|error| sql_error("read submission row", &error))?;
        submissions.push(decode_submission(row)?);
    }
    Ok(submissions)
}

type Row = (i64, String, Option<String>, String, String);

fn submission_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
    ))
}

fn decode_submission(row: Row) -> Result<Submission, ConversationStoreError> {
    let (id, channel, correlation, status, record) = row;
    Ok(Submission {
        id: u64::try_from(id).map_err(|_| {
            ConversationStoreError::Storage("negative durable submission id".into())
        })?,
        channel,
        correlation,
        status,
        record,
    })
}

fn sequence(value: u64) -> Result<i64, ConversationStoreError> {
    i64::try_from(value)
        .map_err(|_| ConversationStoreError::Storage("durable integer identity exhausted".into()))
}

#[cfg(test)]
mod tests {
    use super::{
        DONE, QUEUED, put_submission, read_by_correlation, read_submission, read_submissions,
        set_submission_status,
    };
    use crate::sqlite::SqliteConversationStore;
    use rustx_types::runtime::identity::ConversationId;

    #[test]
    fn a_correlation_is_idempotent_within_its_channel() {
        let conversation = ConversationId::generate();
        let store = SqliteConversationStore::in_memory(conversation.clone()).expect("store");
        let mut connection = store.lock().expect("lock");
        let connection = connection.transaction().expect("transaction");
        let first = put_submission(
            &connection,
            &conversation,
            "hook",
            Some("hook-edit:1"),
            QUEUED,
            &"one",
        )
        .expect("first");
        assert_eq!(first, 1);
        assert_eq!(
            put_submission(
                &connection,
                &conversation,
                "hook",
                Some("hook-edit:1"),
                QUEUED,
                &"one"
            )
            .expect("exact retry"),
            1
        );
        assert!(
            put_submission(
                &connection,
                &conversation,
                "hook",
                Some("hook-edit:1"),
                QUEUED,
                &"other"
            )
            .is_err()
        );
        // The same correlation in another channel is a different submission.
        assert_eq!(
            put_submission(
                &connection,
                &conversation,
                "schedule",
                Some("hook-edit:1"),
                QUEUED,
                &"one"
            )
            .expect("other channel"),
            2
        );
    }

    #[test]
    fn ids_order_each_channel_and_statuses_filter_reads() {
        let conversation = ConversationId::generate();
        let store = SqliteConversationStore::in_memory(conversation.clone()).expect("store");
        let mut connection = store.lock().expect("lock");
        let connection = connection.transaction().expect("transaction");
        for correlation in ["a", "b", "c"] {
            put_submission(
                &connection,
                &conversation,
                "schedule",
                Some(correlation),
                QUEUED,
                &correlation,
            )
            .expect("store");
        }
        set_submission_status(&connection, &conversation, "schedule", 2, DONE).expect("settle");
        let queued = read_submissions(&connection, &conversation, "schedule", Some(QUEUED), 16)
            .expect("queued");
        assert_eq!(
            queued
                .iter()
                .map(|submission| submission.id)
                .collect::<Vec<_>>(),
            [1, 3]
        );
        assert_eq!(
            read_submission(&connection, &conversation, "schedule", 2)
                .expect("read")
                .expect("present")
                .status,
            DONE
        );
        assert_eq!(
            read_by_correlation(&connection, &conversation, "schedule", "c")
                .expect("correlation")
                .expect("present")
                .id,
            3
        );
        assert!(set_submission_status(&connection, &conversation, "schedule", 9, DONE).is_err());
        assert_eq!(
            read_submissions(&connection, &conversation, "schedule", None, 2)
                .expect("bounded")
                .len(),
            2
        );
    }
}

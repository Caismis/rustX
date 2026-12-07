//! `tasks`: in-place state machines that have no journal form.
//!
//! One row per task, keyed by its kind and id inside the Conversation. The
//! `status` is the closed four-value vocabulary (`pending`, `running`,
//! `waiting`, `terminal`); `due_at` is the lossless sortable instant (see
//! [`instant`]) at which a pending task becomes eligible, and `record` is the
//! kind's own JSON state.
//!
//! `tasks_due` orders every kind by `(status, due_at, id)`, so a due page, a
//! retention page and an effect page are each one index range. `tasks_open` is
//! the same order over the open tasks only; the row count of a kind is bounded
//! by its own caps, so a count or a range delete stays bounded.

use super::{encode, sql_error};
use crate::ConversationStoreError;
use chrono::{DateTime, Utc};
use rusqlite::OptionalExtension as _;
use rustx_types::runtime::identity::ConversationId;

/// A lossless, sortable task instant: nanoseconds since the Unix epoch,
/// offset so every value is non-negative and zero-padded to one fixed width,
/// so byte order is instant order across the whole `DateTime<Utc>` range. A
/// truncated column would let a future candidate into a due page and let
/// retention evict the wrong completion.
pub fn instant(at: DateTime<Utc>) -> String {
    let nanos =
        i128::from(at.timestamp()) * 1_000_000_000 + i128::from(at.timestamp_subsec_nanos());
    format!("{:0INSTANT_WIDTH$}", nanos + INSTANT_OFFSET)
}

/// The instant one [`instant`] column holds.
pub fn instant_at(stored: &str) -> Result<DateTime<Utc>, ConversationStoreError> {
    let invalid = || ConversationStoreError::Storage("invalid stored task instant".into());
    let nanos = stored.parse::<i128>().map_err(|_| invalid())? - INSTANT_OFFSET;
    let seconds = i64::try_from(nanos.div_euclid(1_000_000_000)).map_err(|_| invalid())?;
    let subsec = u32::try_from(nanos.rem_euclid(1_000_000_000)).map_err(|_| invalid())?;
    DateTime::<Utc>::from_timestamp(seconds, subsec).ok_or_else(invalid)
}

const INSTANT_WIDTH: usize = 31;
const INSTANT_OFFSET: i128 = 1_000_000_000_000_000_000_000_000_000_000;

pub const PENDING: &str = "pending";
pub const RUNNING: &str = "running";
pub const WAITING: &str = "waiting";
pub const TERMINAL: &str = "terminal";

/// One stored task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub due_at: Option<String>,
    pub record: String,
}

/// Store one task, replacing any existing row with the same kind and id.
pub fn put_task(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    id: &str,
    status: &str,
    due_at: Option<&str>,
    record: &impl serde::Serialize,
) -> Result<(), ConversationStoreError> {
    let record = encode(record, "task")?;
    connection
        .execute(
            "INSERT INTO tasks(conversation_id, task_key, kind, status, due_at, record)
             VALUES((CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END), ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(conversation_id, kind, task_key) DO UPDATE SET
                 status = excluded.status, due_at = excluded.due_at, record = excluded.record",
            rusqlite::params![conversation.as_str(), id, kind, status, due_at, record],
        )
        .map_err(|error| sql_error("store task", &error))?;
    Ok(())
}

/// Read one task by its kind and id.
pub fn read_task(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    id: &str,
) -> Result<Option<Task>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT task_key, kind, status, due_at, record FROM tasks
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind = ?2 AND task_key = ?3",
            rusqlite::params![conversation.as_str(), kind, id],
            task_row,
        )
        .optional()
        .map_err(|error| sql_error("read task", &error))
}

/// Read the open (non-terminal) tasks of one kind in `(due_at, id)` order,
/// at most `limit`.
pub fn read_open_tasks(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    limit: u32,
) -> Result<Vec<Task>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT task_key, kind, status, due_at, record FROM tasks
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind = ?2 AND status <> 'terminal'
             ORDER BY due_at, task_key LIMIT ?3",
        )
        .map_err(|error| sql_error("prepare open task read", &error))?;
    let rows = statement
        .query_map(
            rusqlite::params![conversation.as_str(), kind, limit],
            task_row,
        )
        .map_err(|error| sql_error("read open tasks", &error))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| sql_error("read open task row", &error))
}

/// Store one task that must not exist yet. A row with the same kind and id is
/// an error, so an identity is never reused.
pub fn create_task(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    id: &str,
    status: &str,
    due_at: Option<&str>,
    record: &impl serde::Serialize,
) -> Result<(), ConversationStoreError> {
    let record = encode(record, "task")?;
    connection
        .execute(
            "INSERT INTO tasks(conversation_id, task_key, kind, status, due_at, record)
             VALUES((CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END), ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![conversation.as_str(), id, kind, status, due_at, record],
        )
        .map_err(|error| sql_error("create task", &error))?;
    Ok(())
}

/// Delete one task. Nothing is reported when it is already absent.
pub fn delete_task(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    id: &str,
) -> Result<(), ConversationStoreError> {
    connection
        .execute(
            "DELETE FROM tasks WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind = ?2 AND task_key = ?3",
            rusqlite::params![conversation.as_str(), kind, id],
        )
        .map_err(|error| sql_error("delete task", &error))?;
    Ok(())
}

/// Delete every task of one kind whose id is at or after `from` and before
/// `before`, and return how many rows went away.
pub fn delete_tasks_between(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    from: &str,
    before: &str,
) -> Result<usize, ConversationStoreError> {
    connection
        .execute(
            "DELETE FROM tasks WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind = ?2 AND task_key >= ?3 AND task_key < ?4",
            rusqlite::params![conversation.as_str(), kind, from, before],
        )
        .map_err(|error| sql_error("delete task range", &error))
}

/// Count the tasks of one kind, optionally of one status.
pub fn count_tasks(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    status: Option<&str>,
) -> Result<u64, ConversationStoreError> {
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM tasks
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind = ?2 AND (?3 IS NULL OR status = ?3)",
            rusqlite::params![conversation.as_str(), kind, status],
            |row| row.get(0),
        )
        .map_err(|error| sql_error("count tasks", &error))?;
    u64::try_from(count).map_err(|_| ConversationStoreError::SequenceExhausted)
}

/// Read the tasks of one kind whose id is at or after `from` and before
/// `before`, in id order, at most `limit`. The primary key is
/// `(conversation, kind, id)`, so this is one index range.
pub fn read_tasks_between(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    from: &str,
    before: &str,
    limit: u32,
) -> Result<Vec<Task>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT task_key, kind, status, due_at, record FROM tasks
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind = ?2 AND task_key >= ?3 AND task_key < ?4
             ORDER BY task_key LIMIT ?5",
        )
        .map_err(|error| sql_error("prepare task range read", &error))?;
    let rows = statement
        .query_map(
            rusqlite::params![conversation.as_str(), kind, from, before, limit],
            task_row,
        )
        .map_err(|error| sql_error("read task range", &error))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| sql_error("read task range row", &error))
}

/// Read the tasks of one kind and status whose id is at or after `from` and
/// before `before` and whose due key is after `after_due`, in `(due_at, id)`
/// order, at most `limit`.
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per indexed range column"
)]
pub fn read_tasks_after_due(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    status: &str,
    from: &str,
    before: &str,
    after_due: &str,
    limit: u32,
) -> Result<Vec<Task>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT task_key, kind, status, due_at, record FROM tasks
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind = ?2 AND status = ?3
               AND task_key >= ?4 AND task_key < ?5 AND due_at > ?6
             ORDER BY due_at, task_key LIMIT ?7",
        )
        .map_err(|error| sql_error("prepare due task range read", &error))?;
    let rows = statement
        .query_map(
            rusqlite::params![
                conversation.as_str(),
                kind,
                status,
                from,
                before,
                after_due,
                limit
            ],
            task_row,
        )
        .map_err(|error| sql_error("read due task range", &error))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| sql_error("read due task range row", &error))
}

/// The greatest due key of one kind whose id is at or after `from` and before
/// `before`, or `None` when that range holds no dated task.
pub fn read_last_due_between(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    from: &str,
    before: &str,
) -> Result<Option<String>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT MAX(due_at) FROM tasks
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind = ?2 AND task_key >= ?3 AND task_key < ?4",
            rusqlite::params![conversation.as_str(), kind, from, before],
            |row| row.get::<_, Option<String>>(0),
        )
        .map_err(|error| sql_error("read last due key", &error))
}

/// Set the due instant of one task, or clear it with `None`.
pub fn set_task_due(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    id: &str,
    due_at: Option<&str>,
) -> Result<(), ConversationStoreError> {
    connection
        .execute(
            "UPDATE tasks SET due_at = ?4 WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind = ?2 AND task_key = ?3",
            rusqlite::params![conversation.as_str(), kind, id, due_at],
        )
        .map_err(|error| sql_error("set task due", &error))?;
    Ok(())
}

/// Read the earliest dated task of one kind and status by `(due_at, id)`.
pub fn read_earliest_task(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    status: &str,
) -> Result<Option<Task>, ConversationStoreError> {
    connection
        .query_row(
            "SELECT task_key, kind, status, due_at, record FROM tasks
             WHERE conversation_id = (CASE WHEN ?1=rustx_conversation() THEN rustx_conversation_row() END) AND kind = ?2 AND status = ?3 AND due_at IS NOT NULL
             ORDER BY due_at, task_key LIMIT 1",
            rusqlite::params![conversation.as_str(), kind, status],
            task_row,
        )
        .optional()
        .map_err(|error| sql_error("read earliest task", &error))
}

fn task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        kind: row.get(1)?,
        status: row.get(2)?,
        due_at: row.get(3)?,
        record: row.get(4)?,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        PENDING, RUNNING, TERMINAL, WAITING, count_tasks, create_task, delete_task,
        delete_tasks_between, put_task, read_earliest_task, read_last_due_between, read_open_tasks,
        read_task, read_tasks_after_due, set_task_due,
    };
    use crate::sqlite::SqliteConversationStore;
    use rustx_types::runtime::identity::ConversationId;

    #[test]
    fn one_row_per_task_is_replaced_in_place() {
        let conversation = ConversationId::generate();
        let store = SqliteConversationStore::in_memory(conversation.clone()).expect("store");
        let connection = store.lock().expect("lock");
        put_task(
            &connection,
            &conversation,
            "hook_run",
            "occ:0",
            PENDING,
            None,
            &serde_json::json!({"ordinal": 0}),
        )
        .expect("create");
        put_task(
            &connection,
            &conversation,
            "hook_run",
            "occ:0",
            RUNNING,
            Some("1700000000000"),
            &serde_json::json!({"ordinal": 0, "owner": "w1"}),
        )
        .expect("advance");
        let task = read_task(&connection, &conversation, "hook_run", "occ:0")
            .expect("read")
            .expect("present");
        assert_eq!(task.status, RUNNING);
        assert_eq!(task.due_at.as_deref(), Some("1700000000000"));
        assert_eq!(task.record, "{\"ordinal\":0,\"owner\":\"w1\"}");

        put_task(
            &connection,
            &conversation,
            "hook_run",
            "occ:1",
            TERMINAL,
            None,
            &serde_json::json!({"ordinal": 1}),
        )
        .expect("terminal");
        let open = read_open_tasks(&connection, &conversation, "hook_run", 16).expect("open");
        assert_eq!(
            open.iter().map(|task| task.id.as_str()).collect::<Vec<_>>(),
            ["occ:0"]
        );
        assert_eq!(
            read_task(&connection, &conversation, "hook_occurrence", "occ:0").expect("other kind"),
            None
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // Walks every helper once, in order.
    fn due_order_ranges_and_counts_follow_the_indexed_columns() {
        let conversation = ConversationId::generate();
        let store = SqliteConversationStore::in_memory(conversation.clone()).expect("store");
        let connection = store.lock().expect("lock");
        for (id, status, due_at) in [
            ("00000000000000000003", TERMINAL, Some("30")),
            ("00000000000000000001", PENDING, Some("20")),
            ("00000000000000000002", WAITING, None),
            ("00000000000000000004", PENDING, None),
        ] {
            put_task(
                &connection,
                &conversation,
                "schedule",
                id,
                status,
                due_at,
                &serde_json::json!({ "id": id }),
            )
            .expect("store");
        }
        // Open order is (due_at, id); SQLite sorts a NULL due instant first.
        assert_eq!(
            read_open_tasks(&connection, &conversation, "schedule", 16)
                .expect("open")
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            [
                "00000000000000000002",
                "00000000000000000004",
                "00000000000000000001"
            ]
        );
        assert_eq!(
            read_earliest_task(&connection, &conversation, "schedule", TERMINAL)
                .expect("earliest")
                .expect("dated")
                .id,
            "00000000000000000003"
        );
        assert_eq!(
            read_tasks_after_due(
                &connection,
                &conversation,
                "schedule",
                PENDING,
                "00000000000000000000",
                "00000000000000000009",
                "",
                16
            )
            .expect("due range")
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
            ["00000000000000000001"]
        );
        assert_eq!(
            read_last_due_between(
                &connection,
                &conversation,
                "schedule",
                "",
                "00000000000000000009"
            )
            .expect("last due")
            .as_deref(),
            Some("30")
        );
        assert_eq!(
            count_tasks(&connection, &conversation, "schedule", None).expect("all"),
            4
        );
        assert_eq!(
            count_tasks(&connection, &conversation, "schedule", Some(PENDING)).expect("pending"),
            2
        );
        set_task_due(
            &connection,
            &conversation,
            "schedule",
            "00000000000000000001",
            None,
        )
        .expect("clear");
        assert!(
            read_earliest_task(&connection, &conversation, "schedule", PENDING)
                .expect("none")
                .is_none()
        );
        assert_eq!(
            delete_tasks_between(
                &connection,
                &conversation,
                "schedule",
                "00000000000000000002",
                "00000000000000000009"
            )
            .expect("delete"),
            3
        );
        assert_eq!(
            count_tasks(&connection, &conversation, "schedule", None).expect("one left"),
            1
        );
        assert!(
            create_task(
                &connection,
                &conversation,
                "schedule",
                "00000000000000000001",
                PENDING,
                None,
                &"dup"
            )
            .is_err()
        );
        delete_task(
            &connection,
            &conversation,
            "schedule",
            "00000000000000000001",
        )
        .expect("delete");
        assert_eq!(
            count_tasks(&connection, &conversation, "schedule", None).expect("empty"),
            0
        );
    }

    #[test]
    fn an_unknown_status_is_refused() {
        let conversation = ConversationId::generate();
        let store = SqliteConversationStore::in_memory(conversation.clone()).expect("store");
        let connection = store.lock().expect("lock");
        assert!(
            put_task(
                &connection,
                &conversation,
                "hook_run",
                "occ:0",
                "done",
                None,
                &"x"
            )
            .is_err()
        );
    }
}

//! `tasks`: in-place state machines that have no journal form.
//!
//! One row per task, keyed by its kind and id inside the Conversation. The
//! `status` is the closed four-value vocabulary (`pending`, `running`,
//! `waiting`, `terminal`); `due_at` is the Unix-millisecond instant at which a
//! waiting task becomes eligible, and `record` is the kind's own JSON state.

use super::{encode, sql_error};
use crate::ConversationStoreError;
use rusqlite::OptionalExtension as _;
use rustx_types::runtime::identity::ConversationId;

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
    pub due_at: Option<i64>,
    pub record: String,
}

/// Store one task, replacing any existing row with the same kind and id.
pub fn put_task(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    id: &str,
    status: &str,
    due_at: Option<i64>,
    record: &impl serde::Serialize,
) -> Result<(), ConversationStoreError> {
    let record = encode(record, "task")?;
    connection
        .execute(
            "INSERT INTO tasks(conversation_id, id, kind, status, due_at, record)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(conversation_id, kind, id) DO UPDATE SET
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
            "SELECT id, kind, status, due_at, record FROM tasks
             WHERE conversation_id = ?1 AND kind = ?2 AND id = ?3",
            rusqlite::params![conversation.as_str(), kind, id],
            task_row,
        )
        .optional()
        .map_err(|error| sql_error("read task", &error))
}

/// Read the open (non-terminal) tasks of one kind in id order, at most `limit`.
pub fn read_open_tasks(
    connection: &rusqlite::Connection,
    conversation: &ConversationId,
    kind: &str,
    limit: u32,
) -> Result<Vec<Task>, ConversationStoreError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT id, kind, status, due_at, record FROM tasks
             WHERE conversation_id = ?1 AND kind = ?2 AND status <> 'terminal'
             ORDER BY id LIMIT ?3",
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
    use super::{PENDING, RUNNING, TERMINAL, put_task, read_open_tasks, read_task};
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
            Some(1_700_000_000_000),
            &serde_json::json!({"ordinal": 0, "owner": "w1"}),
        )
        .expect("advance");
        let task = read_task(&connection, &conversation, "hook_run", "occ:0")
            .expect("read")
            .expect("present");
        assert_eq!(task.status, RUNNING);
        assert_eq!(task.due_at, Some(1_700_000_000_000));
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

use crate::ConversationStore;
use crate::sqlite::SqliteConversationStore;
use rustx_types::runtime::identity::ConversationId;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[test]
fn presentation_cancellation_interrupts_running_sql_and_restores_writer_policy() {
    let mut reader = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let owner = reader.conn.clone();
    reader.read_cancel = Some(Arc::new(AtomicBool::new(false)));
    let (entered, receiving) = std::sync::mpsc::channel();
    *reader.read_progress_entered.lock().unwrap() = Some(entered);
    let reader = Arc::new(reader);
    let running = reader.clone();
    let task = std::thread::spawn(move || {
        running.lock().unwrap().query_row(
            "WITH RECURSIVE n(x) AS (VALUES(0) UNION ALL SELECT x+1 FROM n) SELECT sum(x) FROM n",
            [],
            |row| row.get::<_, i64>(0),
        )
    });
    receiving.recv().unwrap(); // The actual SQLite VM has executed 1,000 operations.
    reader.close_presentation_reader();
    assert!(
        matches!(task.join().unwrap(), Err(rusqlite::Error::SqliteFailure(error, _)) if error.code == rusqlite::ErrorCode::OperationInterrupted)
    );
    let conn = owner.lock().unwrap();
    // The zero-wait presentation policy is gone: the writer handler is
    // back, and SQLite's own timeout no longer governs this connection.
    assert_eq!(
        conn.query_row("PRAGMA busy_timeout", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
    conn.execute_batch(
        "CREATE TABLE normal_write (value INTEGER); INSERT INTO normal_write VALUES (1)",
    )
    .unwrap();
}

#[test]
fn presentation_cancellation_ends_connection_wait_without_releasing_writer() {
    let mut reader = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let owner = reader.conn.clone();
    let writer = owner.lock().unwrap();
    reader.read_cancel = Some(Arc::new(AtomicBool::new(false)));
    let reader = Arc::new(reader);
    let running = reader.clone();
    let task = std::thread::spawn(move || running.lock().map(|_| ()));
    reader.close_presentation_reader();
    assert!(task.join().unwrap().is_err());
    drop(writer);
}

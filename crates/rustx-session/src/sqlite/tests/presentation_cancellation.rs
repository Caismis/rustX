use crate::Session;
use rustx_identity::ConversationId;

#[test]
fn presentation_cancellation_interrupts_running_sql_and_restores_writer_policy() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    let owner = store.conn.clone();
    let reader = store.presentation_reader();
    let (entered, receiving) = std::sync::mpsc::channel();
    *reader.read_progress_entered.lock().unwrap() = Some(entered);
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
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    let owner = store.conn.clone();
    let writer = owner.lock().unwrap();
    let reader = store.presentation_reader();
    let running = reader.clone();
    let task = std::thread::spawn(move || running.lock().map(|_| ()));
    reader.close_presentation_reader();
    assert!(task.join().unwrap().is_err());
    drop(writer);
}

#[test]
fn reader_keeps_a_single_read_only_snapshot_during_a_commit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.sqlite");
    let id = ConversationId::generate();
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let reader = crate::SessionReader::open(id, &path).unwrap();
    let opens = crate::sqlite::conversation_store_opens_on_this_thread();
    let live = store.presentation_reader();
    let before = reader.conversation_read_cut().unwrap();
    assert_eq!(before, live.conversation_read_cut().unwrap());
    reader
        .read_transaction(|tx| {
            assert!(tx.is_readonly(rusqlite::MAIN_DB).unwrap());
            let snapshot = || crate::sqlite::reading::cut(tx, reader.conversation_id());
            assert_eq!(snapshot()?, before);
            store.append_canonical(&crate::sqlite::test_support::user_message(
                "committed",
                "a new message",
            ))?;
            assert_eq!(snapshot()?, before);
            Ok(())
        })
        .unwrap();
    let after = reader.conversation_read_cut().unwrap();
    assert_ne!(before, after);
    drop(store);
    assert_eq!(live.conversation_read_cut().unwrap(), after);
    assert_eq!(
        crate::sqlite::conversation_store_opens_on_this_thread(),
        opens
    );
}

use super::*;

#[test]
fn exhausted_request_start_preserves_the_journal_error_and_rolls_back() {
    let store = store();
    store.initialize(&[]).unwrap();
    let snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
    store.open_request_turn(&snapshot).unwrap();
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE conversations SET record=json_set(record,'$.event_seq',?1) WHERE rowid=1",
            [i64::MAX],
        )
        .unwrap();
    let result = store.commit_model_turn_start(&[], &snapshot, Utc::now());
    assert!(
        matches!(result, Err(StoreError::Storage(message)) if message == "event sequence exhausted")
    );
    let connection = store.lock().unwrap();
    for query in [
        "SELECT count(*) FROM entries WHERE wire_sequence > 2",
        "SELECT count(*) FROM documents",
        "SELECT count(*) FROM documents",
    ] {
        assert_eq!(
            connection
                .query_row(query, [], |row| row.get::<_, u64>(0))
                .unwrap(),
            0,
            "{query}"
        );
    }
    assert_eq!(
        journal_prefix(&connection).unwrap(),
        u64::try_from(i64::MAX).unwrap()
    );
}

#[test]
fn a_trigger_cannot_reassign_the_staged_request_start_sequence() {
    for table in ["documents", "documents"] {
        let store = store();
        store.initialize(&[]).unwrap();
        store.lock().unwrap().execute_batch(&format!(
            "CREATE TEMP TRIGGER change_start_frontier AFTER INSERT ON {table} WHEN NEW.kind='request' BEGIN UPDATE conversations SET record=json_set(record,'$.event_seq',(record->>'$.event_seq')+1) WHERE rowid=1; END;"
        )).unwrap();
        let snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
        store.open_request_turn(&snapshot).unwrap();
        let committed = store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        assert_eq!(committed.started.sequence, 3);
        assert_eq!(store.event_high_watermark().unwrap(), 3);
        let starts = store.read_request_snapshots(None, 2).unwrap();
        assert_eq!(starts.next_sequence, Some(3));
        let connection = store.lock().unwrap();
        for query in [
            "SELECT count(*) FROM entries WHERE wire_sequence > 2",
            "SELECT count(*) FROM documents WHERE kind='request'",
            "SELECT count(*) FROM documents WHERE kind='request'",
        ] {
            assert_eq!(
                connection
                    .query_row(query, [], |row| row.get::<_, u64>(0))
                    .unwrap(),
                1,
                "{table}: {query}"
            );
        }
    }
}

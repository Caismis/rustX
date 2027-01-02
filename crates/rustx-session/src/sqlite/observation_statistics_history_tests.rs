#[test]
fn statistics_match_the_native_fold_at_every_cut_and_after_reopen() {
    use crate::sqlite::test_support::{response_complete, response_message, response_start};
    use crate::observation::statistics::StatisticsFold;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("statistics.sqlite");
    let id = ConversationId::generate();
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "contribution-owner");
    for i in 0..80 {
        response_message(&store, &attempt, &format!("contribution-message-{i}"));
    }
    response_complete(&store, &attempt);
    let events = store.read_events(None, 128).unwrap().events;
    for cut in 0..=events.len() {
        let expected = StatisticsFold::reference_events(&events[..cut]);
        assert_eq!(
            store.observation_agent_statistics(cut as u64).unwrap(),
            expected
        );

    }
    drop(store);
    let reopened = Session::open_existing(id, &path).unwrap();
    for cut in 0..=events.len() {
        assert_eq!(
            reopened.observation_agent_statistics(cut as u64).unwrap(),
            StatisticsFold::reference_events(&events[..cut])
        );
    }
}

#[test]
fn statistics_anchor_reads_constant_sql_work() {
    use super::observation_statistics::{CHECKPOINT_INTERVAL, STATISTICS_AT_CUT_SQL, STATISTICS_TAIL_SQL};
    use rusqlite::StatementStatus;
    const PREVIOUS: &str = "SELECT wire_sequence,event_json FROM conversation_entries WHERE wire_sequence<=?1 AND attempt_id IS NOT NULL AND event_kind IN (
        'attempt_started','turn_started','assistant_message_committed','attempt_completed',
        'attempt_cancelled','attempt_failed','attempt_timed_out','attempt_limit_exceeded',
        'tool_execution_completed','tool_execution_failed','compaction_started','compaction_completed',
        'tool_execution_started','model_request_started','model_request_completed','model_request_failed') ORDER BY wire_sequence";
    let store = store();
    let connection = store.lock().unwrap();
    let inserted = connection.execute(
        r#"WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100000)
         INSERT INTO entries(id,wire_conversation_id,context,kind,at,wire_sequence,event_id,attempt_id,event_timestamp,event_json,record)
         SELECT i,?1,0,'turn_started',0,i,?1||'-event-'||i,'fixture','1970-01-01T00:00:00Z',
                ' {"event":{"type":"turn_started"}}','{"statistics":[]}' FROM n"#,
        [store.conversation_id().as_str()],
    ).unwrap();
    assert_eq!(inserted, 100_000);
    let mut samples = Vec::new();
    for rows in [10_000, 100_000] {
        let mut before = connection.prepare(PREVIOUS).unwrap();
        let mut actual = before.query([rows]).unwrap();
        let mut count = 0;
        while actual.next().unwrap().is_some() {
            count += 1;
        }
        drop(actual);
        assert_eq!(count, rows);
        let checkpoint = rows - rows % CHECKPOINT_INTERVAL;
        let mut after = connection.prepare(STATISTICS_AT_CUT_SQL).unwrap();
        assert_eq!(after.query_row([checkpoint], |row| row.get::<_, String>(0)).unwrap(), "[]");
        let mut tail = connection.prepare(STATISTICS_TAIL_SQL).unwrap();
        let mut actual = tail.query([checkpoint, rows]).unwrap();
        let mut count = 0;
        while actual.next().unwrap().is_some() {
            count += 1;
        }
        drop(actual);
        assert_eq!(count, rows % CHECKPOINT_INTERVAL);
        samples.push((
            before.get_status(StatementStatus::VmStep),
            after.get_status(StatementStatus::VmStep) + tail.get_status(StatementStatus::VmStep),
        ));
    }
    eprintln!("statistics query VM steps (10k, 100k), before/after: {samples:?}");
    assert!(samples.iter().all(|sample| sample.1 < 2_000));
    assert!(samples[1].0 >= 9 * samples[0].0);
}

#[test]
fn statistics_verify_selected_journal_bytes_without_opening_future_facts() {
    use crate::sqlite::test_support::{response_message, response_start};
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "statistics-owner");
    response_message(&store, &attempt, "statistics-message");
    let expected = store.observation_statistics(1).unwrap();
    store.lock().unwrap().execute(
        "UPDATE entries SET event_json=json_set(event_json,'$.timestamp','not-a-time') WHERE wire_sequence=2", [],
    ).unwrap();
    assert_eq!(store.observation_statistics(1).unwrap(), expected);
    assert!(store.observation_statistics(2).is_err());
    assert_eq!(store.load_canonical().unwrap().len(), 1);
    assert!(store.read_events(None,128).is_err());
}

#[test]
fn statistics_savepoint_rollback_cannot_publish_a_provisional_fold() {
    use crate::sqlite::test_support::{response_message, response_start};
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "statistics-savepoint");
    let mut event = store.read_events(None, 1).unwrap().events.pop().unwrap();
    event.event_id = EventId::new("statistics-rolled-back-step");
    event.event = RuntimeEvent::TurnStarted;
    event.turn_id = Some(TurnId::new("1"));
    {
        let connection = store.lock().unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        transaction
            .execute_batch("SAVEPOINT statistics_outer")
            .unwrap();
        persist_event_tx(
            &store.conn,
            &crate::sqlite::WriteTx::detached(&transaction),
            &store.conversation_id,
            event,
        )
        .unwrap();
        transaction
            .execute_batch("ROLLBACK TO statistics_outer; RELEASE statistics_outer")
            .unwrap();
        transaction.commit().unwrap();
    }
    response_message(&store, &attempt, "statistics-after-savepoint");
    assert_eq!(store.observation_statistics(2).unwrap().steps, 0);
}

#[test]
fn statistics_rollback_sequence_reuse_in_one_commit_cannot_inherit_provisional_steps() {
    use crate::sqlite::test_support::response_start;
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "statistics-reused-sequence");
    let mut live = envelope(
        store.conversation_id(),
        "statistics-live-turn",
        Some(attempt.clone()),
        RuntimeEvent::TurnStarted,
    );
    live.turn_id = Some(TurnId::new("live"));
    store.append_fixture_event(live).unwrap();
    {
        let connection = store.lock().unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        transaction
            .execute_batch("SAVEPOINT reuse_statistics_sequence")
            .unwrap();
        let mut temporary = envelope(
            store.conversation_id(),
            "statistics-temporary-turn",
            Some(attempt.clone()),
            RuntimeEvent::TurnStarted,
        );
        temporary.turn_id = Some(TurnId::new("temporary"));
        persist_event_tx(
            &store.conn,
            &crate::sqlite::WriteTx::detached(&transaction),
            &store.conversation_id,
            temporary,
        )
        .unwrap();
        transaction
            .execute_batch(
                "ROLLBACK TO reuse_statistics_sequence; RELEASE reuse_statistics_sequence",
            )
            .unwrap();
        let mut completed = envelope(
            store.conversation_id(),
            "statistics-live-turn-done",
            Some(attempt.clone()),
            RuntimeEvent::TurnCompleted,
        );
        completed.turn_id = Some(TurnId::new("live"));
        persist_event_tx(
            &store.conn,
            &crate::sqlite::WriteTx::detached(&transaction),
            &store.conversation_id,
            completed,
        )
        .unwrap();
        let terminal = envelope(
            store.conversation_id(),
            "statistics-reused-sequence-terminal",
            Some(attempt.clone()),
            RuntimeEvent::AttemptTimedOut {
                attempt_id: attempt,
            },
        );
        persist_event_tx(
            &store.conn,
            &crate::sqlite::WriteTx::detached(&transaction),
            &store.conversation_id,
            terminal,
        )
        .unwrap();
        transaction.commit().unwrap();
    }
    assert_eq!(store.observation_statistics(4).unwrap().steps, 1);
    assert_eq!(store.read_events(None, 16).unwrap().events.len(), 4);
}

#[test]
fn statistics_start_facts_derive_deferred_clock_coordinates_and_preserve_exact_time() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("水".repeat(2000));
    let mut start = envelope(
        store.conversation_id(),
        "compact-clock-start",
        Some(attempt.clone()),
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt.clone(),
        },
    );
    start.timestamp = chrono::DateTime::from_timestamp(1_700_000_000, 123_456_789).unwrap();
    let at = start.timestamp;
    let start = store.append_fixture_event(start).unwrap();
    let actual = store.observation_statistics(start.sequence).unwrap();
    let clock = actual.latest_turn.unwrap();
    assert!(clock.attempt_id.is_none());
    assert!(clock.attempt_id_deferred);
    assert_eq!(clock.started_at, at);
    let reference = clock.attempt_id_source.unwrap();
    assert_eq!(reference.sequence, start.sequence);
    assert_eq!(reference.path, ["attempt_id"]);
    assert_eq!(
        reference.encoded_bytes,
        serde_json::to_vec(&attempt).unwrap().len() as u64
    );
    let mut end = envelope(
        store.conversation_id(),
        "compact-clock-end",
        Some(attempt.clone()),
        RuntimeEvent::AttemptTimedOut {
            attempt_id: attempt,
        },
    );
    end.timestamp = at + chrono::Duration::seconds(5);
    store.append_fixture_event(end).unwrap();
    let actual = store.observation_agent_statistics(2).unwrap();
    assert_eq!(actual.duration.settled_ms, 5000);
    assert_eq!(
        actual.statistics.latest_turn.unwrap().ended_at,
        Some(at + chrono::Duration::seconds(5))
    );
    assert_eq!(
        store
            .observation_statistics(1)
            .unwrap()
            .latest_turn
            .unwrap()
            .started_at,
        at
    );
}

#[test]
fn statistics_normal_nonstatistical_batch_keeps_the_provisional_prefix() {
    use crate::sqlite::test_support::response_start;
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "statistics-forward-prefix");
    {
        let connection = store.lock().unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        for (id, event) in [
            ("forward-start", RuntimeEvent::TurnStarted),
            ("forward-done", RuntimeEvent::TurnCompleted),
            (
                "forward-terminal",
                RuntimeEvent::AttemptTimedOut {
                    attempt_id: attempt.clone(),
                },
            ),
        ] {
            let mut envelope = envelope(store.conversation_id(), id, Some(attempt.clone()), event);
            envelope.turn_id = Some(TurnId::new("forward-turn"));
            persist_event_tx(
                &store.conn,
                &crate::sqlite::WriteTx::detached(&transaction),
                &store.conversation_id,
                envelope,
            )
            .unwrap();
        }
        transaction.commit().unwrap();
    }
    assert_eq!(store.observation_statistics(4).unwrap().steps, 1);
}

#[test]
fn read_only_rollback_keeps_committed_statistics_but_write_rollback_cannot_seat_it() {
    use crate::sqlite::test_support::{response_message, response_start};
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = response_start(&store, "statistics-read-rollback");
    for i in 0..3 {
        assert_eq!(store.observation_statistics(i + 1).unwrap().turns, 1);
        response_message(&store, &attempt, &format!("after-statistics-read-{i}"));
    }
    {
        let connection = store.lock().unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        let mut event = envelope(
            store.conversation_id(),
            "rolled-back-statistics-read",
            Some(attempt.clone()),
            RuntimeEvent::TurnStarted,
        );
        event.turn_id = Some(TurnId::new("rolled-back-only"));
        persist_event_tx(
            &store.conn,
            &crate::sqlite::WriteTx::detached(&transaction),
            &store.conversation_id,
            event,
        )
        .unwrap();
        transaction.rollback().unwrap();
    }
    response_message(&store, &attempt, "after-statistics-write-rollback");
    assert_eq!(store.observation_statistics(5).unwrap().steps, 0);
}

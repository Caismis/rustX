#[test]
fn append_receipt_decodes_the_current_witness_after_replacement() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("authenticated-append-facts");
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    let persisted = persist_event_tx(
        &store.conn.event_guard,
        &transaction,
        store.conversation_id(),
        envelope(
            store.conversation_id(),
            "authenticated-append-start",
            Some(attempt.clone()),
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt,
            },
        ),
    )
    .unwrap();
    let sequence = persisted.event.sequence;
    let capture = persisted.facts.witness.as_ref().unwrap();
    let read =
        || observation_event::witness_prepared(&transaction, sequence, sequence, Some(capture));
    assert_eq!(
        serde_json::to_vec(&read().unwrap()).unwrap(),
        serde_json::to_vec(&observation_event::witness(&transaction, sequence, sequence).unwrap())
            .unwrap()
    );
    let mut changed_witness = capture.value.clone();
    changed_witness.event_kind = "changed-stored-value".into();
    transaction
        .execute(
            "UPDATE entries SET observation_witness=?2 WHERE wire_sequence=?1",
            params![
                sequence,
                observation_event::encode_witness(&changed_witness).unwrap()
            ],
        )
        .unwrap();
    assert_eq!(read().unwrap().unwrap().event_kind, "changed-stored-value");
    assert_eq!(
        serde_json::to_vec(&read().unwrap()).unwrap(),
        serde_json::to_vec(&observation_event::witness(&transaction, sequence, sequence).unwrap())
            .unwrap()
    );
    transaction
        .execute(
            "UPDATE entries SET observation_witness=?2 WHERE wire_sequence=?1",
            params![sequence, b"[".as_slice()],
        )
        .unwrap();
    assert!(read().is_err());
    assert!(observation_event::witness(&transaction, sequence, sequence).is_err());

    transaction.rollback().unwrap();
}

#[test]
fn lifecycle_probes_reuse_existence_until_the_first_write() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("lifecycle-probe-owner");
    let turn = rustx_types::runtime::identity::TurnId::new("lifecycle-probe-turn");
    let mut event = envelope(
        store.conversation_id(),
        "lifecycle-start",
        Some(attempt.clone()),
        RuntimeEvent::TurnStarted,
    );
    event.turn_id = Some(turn.clone());
    append_facts::take_lifecycle_probes();
    store.append_event(event).unwrap();
    // Two terminal guards; inserting the first missing owner forces the second
    // key's existence to be checked again, after any INSERT trigger.
    assert_eq!(append_facts::take_lifecycle_probes(), 3);
    let mut event = envelope(
        store.conversation_id(),
        "lifecycle-existing",
        Some(attempt),
        RuntimeEvent::TurnCompleted,
    );
    event.turn_id = Some(turn);
    store.append_event(event).unwrap();
    // Both initial probes are reused; the second key is a terminal write.
    assert_eq!(append_facts::take_lifecycle_probes(), 2);
    assert_eq!(store.read_events(None, 64).unwrap().events.len(), 2);
    let connection = store.lock().unwrap();
    let terminal: u64 = connection.query_row("SELECT terminal_sequence FROM lifecycle_state WHERE lifecycle_key='turn:lifecycle-probe-owner:lifecycle-probe-turn'", [], |row| row.get(0)).unwrap();
    assert_eq!(terminal, 2);
}

#[test]
fn lifecycle_first_write_rechecks_trigger_changed_later_keys() {
    for insert_later in [false, true] {
        let store = store();
        store.initialize(&[]).unwrap();
        let connection = store.lock().unwrap();
        if !insert_later {
            connection
                .execute(
                    "INSERT INTO lifecycle_state(lifecycle_key,terminal_sequence) VALUES('turn:trigger-owner:trigger-turn',NULL)",
                    [],
                )
                .unwrap();
        }
        let mutation = if insert_later {
            "INSERT INTO lifecycle_state(lifecycle_key,terminal_sequence) VALUES('turn:trigger-owner:trigger-turn',NULL);"
        } else {
            "DELETE FROM lifecycle_state WHERE lifecycle_key='turn:trigger-owner:trigger-turn';"
        };
        connection.execute_batch(&format!(
            "CREATE TRIGGER mutate_later_lifecycle AFTER INSERT ON lifecycle_state WHEN NEW.lifecycle_key='attempt:trigger-owner' BEGIN {mutation} END;"
        )).unwrap();
        drop(connection);
        let mut event = envelope(
            store.conversation_id(),
            "trigger-first-write",
            Some(AttemptId::new("trigger-owner")),
            RuntimeEvent::TurnStarted,
        );
        event.turn_id = Some(rustx_types::runtime::identity::TurnId::new("trigger-turn"));
        append_facts::take_lifecycle_probes();
        store.append_event(event).unwrap();
        assert_eq!(append_facts::take_lifecycle_probes(), 3);
        let connection = store.lock().unwrap();
        let count: u64 = connection.query_row("SELECT count(*) FROM lifecycle_state WHERE lifecycle_key IN ('attempt:trigger-owner','turn:trigger-owner:trigger-turn') AND terminal_sequence IS NULL", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 2);
        drop(connection);
        assert_eq!(store.read_events(None, 64).unwrap().events.len(), 1);
    }
}

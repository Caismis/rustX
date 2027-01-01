#[test]
fn append_receipt_decodes_the_current_witness_after_replacement() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.observe_commits();
    let attempt = AttemptId::new("authenticated-append-facts");
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    let persisted = persist_event_tx(
        &store.conn,
        &crate::sqlite::WriteTx::new(&transaction, Some(&store)),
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
    let read = || observation_event::witness(&transaction, sequence, sequence);
    let original = persisted.witness.unwrap();
    let mut changed_witness = read().unwrap().unwrap();
    assert_eq!(
        serde_json::to_vec(&changed_witness).unwrap(),
        serde_json::to_vec(&original).unwrap()
    );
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
    assert_eq!(
        serde_json::to_vec(&read().unwrap().unwrap()).unwrap(),
        serde_json::to_vec(&changed_witness).unwrap()
    );
    assert_ne!(original.event_kind, "changed-stored-value");
    transaction
        .execute(
            "UPDATE entries SET observation_witness=?2 WHERE wire_sequence=?1",
            params![sequence, b"[".as_slice()],
        )
        .unwrap();
    assert!(read().is_err());

    transaction.rollback().unwrap();
}

#[test]
fn terminal_entry_absorbs_later_events_for_the_same_turn() {
    let store = store();
    store.initialize(&[]).unwrap();
    let attempt = AttemptId::new("lifecycle-probe-owner");
    let turn = rustx_identity::TurnId::new("lifecycle-probe-turn");
    let candidate = |id, event| {
        let mut envelope = envelope(store.conversation_id(), id, Some(attempt.clone()), event);
        envelope.turn_id = Some(turn.clone());
        envelope
    };
    store
        .append_fixture_event(candidate("start", RuntimeEvent::TurnStarted))
        .unwrap();
    let terminal = store
        .append_fixture_event(candidate("terminal", RuntimeEvent::TurnCompleted))
        .unwrap();
    assert!(matches!(
        store.append_fixture_event(candidate("late", RuntimeEvent::TurnStarted)),
        Err(StoreError::TerminalViolation(_)),
    ));
    let connection = store.lock().unwrap();
    let stored = super::super::journal::terminal_sequence(
        &connection,
        "turn:lifecycle-probe-owner:lifecycle-probe-turn",
    )
    .unwrap();
    assert_eq!(stored, Some(terminal.sequence));
}

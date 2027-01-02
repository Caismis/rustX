use crate::sqlite::journal::persist_event_tx;
fn open_configuration_turn(store: &Session, snapshot: &RequestSnapshot, turn: u32) {
    if turn == 1 {
        store.open_request_turn(snapshot).unwrap();
    } else {
        let mut prior = snapshot.identity.clone();
        prior.turn = TurnId::new((turn - 1).to_string());
        crate::sqlite::test_support::complete_fixture_request(store, &prior);
        store
            .advance_turn(&snapshot.identity.attempt_id, turn, crate::TurnStep::Start)
            .unwrap();
    }
}
fn configuration_snapshot(store: &Session, turn: u32) -> RequestSnapshot {
    let mut snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
    snapshot.identity.turn = TurnId::new(turn.to_string());
    snapshot.request_id = snapshot.identity.request_id();
    snapshot.provisional_message_id = snapshot.identity.provisional_message_id();
    snapshot.effective_system_prompt = "frozen prompt 水🙂\\\"\n".repeat(512);
    snapshot.tool_definitions = (0..2).map(|index| rustx_transcript::tools::types::ModelToolDefinition {
        id: ToolId::new(format!("native-shared-{index}")),
        name: format!("native_shared_{index}"),
        description: "exact tool description".repeat(128),
        input_schema: serde_json::json!({"type":"object", "properties":{"opaque":{"default":[null,true,-0.0,u64::MAX],"description":"schema 水🙂".repeat(512)}}}).into(),
    }).collect();
    snapshot.system_sections = ["first", "second"]
        .map(
            |name| rustx_transcript::context::assembly::AcceptedSystemSection {
                lane: rustx_transcript::context::assembly::SystemSectionLane::CoreRuntimeIdentity,
                contributor: rustx_identity::ContextContributorIdentity::Native(
                    rustx_identity::NativeContextContributor::CoreSystemIdentity,
                ),
                content: format!("{name} 水🙂"),
            },
        )
        .to_vec();
    freeze_test_input(store, &mut snapshot, &[]);
    snapshot
}
fn configuration_count(store: &Session) -> (u64, u64) {
    store.lock().unwrap().query_row(
        "SELECT count(*) FILTER (WHERE kind='system-prompt'), count(*) FILTER (WHERE kind='tool-catalog') FROM documents",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap()
}
fn stored_configuration_metadata(store: &Session, snapshot: &RequestSnapshot) -> String {
    store
        .lock()
        .unwrap()
        .query_row(
            "SELECT content->'$.snapshot' FROM documents WHERE kind='request' AND key=?1",
            [snapshot.request_id.as_str()],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn warm_requests_reuse_only_the_committed_configuration() {
    let store = store();
    store.initialize(&[]).unwrap();
    let commit = |n| {
        let snapshot = configuration_snapshot(&store, n);
        open_configuration_turn(&store, &snapshot, n);
        configuration::CONFIGURATION_BYTE_PROBES.with(|count| count.set(0));
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .map(|_| configuration::CONFIGURATION_BYTE_PROBES.with(std::cell::Cell::get))
    };
    assert_eq!(commit(1).unwrap(), 2);
    assert_eq!(commit(2).unwrap(), 0);
    store
        .lock()
        .unwrap()
        .execute("DELETE FROM documents WHERE kind='tool-catalog'", [])
        .unwrap();
    assert_eq!(commit(3).unwrap(), 2);
    assert_eq!(configuration_count(&store), (1, 1));
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE documents SET content='{}' WHERE kind='system-prompt'",
            [],
        )
        .unwrap();
    assert!(commit(4).is_err());
    assert_eq!(store.current_logical_step_progress().unwrap(), 3);
}

#[test]
fn shared_native_configuration_reuses_exact_bytes_and_preserves_scalar_validation() {
    let store = store();
    store
        .initialize(&[user_message("shared-original", "history")])
        .unwrap();
    let first = configuration_snapshot(&store, 1);
    store.open_request_turn(&first).unwrap();
    store
        .commit_model_turn_start(&[], &first, Utc::now())
        .unwrap();
    let mut second = configuration_snapshot(&store, 2);
    second.invocation.model = "different-model".into();
    second.invocation.request_params.insert(
        "opaque".into(),
        serde_json::json!({"null":null,"large":u64::MAX}),
    );
    freeze_test_input(&store, &mut second, &[]);
    open_configuration_turn(&store, &second, 2);
    store
        .commit_model_turn_start(&[], &second, Utc::now())
        .unwrap();
    assert_eq!(configuration_count(&store), (1, 1));
    for snapshot in [&first, &second] {
        let json = stored_configuration_metadata(&store, snapshot);
        assert!(json.len() * 10 < encode_snapshot(snapshot).unwrap().len());
        configuration::CONFIGURATION_DECODES.with(|count| count.set(0));
        {
            let mut connection = store.lock().unwrap();
            let transaction = connection.transaction().unwrap();
            let (metadata, _, _) = require_started_request_tx(
                &transaction,
                store.conversation_id(),
                &snapshot.request_id,
            )
            .unwrap();
            assert_eq!(metadata.invocation, snapshot.invocation);
            assert_eq!(metadata.tool_definitions, snapshot.tool_definitions);
            assert_eq!(
                metadata.effective_system_prompt,
                snapshot.effective_system_prompt
            );
            assert!(metadata.input.is_empty());
        }
        assert_eq!(
            configuration::CONFIGURATION_DECODES.with(std::cell::Cell::get),
            1
        );
        assert_eq!(
            store.load_request_snapshot(&snapshot.request_id).unwrap(),
            *snapshot
        );
        assert_eq!(
            configuration::CONFIGURATION_DECODES.with(std::cell::Cell::get),
            2
        );
        assert_eq!(
            store
                .reconstruct_model_request(&snapshot.request_id)
                .unwrap(),
            snapshot
                .reconstruct_from_canonical(&store.load_canonical().unwrap())
                .unwrap()
        );
        assert!(
            store
                .commit_model_turn_start(&[], snapshot, Utc::now())
                .is_err()
        );
    }
    assert_eq!(configuration_count(&store), (1, 1));
}

#[test]
fn shared_native_configuration_changed_prompt_and_order_remain_exact_after_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shared-config.sqlite");
    let conversation = ConversationId::generate();
    let store = Session::open(conversation.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let mut snapshots = Vec::new();
    for turn in 1..=5 {
        let mut snapshot = configuration_snapshot(&store, turn);
        match turn {
            2 => snapshot.tool_definitions.reverse(),
            3 => snapshot.effective_system_prompt.push_str(" changed"),
            4 => snapshot.system_sections.reverse(),
            _ => {}
        }
        freeze_test_input(&store, &mut snapshot, &[]);
        open_configuration_turn(&store, &snapshot, turn);
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        snapshots.push(snapshot);
    }
    assert_eq!(configuration_count(&store), (3, 2));
    drop(store);
    let store = Session::open(conversation, &path).unwrap();
    for snapshot in snapshots {
        assert_eq!(
            store.load_request_snapshot(&snapshot.request_id).unwrap(),
            snapshot
        );
        let mut changed = snapshot.clone();
        changed.tool_definitions.reverse();
        assert!(
            store
                .commit_model_turn_start(&[], &changed, Utc::now())
                .is_err()
        );
    }
    assert_eq!(configuration_count(&store), (3, 2));
}

#[test]
fn native_configuration_reopen_preserves_nondefault_permission_task() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("permission-config.sqlite");
    let conversation = ConversationId::generate();
    let store = Session::open(conversation.clone(), &path).unwrap();
    store
        .initialize(&[user_message("shared-original", "history")])
        .unwrap();
    let mut snapshot = configuration_snapshot(&store, 1);
    snapshot.permission_mode =
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::Automatic;
    snapshot.permission_task_message = Some(MessageId::new("shared-original"));
    store.open_request_turn(&snapshot).unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    let (snapshot_json, configuration_json): (String, String) = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT r.content->'$.snapshot', c.content FROM documents r LEFT JOIN documents c ON c.scope=r.scope AND c.kind='system-prompt' AND c.key=r.content->>'$.snapshot.prompt_digest' WHERE r.kind='request' AND r.key=?1",
            [snapshot.request_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let stored: serde_json::Value = serde_json::from_str(&snapshot_json).unwrap();
    assert_eq!(stored["permission_mode"], "automatic");
    assert_eq!(stored["permission_task_message"], "shared-original");
    assert_ne!(
        stored["permission_mode"],
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::default().as_str()
    );
    assert!(
        !configuration_json.contains("permission_mode")
            && !configuration_json.contains("permission_task_message"),
        "shared configuration must not store per-request permission facts"
    );
    drop(store);
    let store = Session::open(conversation, &path).unwrap();
    let loaded = store.load_request_snapshot(&snapshot.request_id).unwrap();
    assert_eq!(loaded.permission_mode, snapshot.permission_mode);
    assert_eq!(
        loaded.permission_task_message,
        snapshot.permission_task_message
    );
    assert_eq!(loaded, snapshot);
    let reads = store
        .request_snapshot_body_reads
        .load(std::sync::atomic::Ordering::SeqCst);
    query_work::capture(&store.lock().unwrap());
    let reminder = store
        .permission_reminder(Some(&snapshot.request_id))
        .unwrap();
    let queries = query_work::finish(&store.lock().unwrap());
    assert_eq!(
        reminder,
        (
            Some(snapshot.permission_mode),
            snapshot.permission_task_message.clone()
        )
    );
    assert!(
        queries
            .values()
            .all(|work| work.scans == 0 && work.sorts == 0 && work.automatic == 0),
        "{queries:?}"
    );
    assert!(
        queries.values().map(|work| work.calls).sum::<usize>() <= 7,
        "{queries:?}"
    );
    let permission = store
        .load_request_permission_state(&snapshot.request_id)
        .unwrap();
    assert_eq!(permission.permission_mode, snapshot.permission_mode);
    assert_eq!(permission.task_message, snapshot.permission_task_message);
    assert_eq!(
        permission.projection_activation,
        snapshot.history_cut.activation
    );
    assert_eq!(
        store
            .request_snapshot_body_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        reads
    );
}

#[test]
fn shared_native_configuration_corruption_is_rejected_by_scalar_full_and_retry_reads() {
    for corruption in [
        "UPDATE documents SET content=json_set(content,'$.effective_system_prompt','tampered') WHERE kind='system-prompt'",
        "UPDATE documents SET content='[]' WHERE kind='tool-catalog'",
        "DELETE FROM documents WHERE kind='system-prompt'",
    ] {
        let store = store();
        store.initialize(&[]).unwrap();
        let snapshot = configuration_snapshot(&store, 1);
        store.open_request_turn(&snapshot).unwrap();
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        store.lock().unwrap().execute_batch(corruption).unwrap();
        assert!(
            store
                .load_request_permission_state(&snapshot.request_id)
                .is_err()
        );
        assert!(
            store
                .permission_reminder(Some(&snapshot.request_id))
                .is_err()
        );
        {
            let mut connection = store.lock().unwrap();
            let transaction = connection.transaction().unwrap();
            assert!(matches!(
                require_started_request_tx(
                    &transaction,
                    store.conversation_id(),
                    &snapshot.request_id
                ),
                Err(StoreError::InvalidReference(_))
            ));
        }
        assert!(matches!(
            store.load_request_snapshot(&snapshot.request_id),
            Err(StoreError::InvalidReference(_))
        ));
        assert!(matches!(
            store.commit_model_turn_start(&[], &snapshot, Utc::now()),
            Err(StoreError::InvalidReference(_))
        ));
        assert_eq!(store.read_events(None, 32).unwrap().events.len(), 3);
    }
}

#[test]
fn configuration_write_errors_roll_back_and_corrupt_dependencies_fail_on_use() {
    for reuse in [false, true] {
        let store = store();
        store.initialize(&[]).unwrap();
        let original = configuration_snapshot(&store, 1);
        store.open_request_turn(&original).unwrap();
        if reuse {
            store
                .commit_model_turn_start(&[], &original, Utc::now())
                .unwrap();
        }
        let snapshot = configuration_snapshot(&store, if reuse { 2 } else { 1 });
        if reuse {
            open_configuration_turn(&store, &snapshot, 2);
        }
        let baseline = store.event_high_watermark().unwrap();
        let count = u64::from(reuse);
        store.lock().unwrap().execute_batch(
            "CREATE TEMP TRIGGER interrupt_start AFTER INSERT ON documents WHEN NEW.kind='request'
             BEGIN SELECT RAISE(ABORT, 'incomplete frozen request'); END;"
        ).unwrap();
        assert!(
            store
                .commit_model_turn_start(&[], &snapshot, Utc::now())
                .is_err()
        );
        assert_eq!(configuration_count(&store), (count, count));
        assert_eq!(store.event_high_watermark().unwrap(), baseline);
        store
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER interrupt_start")
            .unwrap();
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        assert_eq!(configuration_count(&store), (1, 1));
        store.lock().unwrap().execute_batch(
            "UPDATE documents SET content=json_set(content,'$.effective_system_prompt','damaged') WHERE kind='system-prompt'"
        ).unwrap();
        assert!(store.load_request_snapshot(&snapshot.request_id).is_err());
        if reuse {
            assert!(store.load_request_snapshot(&original.request_id).is_err());
        }
        assert!(
            store
                .commit_model_turn_start(&[], &snapshot, Utc::now())
                .is_err()
        );
        assert_eq!(store.event_high_watermark().unwrap(), baseline + 1);
    }
}

#[test]
fn shared_native_configuration_materialization_charges_full_payload_before_allocating_metadata() {
    let store = store();
    store
        .initialize(&[user_message(
            "native-budget-history",
            "history".repeat(64).as_str(),
        )])
        .unwrap();
    let snapshot = configuration_snapshot(&store, 1);
    store.open_request_turn(&snapshot).unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    let flat_bytes = serde_json::to_vec(&snapshot).unwrap().len();
    let metadata_bytes = encode_snapshot(&snapshot).unwrap().len();
    let normalized = stored_configuration_metadata(&store, &snapshot);
    let connection = store.lock().unwrap();
    let (_, charged) = configuration::full(&connection, &normalized, metadata_bytes).unwrap();
    assert_eq!(charged, metadata_bytes);
    REQUEST_SNAPSHOT_READ_WORK.with(|work| work.set((0, 0)));
    assert!(
        load_request_snapshot_bounded(
            &connection,
            store.conversation_id(),
            &snapshot.request_id,
            metadata_bytes - 1
        )
        .is_err()
    );
    assert_eq!(
        REQUEST_SNAPSHOT_READ_WORK.with(|work| work.replace((0, 0))),
        (1, 0)
    );
    assert!(
        load_request_snapshot_bounded(
            &connection,
            store.conversation_id(),
            &snapshot.request_id,
            flat_bytes - 1
        )
        .is_err()
    );
    assert_eq!(
        load_request_snapshot_bounded(
            &connection,
            store.conversation_id(),
            &snapshot.request_id,
            flat_bytes
        )
        .unwrap(),
        snapshot
    );
}

#[test]
fn shared_native_configuration_coherently_rehashed_invalid_types_still_fail_native_validation() {
    let deep = format!("{}0{}", "[".repeat(130), "]".repeat(130));
    let payloads = [
        r#"{"effective_system_prompt":12,"system_sections":[]}"#.to_owned(),
        r#"{"effective_system_prompt":"ok","system_sections":false}"#.to_owned(),
        r#"{"effective_system_prompt":"ok","system_sections":[],"tool_definitions":[{"id":false,"name":"x","description":"x","input_schema":{}}]}"#.to_owned(),
        r#"{"effective_system_prompt":"ok","system_sections":[],"unknown":"field"}"#.to_owned(),
        r#"{"effective_system_prompt":"ok","system_sections":[],"tool_definitions":[{"id":"x","name":"x","description":"x","input_schema":1e999}]}"#.to_owned(),
        format!(r#"{{"effective_system_prompt":"ok","system_sections":[],"tool_definitions":[{{"id":"x","name":"x","description":"x","input_schema":{deep}}}]}}"#),
    ];
    for payload in payloads {
        let store = store();
        store.initialize(&[]).unwrap();
        let snapshot = configuration_snapshot(&store, 1);
        store.open_request_turn(&snapshot).unwrap();
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        let mut metadata: serde_json::Value =
            serde_json::from_str(&stored_configuration_metadata(&store, &snapshot)).unwrap();
        let mut hash = Sha256::new();
        hash.update(b"rustx-native-request-configuration-v1\0");
        hash.update(payload.as_bytes());
        let digest = format!("{:x}", hash.finalize());
        metadata["prompt_digest"] = serde_json::json!(digest);
        let metadata = serde_json::to_string(&metadata).unwrap();
        {
            let mut connection = store.lock().unwrap();
            let input_digest = stored_input_digest(&connection, &snapshot.request_id);
            let manifest = stored_snapshot_digest(&metadata, &input_digest);
            connection
                .execute(
                    "UPDATE documents SET key=?1,content=?2 WHERE kind='system-prompt'",
                    params![digest, payload],
                )
                .unwrap();
            connection.execute("UPDATE documents SET content=json_set(content,'$.snapshot',json(?1)) WHERE kind='request'",[metadata]).unwrap();
            connection.execute("UPDATE documents SET content=json_set(content,'$.manifest_digest',?1) WHERE kind='request'",[manifest]).unwrap();
            let transaction = connection.transaction().unwrap();
            assert!(
                require_started_request_tx(
                    &transaction,
                    store.conversation_id(),
                    &snapshot.request_id
                )
                .is_err()
            );
        }
        assert!(store.load_request_snapshot(&snapshot.request_id).is_err());
        assert!(
            store
                .commit_model_turn_start(&[], &snapshot, Utc::now())
                .is_err()
        );
        assert_eq!(store.read_events(None, 32).unwrap().events.len(), 3);
    }
}

fn replace_configuration_tx(
    transaction: &Transaction<'_>,
    snapshot: &RequestSnapshot,
    payload: &str,
) {
    let mut metadata: serde_json::Value = transaction
        .query_row(
            "SELECT content->'$.snapshot' FROM documents WHERE kind='request' AND key=?1",
            [snapshot.request_id.as_str()],
            |row| row.get::<_, String>(0),
        )
        .map(|json| serde_json::from_str(&json).unwrap())
        .unwrap();
    let old = metadata["prompt_digest"].as_str().unwrap().to_owned();
    let mut hash = Sha256::new();
    hash.update(b"rustx-native-request-configuration-v1\0");
    hash.update(payload.as_bytes());
    let digest = format!("{:x}", hash.finalize());
    metadata["prompt_digest"] = serde_json::json!(digest);
    let metadata = serde_json::to_string(&metadata).unwrap();
    let input_digest = stored_input_digest(transaction, &snapshot.request_id);
    let manifest = stored_snapshot_digest(&metadata, &input_digest);
    transaction
        .execute(
            "UPDATE documents SET key=?1,content=?2 WHERE kind='system-prompt' AND key=?3",
            params![digest, payload, old],
        )
        .unwrap();
    transaction.execute("UPDATE documents SET content=json_set(content,'$.snapshot',json(?1)) WHERE kind='request' AND key=?2",params![metadata,snapshot.request_id.as_str()]).unwrap();
    transaction.execute("UPDATE documents SET content=json_set(content,'$.manifest_digest',?1) WHERE kind='request' AND key=?2",params![manifest,snapshot.request_id.as_str()]).unwrap();
}

#[test]
fn retry_follows_only_its_failed_request_without_reloading_the_snapshot() {
    let store = store();
    store.initialize(&[]).unwrap();
    let snapshot = configuration_snapshot(&store, 1);
    store.open_request_turn(&snapshot).unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    let identity = &snapshot.identity;
    let entry = |event| {
        let mut step = envelope(
            store.conversation_id(),
            "",
            Some(identity.attempt_id.clone()),
            event,
        );
        step.turn_id = Some(identity.turn.clone());
        step
    };
    let retry = |n| {
        entry(RuntimeEvent::ModelRetryScheduled {
            failed_request_id: snapshot.request_id.clone(),
            retry_number: n,
            retry_delay_ms: Some(1000),
            recovery: rustx_events::types::ModelRetryRecovery::TransientBackoff,
            retry_index: 1,
            retry_max: 3,
        })
    };
    assert!(store.append_fixture_event(retry(1)).is_err());
    let failed = store
        .append_fixture_event(entry(RuntimeEvent::ModelRequestFailed {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: identity.clone(),
            },
            request_id: snapshot.request_id.clone(),
            error: rustx_model::error::ModelError::timeout(
                rustx_model::deadline::ModelTimeoutPhase::ResponseStart,
            ),
            usage: None,
            generation: None,
        }))
        .unwrap();
    for ordinal in [0, 2] {
        assert!(store.append_fixture_event(retry(ordinal)).is_err());
    }
    let mut foreign = retry(1);
    foreign.turn_id = Some(TurnId::new("other"));
    assert!(store.append_fixture_event(foreign).is_err());
    let mut db = store.lock().unwrap();
    let tx = db.transaction().unwrap();
    REQUEST_SNAPSHOT_READ_WORK.with(|work| work.set((0, 0)));
    configuration::CONFIGURATION_DECODES.with(|work| work.set(0));
    query_work::capture(&tx);
    let scheduled = persist_event_tx(
        store.connection_owner(),
        &WriteTx::detached(&tx),
        store.conversation_id(),
        retry(1),
    )
    .unwrap();
    let queries = query_work::finish(&tx);
    assert_eq!(scheduled.event.sequence, failed.sequence + 1);
    assert_eq!(
        REQUEST_SNAPSHOT_READ_WORK.with(std::cell::Cell::get),
        (0, 0)
    );
    assert_eq!(
        configuration::CONFIGURATION_DECODES.with(std::cell::Cell::get),
        0
    );
    assert!(
        !queries
            .keys()
            .any(|sql| sql.contains("request_documents") || sql.contains("documents"))
    );
}

#[test]
fn native_request_transaction_validation_rechecks_direct_sql_bytes_and_storage_type() {
    for mutation in [
        "UPDATE documents SET content=' '||content WHERE kind='system-prompt'",
        "DELETE FROM documents WHERE kind='system-prompt'",
    ] {
        let store = store();
        store.initialize(&[]).unwrap();
        let snapshot = configuration_snapshot(&store, 1);
        store.open_request_turn(&snapshot).unwrap();
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id)
            .unwrap();
        transaction
            .execute_batch("PRAGMA ignore_check_constraints=ON")
            .unwrap();
        transaction.execute_batch(mutation).unwrap();
        assert!(
            require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id)
                .is_err(),
            "{mutation}"
        );
    }
}

#[test]
fn native_request_transaction_validation_rejects_coherently_rehashed_invalid_configuration() {
    for payload in [
        r#"{"effective_system_prompt":false,"system_sections":[]}"#,
        r#"{"effective_system_prompt":"ok","system_sections":[],"tool_definitions":{},"extra":0}"#,
        r#"{"effective_system_prompt":"ok","system_sections":[],"tool_definitions":[{"id":false,"name":"x","description":"x","input_schema":{}}]}"#,
    ] {
        let store = store();
        store.initialize(&[]).unwrap();
        let snapshot = configuration_snapshot(&store, 1);
        store.open_request_turn(&snapshot).unwrap();
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        let (original, _, _) =
            require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id)
                .unwrap();
        replace_configuration_tx(&transaction, &snapshot, payload);
        assert!(
            require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id)
                .is_err(),
            "{payload}"
        );
        assert_eq!(
            original.effective_system_prompt,
            snapshot.effective_system_prompt
        );
    }
}

#[test]
fn native_request_transaction_validation_refreshes_valid_changed_configuration_and_new_transactions()
 {
    let store = store();
    store.initialize(&[]).unwrap();
    let snapshot = configuration_snapshot(&store, 1);
    store.open_request_turn(&snapshot).unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    configuration::CONFIGURATION_DECODES.with(|work| work.set(0));
    {
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        let (original, _, _) =
            require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id)
                .unwrap();
        let mut payload: serde_json::Value = transaction
            .query_row(
                "SELECT content FROM documents WHERE kind='system-prompt'",
                [],
                |row| row.get::<_, String>(0),
            )
            .map(|json| serde_json::from_str(&json).unwrap())
            .unwrap();
        payload["effective_system_prompt"] =
            serde_json::json!("changed valid frozen configuration 水");
        replace_configuration_tx(
            &transaction,
            &snapshot,
            &serde_json::to_string(&payload).unwrap(),
        );
        let (changed, _, _) =
            require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id)
                .unwrap();
        assert_eq!(
            changed.effective_system_prompt,
            "changed valid frozen configuration 水"
        );
        assert_eq!(
            original.effective_system_prompt,
            snapshot.effective_system_prompt
        );
        assert_eq!(
            configuration::CONFIGURATION_DECODES.with(std::cell::Cell::get),
            2
        );
    }
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    let (original, _, _) =
        require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id)
            .unwrap();
    assert_eq!(
        original.effective_system_prompt,
        snapshot.effective_system_prompt
    );
    assert_eq!(
        configuration::CONFIGURATION_DECODES.with(std::cell::Cell::get),
        3
    );
}

#[test]
fn old_request_store_is_rejected_before_reconstruction_or_observation() {
    #[derive(Debug)]
    struct RejectedRecovery;
    impl OwnershipLock for RejectedRecovery {
        fn ownership_mutation(&self) -> std::io::Result<Box<dyn std::any::Any + Send>> {
            panic!("rejected recovery must not acquire a mutation guard")
        }
    }

    fn recover(id: ConversationId, path: &std::path::Path) -> Result<Session, StoreError> {
        Session::recover_existing(id, path, Arc::new(RejectedRecovery))
    }

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("old-request.sqlite");
    let id = ConversationId::generate();
    let store = Session::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let snapshot = configuration_snapshot(&store, 1);
    store.open_request_turn(&snapshot).unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    {
        let db = store.lock().unwrap();
        db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )
        .unwrap();
        assert_eq!(
            db.execute(
                "UPDATE documents SET content=json_remove(content,'$.snapshot.tool_mode')
             WHERE kind='request' AND json_type(content,'$.snapshot.tool_mode') IS NOT NULL",
                [],
            )
            .unwrap(),
            1
        );
        db.pragma_update(None, "user_version", 0).unwrap();
    }
    drop(store);
    let wal = directory.path().join("old-request.sqlite-wal");
    let main_before = std::fs::read(&path).unwrap();
    let wal_before = std::fs::read(&wal).unwrap();
    assert!(
        wal_before.len() > 32,
        "expected frames beyond the WAL header"
    );
    for open in [
        Session::open,
        Session::open_existing,
        Session::open_for_archive,
        recover,
    ] {
        let Err(error) = open(id.clone(), &path) else {
            panic!("admitted a store without a frozen tool mode");
        };
        assert!(
            error
                .to_string()
                .contains("Unsupported Session store format 0"),
            "{error}"
        );
        assert!(
            std::fs::read(&path).unwrap() == main_before,
            "database changed"
        );
        assert!(std::fs::read(&wal).unwrap() == wal_before, "WAL changed");
    }
}

#[test]
fn current_tool_presentation_reads_one_snapshot_and_rechecks_catalog_bytes() {
    let store = store();
    store.initialize(&[]).unwrap();
    assert!(store.tool_presentation().unwrap().is_none());
    let snapshot = configuration_snapshot(&store, 1);
    store.open_request_turn(&snapshot).unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    query_work::capture(&store.lock().unwrap());
    let presentation = store.tool_presentation().unwrap().unwrap();
    let queries = query_work::finish(&store.lock().unwrap());
    assert_eq!(presentation.declarations.tools, snapshot.tool_definitions);
    assert_eq!(queries.values().map(|work| work.calls).sum::<usize>(), 1);
    assert!(queries.values().all(|work| {
        work.rows == 1 && work.scans == 0 && work.sorts == 0 && work.automatic == 0
    }));
    for mutation in [
        "UPDATE documents SET content=' '||content WHERE kind='tool-catalog'",
        "DELETE FROM documents WHERE kind='tool-catalog'",
    ] {
        store.lock().unwrap().execute_batch(mutation).unwrap();
        assert!(store.tool_presentation().is_err());
        assert_eq!(store.code_mode_state().unwrap(), snapshot.code_mode);
    }
}

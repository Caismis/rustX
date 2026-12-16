fn configuration_snapshot(store: &SqliteConversationStore, turn: u32) -> RequestSnapshot {
    let mut snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
    snapshot.identity.turn = TurnId::new(turn.to_string());
    snapshot.request_id = snapshot.identity.request_id();
    snapshot.provisional_message_id = snapshot.identity.provisional_message_id();
    snapshot.effective_system_prompt = "frozen prompt 水🙂\\\"\n".repeat(512);
    snapshot.tool_definitions = (0..2).map(|index| rustx_types::tools::types::ModelToolDefinition {
        id: ToolId::new(format!("native-shared-{index}")),
        name: format!("native_shared_{index}"),
        description: "exact tool description".repeat(128),
        input_schema: serde_json::json!({"type":"object", "properties":{"opaque":{"default":[null,true,-0.0,u64::MAX],"description":"schema 水🙂".repeat(512)}}}).into(),
    }).collect();
    snapshot.system_sections = ["first", "second"]
        .map(|name| rustx_types::context::assembly::AcceptedSystemSection {
            lane: rustx_types::context::assembly::SystemSectionLane::CoreRuntimeIdentity,
            contributor: rustx_types::runtime::identity::ContextContributorIdentity::Native(
                rustx_types::runtime::identity::NativeContextContributor::CoreSystemIdentity,
            ),
            content: format!("{name} 水🙂"),
        })
        .to_vec();
    freeze_test_input(store, &mut snapshot, &[]);
    snapshot
}
fn configuration_count(store: &SqliteConversationStore) -> (u64, u64) {
    store.lock().unwrap().query_row(
        "SELECT count(*) FILTER (WHERE kind='system-prompt'), count(*) FILTER (WHERE kind='tool-catalog') FROM document_revisions",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap()
}
fn stored_configuration_metadata(
    store: &SqliteConversationStore,
    snapshot: &RequestSnapshot,
) -> String {
    store
        .lock()
        .unwrap()
        .query_row(
            "SELECT content->'$.snapshot' FROM document_revisions WHERE kind='request' AND key=?1",
            [snapshot.request_id.as_str()],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn shared_native_configuration_reuses_exact_bytes_and_preserves_scalar_validation() {
    let store = store();
    store
        .initialize(&[user_message("shared-original", "history")])
        .unwrap();
    let first = configuration_snapshot(&store, 1);
    store
        .commit_model_turn_start(&[], &first, Utc::now())
        .unwrap();
    let mut second = configuration_snapshot(&store, 2);
    // Opaque invocation changes stay per-request; no duplicate model identity
    // or dependence on the current config is introduced by sharing tools.
    second.invocation.model = "different-model".into();
    second.invocation.request_params.insert(
        "opaque".into(),
        serde_json::json!({"null":null,"large":u64::MAX}),
    );
    freeze_test_input(&store, &mut second, &[]);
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
                .is_ok()
        );
    }
    assert_eq!(configuration_count(&store), (1, 1));
}

#[test]
fn shared_native_configuration_changed_prompt_and_order_remain_exact_after_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shared-config.sqlite");
    let conversation = ConversationId::generate();
    let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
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
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        snapshots.push(snapshot);
    }
    assert_eq!(configuration_count(&store), (3, 2));
    drop(store);
    let store = SqliteConversationStore::open(conversation, &path).unwrap();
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
    let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
    store
        .initialize(&[user_message("shared-original", "history")])
        .unwrap();
    let mut snapshot = configuration_snapshot(&store, 1);
    snapshot.permission_mode = rustx_types::runtime::types::ApprovalMode::Automatic;
    snapshot.permission_task_message = Some(MessageId::new("shared-original"));
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    let (snapshot_json, configuration_json): (String, String) = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT r.content->'$.snapshot', c.content FROM document_revisions r LEFT JOIN document_revisions c ON c.scope=r.scope AND c.kind='system-prompt' AND c.key=r.content->>'$.snapshot.prompt_digest' WHERE r.kind='request' AND r.key=?1",
            [snapshot.request_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let stored: serde_json::Value = serde_json::from_str(&snapshot_json).unwrap();
    assert_eq!(stored["permission_mode"], "automatic");
    assert_eq!(stored["permission_task_message"], "shared-original");
    assert_ne!(
        stored["permission_mode"],
        rustx_types::runtime::types::ApprovalMode::default().as_str()
    );
    assert!(
        !configuration_json.contains("permission_mode")
            && !configuration_json.contains("permission_task_message"),
        "shared configuration must not store per-request permission facts"
    );
    drop(store);
    let store = SqliteConversationStore::open(conversation, &path).unwrap();
    let loaded = store.load_request_snapshot(&snapshot.request_id).unwrap();
    assert_eq!(loaded.permission_mode, snapshot.permission_mode);
    assert_eq!(
        loaded.permission_task_message,
        snapshot.permission_task_message
    );
    assert_eq!(loaded, snapshot);
    let reads = store.request_snapshot_body_reads.load(std::sync::atomic::Ordering::SeqCst);
    let permission = store.load_request_permission_state(&snapshot.request_id).unwrap();
    assert_eq!(permission.permission_mode, snapshot.permission_mode);
    assert_eq!(permission.task_message, snapshot.permission_task_message);
    assert_eq!(permission.projection_activation, snapshot.history_cut.activation);
    assert_eq!(store.request_snapshot_body_reads.load(std::sync::atomic::Ordering::SeqCst), reads);
}

#[test]
fn shared_native_configuration_corruption_is_rejected_by_scalar_full_and_retry_reads() {
    for corruption in [
        "UPDATE document_revisions SET content=json_set(content,'$.effective_system_prompt','tampered') WHERE kind='system-prompt'",
        "UPDATE document_revisions SET content='[]' WHERE kind='tool-catalog'",
        "DELETE FROM document_revisions WHERE kind='system-prompt'",
    ] {
        let store = store();
        store.initialize(&[]).unwrap();
        let snapshot = configuration_snapshot(&store, 1);
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        store.lock().unwrap().execute_batch(corruption).unwrap();
        assert!(store.load_request_permission_state(&snapshot.request_id).is_err());
        {
            let mut connection = store.lock().unwrap();
            let transaction = connection.transaction().unwrap();
            assert!(matches!(
                require_started_request_tx(
                    &transaction,
                    store.conversation_id(),
                    &snapshot.request_id
                ),
                Err(ConversationStoreError::InvalidReference(_))
            ));
        }
        assert!(matches!(
            store.load_request_snapshot(&snapshot.request_id),
            Err(ConversationStoreError::InvalidReference(_))
        ));
        assert!(matches!(
            store.commit_model_turn_start(&[], &snapshot, Utc::now()),
            Err(ConversationStoreError::InvalidReference(_))
        ));
        assert_eq!(store.read_events(None, 32).unwrap().events.len(), 1);
    }
}

#[test]
fn shared_native_configuration_fresh_trigger_mutation_rolls_back_the_configuration_and_start() {
    let store = store();
    store.initialize(&[]).unwrap();
    let snapshot = configuration_snapshot(&store, 1);
    store.lock().unwrap().execute_batch("CREATE TEMP TRIGGER mutate_shared_config AFTER INSERT ON document_revisions WHEN NEW.kind='request' BEGIN UPDATE document_revisions SET content=json_set(content,'$.effective_system_prompt','changed after insertion') WHERE kind='system-prompt'; END;").unwrap();
    assert!(matches!(
        store.commit_model_turn_start(&[], &snapshot, Utc::now()),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert_eq!(configuration_count(&store), (0, 0));
    assert_eq!(store.read_events(None, 32).unwrap().events, [] as [rustx_types::events::types::RuntimeEventEnvelope; 0]);
    store
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER mutate_shared_config")
        .unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    let second = configuration_snapshot(&store, 2);
    store.lock().unwrap().execute_batch("CREATE TEMP TRIGGER mutate_existing_shared_config AFTER INSERT ON document_revisions WHEN NEW.kind='request' BEGIN UPDATE document_revisions SET content=json_set(content,'$.effective_system_prompt','changed reused configuration') WHERE kind='system-prompt'; END;").unwrap();
    assert!(
        store
            .commit_model_turn_start(&[], &second, Utc::now())
            .is_err()
    );
    assert_eq!(configuration_count(&store), (1, 1));
    assert_eq!(
        store.load_request_snapshot(&snapshot.request_id).unwrap(),
        snapshot
    );
    assert!(store.load_request_snapshot(&second.request_id).is_err());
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
                    "UPDATE document_revisions SET key=?1,content=?2 WHERE kind='system-prompt'",
                    params![digest, payload],
                )
                .unwrap();
            connection.execute("UPDATE document_revisions SET content=json_set(content,'$.snapshot',json(?1)) WHERE kind='request'",[metadata]).unwrap();
            connection.execute("UPDATE document_revisions SET content=json_set(content,'$.manifest_digest',?1) WHERE kind='request'",[manifest]).unwrap();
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
        assert_eq!(store.read_events(None, 32).unwrap().events.len(), 1);
    }
}


fn replace_configuration_tx(
    transaction: &Transaction<'_>,
    snapshot: &RequestSnapshot,
    payload: &str,
) {
    let mut metadata: serde_json::Value = transaction.query_row(
        "SELECT content->'$.snapshot' FROM document_revisions WHERE kind='request' AND key=?1",
        [snapshot.request_id.as_str()], |row| row.get::<_, String>(0),
    ).map(|json| serde_json::from_str(&json).unwrap()).unwrap();
    let old = metadata["prompt_digest"].as_str().unwrap().to_owned();
    let mut hash = Sha256::new();
    hash.update(b"rustx-native-request-configuration-v1\0");
    hash.update(payload.as_bytes());
    let digest = format!("{:x}", hash.finalize());
    metadata["prompt_digest"] = serde_json::json!(digest);
    let metadata = serde_json::to_string(&metadata).unwrap();
    let input_digest = stored_input_digest(transaction, &snapshot.request_id);
    let manifest = stored_snapshot_digest(&metadata, &input_digest);
    transaction.execute(
        "UPDATE documents SET key_value=?1 WHERE kind='system-prompt' AND key_value=?2",
        params![digest,old],
    ).unwrap();
    transaction.execute(
        "UPDATE document_revisions SET key=?1,content=?2 WHERE kind='system-prompt' AND key=?3",
        params![digest,payload,old],
    ).unwrap();
    transaction.execute("UPDATE document_revisions SET content=json_set(content,'$.snapshot',json(?1)) WHERE kind='request' AND key=?2",params![metadata,snapshot.request_id.as_str()]).unwrap();
    transaction.execute("UPDATE document_revisions SET content=json_set(content,'$.manifest_digest',?1) WHERE kind='request' AND key=?2",params![manifest,snapshot.request_id.as_str()]).unwrap();
}

#[test]
fn native_request_transaction_validation_reuses_exact_typed_ownership_and_live_sequences() {
    let store = store();
    store.initialize(&[]).unwrap();
    let snapshot = configuration_snapshot(&store, 1);
    store.commit_model_turn_start(&[], &snapshot, Utc::now()).unwrap();
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    let bytes: usize = transaction.query_row("SELECT sum(octet_length(content)) FROM document_revisions WHERE kind IN ('system-prompt','tool-catalog')", [], |row| row.get(0)).unwrap();
    configuration::CONFIGURATION_DECODES.with(|work| work.set(0));
    configuration::CONFIGURATION_READ_WORK.with(|work| work.set((0, 0)));
    configuration::CONFIGURATION_BYTE_PROBES.with(|work| work.set(0));
    let mut validation = configuration::Validation::new(&transaction);
    let (first, started, completed) = require_started_request_with_validation(&mut validation, store.conversation_id(), &snapshot.request_id).unwrap();
    assert!(completed.is_none());
    for _ in 0..3 {
        let (again, actual_started, completed) = require_started_request_with_validation(&mut validation, store.conversation_id(), &snapshot.request_id).unwrap();
        assert!(Arc::ptr_eq(&first.0, &again.0));
        assert_eq!(actual_started, started);
        assert!(completed.is_none());
        assert_eq!(serde_json::to_string(&again.tool_definitions).unwrap(), serde_json::to_string(&snapshot.tool_definitions).unwrap());
        assert_eq!(again.effective_system_prompt, snapshot.effective_system_prompt);
    }
    assert_eq!(configuration::CONFIGURATION_DECODES.with(std::cell::Cell::get), 1);
    // Payload bytes delivered to Rust, not SQLite page reads: exact SQL byte
    // comparisons still inspect the current cell on all three reuses.
    assert_eq!(configuration::CONFIGURATION_READ_WORK.with(std::cell::Cell::get), (1, bytes));
    assert_eq!(configuration::CONFIGURATION_BYTE_PROBES.with(std::cell::Cell::get), 3);
}

#[test]
fn native_request_transaction_validation_rechecks_direct_sql_bytes_and_storage_type() {
    for mutation in [
        "UPDATE document_revisions SET content=' '||content WHERE kind='system-prompt'",

        "DELETE FROM document_revisions WHERE kind='system-prompt'",
    ] {
        let store = store();
        store.initialize(&[]).unwrap();
        let snapshot = configuration_snapshot(&store, 1);
        store.commit_model_turn_start(&[], &snapshot, Utc::now()).unwrap();
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        let mut validation = configuration::Validation::new(&transaction);
        require_started_request_with_validation(&mut validation, store.conversation_id(), &snapshot.request_id).unwrap();
        // Deliberate storage corruption must reach the native reader even
        // though ordinary writes cannot violate the TEXT storage constraint.
        transaction.execute_batch("PRAGMA ignore_check_constraints=ON").unwrap();
        transaction.execute_batch(mutation).unwrap();
        assert!(require_started_request_with_validation(&mut validation, store.conversation_id(), &snapshot.request_id).is_err(), "{mutation}");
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
        store.commit_model_turn_start(&[], &snapshot, Utc::now()).unwrap();
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        let mut validation = configuration::Validation::new(&transaction);
        let (original, _, _) = require_started_request_with_validation(&mut validation, store.conversation_id(), &snapshot.request_id).unwrap();
        replace_configuration_tx(&transaction, &snapshot, payload);
        assert!(require_started_request_with_validation(&mut validation, store.conversation_id(), &snapshot.request_id).is_err(), "{payload}");
        assert_eq!(original.effective_system_prompt, snapshot.effective_system_prompt);
        assert!(require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id).is_err());
    }
}

#[test]
fn native_request_transaction_validation_refreshes_valid_changed_configuration_and_new_transactions() {
    let store = store();
    store.initialize(&[]).unwrap();
    let snapshot = configuration_snapshot(&store, 1);
    store.commit_model_turn_start(&[], &snapshot, Utc::now()).unwrap();
    configuration::CONFIGURATION_DECODES.with(|work| work.set(0));
    {
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        let mut validation = configuration::Validation::new(&transaction);
        let (original, _, _) = require_started_request_with_validation(&mut validation, store.conversation_id(), &snapshot.request_id).unwrap();
        let mut payload: serde_json::Value = transaction.query_row("SELECT content FROM document_revisions WHERE kind='system-prompt'", [], |row| row.get::<_, String>(0)).map(|json| serde_json::from_str(&json).unwrap()).unwrap();
        payload["effective_system_prompt"] = serde_json::json!("changed valid frozen configuration 水");
        replace_configuration_tx(&transaction, &snapshot, &serde_json::to_string(&payload).unwrap());
        let (changed, _, _) = require_started_request_with_validation(&mut validation, store.conversation_id(), &snapshot.request_id).unwrap();
        assert!(!Arc::ptr_eq(&original.0, &changed.0));
        assert_eq!(changed.effective_system_prompt, "changed valid frozen configuration 水");
        assert_eq!(original.effective_system_prompt, snapshot.effective_system_prompt);
        assert_eq!(configuration::CONFIGURATION_DECODES.with(std::cell::Cell::get), 2);
        // Rollback must not lend that changed configuration to the next scope.
    }
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    let (original, _, _) = require_started_request_with_validation(&mut configuration::Validation::new(&transaction), store.conversation_id(), &snapshot.request_id).unwrap();
    assert_eq!(original.effective_system_prompt, snapshot.effective_system_prompt);
    assert_eq!(configuration::CONFIGURATION_DECODES.with(std::cell::Cell::get), 3);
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

    fn recover(id: ConversationId, path: &std::path::Path) -> Result<SqliteConversationStore, ConversationStoreError> {
        SqliteConversationStore::recover_existing(id, path, Arc::new(RejectedRecovery))
    }

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("old-request.sqlite");
    let id = ConversationId::generate();
    let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let snapshot = configuration_snapshot(&store, 1);
    store.commit_model_turn_start(&[], &snapshot, Utc::now()).unwrap();
    {
        let db = store.lock().unwrap();
        db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        ).unwrap();
        assert_eq!(db.execute(
            "UPDATE document_revisions SET content=json_remove(content,'$.snapshot.tool_mode')
             WHERE kind='request' AND json_type(content,'$.snapshot.tool_mode') IS NOT NULL",
            [],
        ).unwrap(), 1);
        db.pragma_update(None, "user_version", 0).unwrap();
    }
    drop(store);
    let wal = directory.path().join("old-request.sqlite-wal");
    let main_before = std::fs::read(&path).unwrap();
    let wal_before = std::fs::read(&wal).unwrap();
    assert!(wal_before.len() > 32, "expected frames beyond the WAL header");
    for open in [
        SqliteConversationStore::open,
        SqliteConversationStore::open_existing,
        SqliteConversationStore::open_for_archive,
        recover,
    ] {
        let Err(error) = open(id.clone(), &path) else {
            panic!("admitted a store without a frozen tool mode");
        };
        assert!(error.to_string().contains("Unsupported Session store format 0"), "{error}");
        assert!(std::fs::read(&path).unwrap() == main_before, "database changed");
        assert!(std::fs::read(&wal).unwrap() == wal_before, "WAL changed");
    }
}

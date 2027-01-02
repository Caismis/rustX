//! Schema open and checkpointing regressions of the SQLite store.

use crate::sqlite::schema::*;
use crate::sqlite::test_support::*;
use crate::sqlite::*;

use rusqlite::Connection;
use rustx_identity::{AttemptId, ConversationId, TurnId};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn wal_management_head_is_one_snapshot_while_another_writer_commits() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::generate();
    let writer = Arc::new(Session::open(id.clone(), &path).unwrap());
    let reader = Session::open_existing(id, &path).unwrap();
    let initial = reader.load_head().unwrap();
    let observed = Arc::new(AtomicBool::new(false));
    let committed = observed.clone();
    let competing = writer.clone();
    *reader.head_read_probe.lock().unwrap() = Some(Box::new(move || {
        let accepted = competing
            .accept_inbound(draft("during read snapshot"))
            .unwrap();
        competing
            .adopt_pending_batch(accepted.sequence, None)
            .unwrap();
        committed.store(true, Ordering::SeqCst);
    }));
    assert_eq!(reader.load_head().unwrap(), initial);
    assert!(
        observed.load(Ordering::SeqCst),
        "the interleaving gate must execute"
    );
    assert_eq!(reader.load_head().unwrap(), writer.load_head().unwrap());
    assert_eq!(reader.load_head().unwrap().active_message_ids.len(), 1);
}

#[test]
fn fresh_and_reopened_stores_use_the_record_tables() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let conversation = ConversationId::generate();
    let check = |store: &Session| {
        let connection = store.lock().unwrap();
        let tables = connection
            .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            tables,
            [
                "auxiliary_submissions",
                "background_jobs",
                "branch_marks",
                "branch_terminals",
                "checkpoint_pages",
                "checkpoints",
                "code_mode_stores",
                "compaction_completions",
                "content_pages",
                "conversations",
                "documents",
                "entries",
                "event_aliases",
                "event_refs",
                "human_marks",
                "inherited_turns",
                "lifecycle_terminals",
                "output_chunks",
                "programmatic_controls",
                "programmatic_events",
                "request_images",
                "session_records",
                "submissions",
                "tasks",
                "todo_marks",
                "tool_call_refs",
                "tool_events",
                "tool_owners",
                "tool_results",
                "trace_anchors",
                "turn_anchors",
                "turn_prompts",
                "turns",
                "unavailable_observations",
            ]
        );
    };
    let store = Session::open(conversation.clone(), &path).unwrap();
    check(&store);
    store.initialize(&[]).unwrap();
    drop(store);
    let reopened = Session::open_existing(conversation, &path).unwrap();
    assert!(reopened.is_initialized().unwrap());
    check(&reopened);
}

#[test]
fn session_file_keeps_conversation_records_and_wire_sequences_isolated() {
    use crate::records::{documents, tasks};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let first_id = ConversationId::generate();
    let second_id = ConversationId::generate();
    let first = Session::open(first_id.clone(), &path).unwrap();
    assert!(Session::open_existing(second_id.clone(), &path).is_err());
    let second = Session::open(second_id.clone(), &path).unwrap();
    first.initialize(&[]).unwrap();
    second.initialize(&[]).unwrap();

    let append = |store: &Session, id: &ConversationId| {
        let mut event = envelope(id, "shared-alias", None, RuntimeEvent::TurnStarted);
        event.turn_id = Some(TurnId::new("1"));
        store.append_fixture_event(event).unwrap()
    };
    let first_event = append(&first, &first_id);
    let second_event = append(&second, &second_id);
    assert_eq!(first_event.sequence, 1);
    assert_eq!(second_event.sequence, 1);
    assert_eq!(first_event.conversation_id, first_id);
    assert_eq!(second_event.conversation_id, second_id);

    for (store, id, value) in [
        (&first, &first_id, "first"),
        (&second, &second_id, "second"),
    ] {
        let mut connection = store.lock().unwrap();
        let tx = connection.transaction().unwrap();
        tasks::create_task(&tx, id, "task", "same-key", tasks::PENDING, None, &value).unwrap();
        tx.execute(
            "INSERT INTO submissions(conversation_id,channel,correlation,status,record)
            VALUES(rustx_conversation_row(),'hook','same-key','queued',json_quote(?1))",
            [value],
        )
        .unwrap();
        documents::create_document_base(
            &tx,
            id.as_str(),
            "doc",
            "same-key",
            None,
            &format!("\"{value}\""),
        )
        .unwrap();
        tx.commit().unwrap();
    }
    drop((first, second));

    for (event, value) in [(first_event, "first"), (second_event, "second")] {
        let id = event.conversation_id.clone();
        let reopened = Session::open_existing(id.clone(), &path).unwrap();
        assert_eq!(reopened.read_events(None, 4).unwrap().events, [event]);
        let connection = reopened.lock().unwrap();
        let expected = format!("\"{value}\"");
        assert_eq!(
            tasks::read_task(&connection, &id, "task", "same-key")
                .unwrap()
                .unwrap()
                .record,
            expected
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT record FROM submissions WHERE conversation_id=rustx_conversation_row()
                AND channel='hook' AND correlation='same-key'",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            expected
        );
        assert_eq!(
            documents::read_document(&connection, id.as_str(), "doc", "same-key")
                .unwrap()
                .unwrap()
                .content,
            expected
        );
    }
}

#[test]
fn file_writer_uses_normal_wal_with_4096_byte_pages() {
    let directory = tempfile::tempdir().unwrap();
    let store = Session::open(
        ConversationId::generate(),
        &directory.path().join("wal-policy.sqlite"),
    )
    .unwrap();
    let connection = store.conn.lock().unwrap();
    let journal: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    let version: String = connection
        .query_row("SELECT sqlite_version()", [], |row| row.get(0))
        .unwrap();
    assert_eq!(journal, "wal");
    for (sql, expected) in [
        ("PRAGMA synchronous", 1),
        ("PRAGMA cache_size", -2000),
        ("PRAGMA page_size", 4096),
        ("PRAGMA wal_autocheckpoint", 1000),
    ] {
        let actual: i64 = connection.query_row(sql, [], |row| row.get(0)).unwrap();
        assert_eq!(actual, expected, "{sql}");
    }
    eprintln!("SQLite {version} WAL/NORMAL, 4096-byte pages, 1000-frame autocheckpoint");
}

#[test]
fn accepted_writer_still_checkpoints_on_close() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("accepted.sqlite");
    let wal = directory.path().join("accepted.sqlite-wal");
    let id = ConversationId::generate();
    let store = Session::open(id, &path).unwrap();
    store.conn.lock().unwrap().execute_batch("PRAGMA wal_checkpoint(TRUNCATE); UPDATE conversations SET record=json_set(record,'$.mutation',(record->>'$.mutation')+1) WHERE rowid=1").unwrap();
    assert!(std::fs::metadata(&wal).unwrap().len() > 0);
    drop(store);
    assert!(
        !wal.exists(),
        "last accepted writer should checkpoint on close"
    );
}

#[test]
#[allow(unsafe_code)]
fn physical_pages_preserve_blob_limits_and_overflow_payloads() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("overflow.sqlite");
    let store = Session::open(ConversationId::generate(), &path).unwrap();
    let connection = store.conn.lock().unwrap();
    let length_limit = unsafe {
        rusqlite::ffi::sqlite3_limit(connection.handle(), rusqlite::ffi::SQLITE_LIMIT_LENGTH, -1)
    };
    assert!(length_limit > 64 * 1024 * 1024 + 4096);
    let header = vec![b'h'; 16 * 1024];
    let body = serde_json::json!({"text":"水".repeat(64 * 1024)}).to_string();
    connection.execute("INSERT INTO entries(wire_conversation_id,id,context,kind,at,message_ordinal,record,header_json) SELECT key,1,1,'message',0,1,json_object('id','large-message','message_ordinal',1,'message',json(?1)),?2 FROM conversations WHERE rowid=1", rusqlite::params![body,header]).unwrap();
    let restored_header: Vec<u8> = connection
        .query_row(
            "SELECT header_json FROM entries WHERE id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let restored_body: String = connection
        .query_row(
            "SELECT record->>'$.message' FROM entries WHERE message_ordinal=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(restored_header, header);
    assert_eq!(restored_body, body);
    assert!(
        connection
            .execute(
                "UPDATE entries SET header_json=?1 WHERE id=1",
                [vec![0u8; 16 * 1024 + 1]]
            )
            .is_err()
    );
    let overflow: i64 = connection
        .query_row(
            "SELECT count(*) FROM dbstat WHERE name='entries' AND pagetype='overflow'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(overflow > 0);
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    drop(connection);
    drop(store);
    let reopened = Connection::open(path).unwrap();
    let restored: (Vec<u8>, String) = reopened
        .query_row(
            "SELECT header_json,record->>'$.message' FROM entries WHERE id=1 AND message_ordinal=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(restored, (header, body));
}

#[test]
fn checkpoint_window_preserves_a_slow_reader_and_closes_cleanly() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("slow-reader.sqlite");
    let id = ConversationId::generate();
    let writer = Session::open(id.clone(), &path).unwrap();
    let accepted = writer.accept_inbound(draft("initial")).unwrap();
    writer.adopt_pending_batch(accepted.sequence, None).unwrap();
    let reader = Connection::open(&path).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let count = || {
        reader
            .query_row("SELECT COUNT(message_ordinal) FROM entries", [], |row| {
                row.get::<_, u64>(0)
            })
            .unwrap()
    };
    assert_eq!(count(), 1);
    let body = "x".repeat(64 * 1024);
    for _ in 0..32 {
        let accepted = writer.accept_inbound(draft(&body)).unwrap();
        writer.adopt_pending_batch(accepted.sequence, None).unwrap();
    }
    assert_eq!(count(), 1, "the reader keeps its original snapshot");
    let head = writer.load_head().unwrap();
    assert_eq!(head.active_message_ids.len(), 33);
    {
        let connection = writer.conn.lock().unwrap();
        let (_, frames, checkpointed): (u64, u64, u64) = connection
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert!(
            frames > 1000,
            "a reader can retain WAL beyond the threshold"
        );
        assert!(checkpointed < frames);
    }
    reader.execute_batch("ROLLBACK").unwrap();
    assert_eq!(count(), 33);
    {
        let connection = writer.conn.lock().unwrap();
        let checkpoint: (u64, u64, u64) = connection
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!(checkpoint, (0, 0, 0));
    }
    drop(reader);
    drop(writer);
    let reopened = Session::open_existing(id, &path).unwrap();
    assert_eq!(reopened.load_head().unwrap(), head);
}

#[test]
#[allow(clippy::too_many_lines)]
fn trace_schema_indexes_are_required_and_queries_use_them() {
    use crate::presentation::{FactQuery, FactScope};
    let id = ConversationId::new("conv_ab18a567-5190-73a5-8156-2e8693be6392");
    let store = Session::in_memory(id).unwrap();
    let connection = store.conn.lock().unwrap();
    let scopes = [
        (FactScope::All, "SEARCH e USING INDEX entries_kind"),
        (
            FactScope::AgentRequest,
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND scope_kind=? AND ref_key=? AND kind_code=?",
        ),
        (
            FactScope::Attempt(AttemptId::new("a")),
            "SEARCH e USING INDEX entries_attempt_seq",
        ),
        (
            FactScope::Step(AttemptId::new("a"), TurnId::new("1")),
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND scope_kind=? AND ref_key=? AND kind_code=?",
        ),
        (
            FactScope::Request("r".into()),
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND scope_kind=? AND ref_key=? AND kind_code=?",
        ),
        (
            FactScope::Compaction(rustx_identity::CompactionOperationId::new("o")),
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND scope_kind=? AND ref_key=? AND kind_code=?",
        ),
        (
            FactScope::Message("m".into()),
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND scope_kind=? AND ref_key=? AND kind_code=?",
        ),
        (
            FactScope::ContextReading,
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND scope_kind=? AND ref_key=? AND kind_code=?",
        ),
        (
            FactScope::ToolCall {
                call_id: "c".into(),
                attempt: Some(AttemptId::new("a")),
                turn: Some(TurnId::new("1")),
            },
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND call_id=? AND attempt_key=? AND turn_key=? AND kind_code=?",
        ),
        (
            FactScope::Execution("e".into()),
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND scope_kind=? AND ref_key=? AND kind_code=?",
        ),
        (
            FactScope::Subagent("s".into()),
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND scope_kind=? AND ref_key=? AND kind_code=?",
        ),
        (
            FactScope::Workflow("w".into()),
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND scope_kind=? AND ref_key=? AND kind_code=?",
        ),
        (
            FactScope::Interaction("i".into()),
            "SEARCH r USING PRIMARY KEY (conversation_id=? AND scope_kind=? AND ref_key=? AND kind_code=?",
        ),
    ];
    for (scope, needle) in scopes {
        for ascending in [false, true] {
            let query = FactQuery {
                scope: scope.clone(),
                kinds: vec!["attempt_started", "turn_started"],
                before: Some(99),
                after: 2,
                ascending,
                through: 100,
                limit: 32,
            };
            for (sql, params) in presentation_statements(&query).unwrap() {
                let plan = connection
                    .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                    .unwrap()
                    .query_map(rusqlite::params_from_iter(params), |row| {
                        row.get::<_, String>(3)
                    })
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap()
                    .join("\n");
                assert!(plan.contains(needle), "{plan}");
                assert!(
                    !plan.contains("SCAN ") && !plan.contains("TEMP B-TREE"),
                    "{plan}"
                );
            }
        }
    }
}

#[test]
fn rejected_identity_does_not_checkpoint_on_close() {
    use rusqlite::config::DbConfig;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rejected.sqlite");
    let wal = directory.path().join("rejected.sqlite-wal");
    let id = ConversationId::generate();
    drop(Session::open(id, &path).unwrap());
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    connection
        .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .unwrap();
    connection
        .execute(
            "UPDATE conversations SET record=json_set(record,'$.mutation',(record->>'$.mutation')+1) WHERE rowid=1",
            [],
        )
        .unwrap();
    drop(connection);
    let main_before = std::fs::read(&path).unwrap();
    let wal_before = std::fs::read(&wal).unwrap();
    let other = ConversationId::generate();
    for open in [Session::open_existing, Session::open_for_archive] {
        assert!(open(other.clone(), &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), main_before);
        assert_eq!(std::fs::read(&wal).unwrap(), wal_before);
    }
}

#[test]
fn incompatible_session_open_never_touches_directory_or_sidecars() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("literal?#% store.sqlite");
    let id = ConversationId::generate();
    let snapshot = || {
        let files = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name(),
                    (
                        entry.metadata().unwrap().modified().unwrap(),
                        std::fs::read(entry.path()).unwrap(),
                    ),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        (
            directory.path().metadata().unwrap().modified().unwrap(),
            files,
        )
    };
    for version in [0, 1, 2, 3, 4, 5, 99] {
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE legacy(value);")
            .unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        drop(db);
        let rejected = |version| {
            let before = snapshot();
            let check = |error: StoreError| {
                assert!(
                    error
                        .to_string()
                        .contains(&format!("Unsupported Session store format {version}")),
                    "{error}"
                );
                assert!(
                    snapshot() == before,
                    "rejection modified the source directory"
                );
            };
            check(
                crate::SessionReader::open_fork_parent(id.clone(), &path)
                    .err()
                    .unwrap(),
            );
            check(crate::SessionReader::open(id.clone(), &path).err().unwrap());
            for open in [
                Session::open_existing,
                Session::open,
                Session::open_for_archive,
            ] {
                check(open(id.clone(), &path).err().unwrap());
            }
            check(
                Session::open_physical_reader(id.clone(), &path, None)
                    .err()
                    .unwrap(),
            );
            check(
                Session::physical_conversation_lineages(&path, None)
                    .err()
                    .unwrap(),
            );
        };
        rejected(version);
        let db = Connection::open(&path).unwrap();
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )
        .unwrap();
        db.execute_batch("INSERT INTO legacy VALUES('live')")
            .unwrap();
        drop(db);
        rejected(version);
        let shm = directory.path().join("literal?#% store.sqlite-shm");
        std::fs::remove_file(shm).unwrap();
        rejected(version);
        std::fs::remove_file(directory.path().join("literal?#% store.sqlite-wal")).unwrap();
        std::fs::remove_file(&path).unwrap();
    }
}

#[test]
fn reopen_rejects_format_2_with_committed_time_before_history_paging() {
    use rustx_transcript::message::types::AgentStatusModuleId;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("conversation.sqlite");
    let id = ConversationId::generate();
    let store = Session::open(id.clone(), &path).unwrap();
    let generated_at = "2026-08-27T06:00:00Z".parse().unwrap();
    let time = agent_status_message("time", generated_at, &[AgentStatusModuleId::Time]);
    store.initialize(&[]).unwrap();
    store.append_canonical(&time).unwrap();
    drop(store);

    let db = Connection::open(&path).unwrap();
    assert_eq!(
        db.execute(
            r#"UPDATE entries SET record=json_replace(record, '$.message.kind.context.agent_status',
                json('{"generated_at":"2026-08-27T06:00:00Z","modules":["time"]}'))
               WHERE record->>'$.message.kind.context.agent_status.modules[0]'='time'"#,
            [],
        )
        .unwrap(),
        1
    );
    db.pragma_update(None, "user_version", 2).unwrap();
    drop(db);

    for open in [
        Session::open_existing,
        Session::open,
        Session::open_for_archive,
    ] {
        let error = open(id.clone(), &path).err().unwrap().to_string();
        assert!(
            error.contains("Unsupported Session store format 2"),
            "{error}"
        );
    }
}

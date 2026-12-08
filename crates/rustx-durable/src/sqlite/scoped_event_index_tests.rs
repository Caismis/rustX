//! Scope pruning must preserve nullable tool occurrence identity and history cuts.
use super::*;
use crate::presentation::{FactQuery, FactScope};
use crate::sqlite::schema::{PRESENTATION_INDEXES, presentation_statements};
use rustx_types::runtime::identity::TurnId;

#[test]
fn numeric_owner_keys_keep_bounded_scopes_and_reduce_index_bytes() {
    use rusqlite::StatementStatus;

    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let mut connection = store.lock().unwrap();
    connection.execute_batch("CREATE INDEX text_owner_reference ON entries(attempt_id,turn_id,event_kind) WHERE attempt_id IS NOT NULL AND turn_id IS NOT NULL").unwrap();
    let transaction = connection.transaction().unwrap();
    let mut previous = 0;
    for history in [8, 64, 512, 4096] {
        for ordinal in previous..history {
            let attempt = AttemptId::for_conversation(store.conversation_id(), ordinal);
            for turn in 0..2 {
                let sequence = ordinal * 2 + turn + 1;
                let json = serde_json::json!({"sequence":sequence,"event":{"type":"turn_started"}});
                transaction.execute("INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,turn_id,event_json,id,context,kind,at) VALUES(?1,?2,?3,'time',?4,?5,?6,(SELECT coalesce(max(position),0) FROM entries)+?1,0,'test_journal',0)",params![sequence,format!("{}-event-{sequence}", store.conversation_id()),store.conversation_id.as_str(),attempt.as_str(),turn.to_string(),json.to_string()]).unwrap();
            }
        }
        for ascending in [false, true] {
            let query = FactQuery {
                scope: FactScope::Step(
                    AttemptId::for_conversation(store.conversation_id(), history - 1),
                    TurnId::new("0"),
                ),
                kinds: vec!["turn_started"],
                before: None,
                after: 0,
                ascending,
                through: history * 2,
                limit: 1,
            };
            let (sql, values) = presentation_statements(&query).unwrap().remove(0);
            let mut statement = transaction.prepare(&sql).unwrap();
            let actual: String = statement
                .query_row(rusqlite::params_from_iter(values), |row| row.get(0))
                .unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&actual).unwrap()["sequence"],
                history * 2 - 1
            );
            assert_eq!(statement.get_status(StatementStatus::FullscanStep), 0);
            assert_eq!(statement.get_status(StatementStatus::Sort), 0);
            assert!(
                statement.get_status(StatementStatus::VmStep) < 128,
                "H={history}"
            );
        }
        let types: (String, String) = transaction
            .query_row(
                "SELECT typeof(attempt_key),typeof(turn_key) FROM entries WHERE wire_sequence=?1",
                [history * 2],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(types, ("integer".into(), "integer".into()));
        let payload = |index: &str| -> u64 {
            transaction
                .query_row(
                    "SELECT sum(payload) FROM dbstat WHERE name=?1",
                    [index],
                    |row| row.get(0),
                )
                .unwrap()
        };
        assert!(payload("entries_journal_step_kind_idx") * 2 < payload("text_owner_reference"));
        println!(
            "H={history}: step key payload {} -> {} bytes",
            payload("text_owner_reference"),
            payload("entries_journal_step_kind_idx")
        );
        previous = history;
    }
    transaction.rollback().unwrap();
}

#[test]
fn numeric_owner_keys_preserve_alias_types_and_follow_scalar_mutations() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    let owners = [
        format!("{}-attempt-1", store.conversation_id),
        format!("{}-attempt-0001", store.conversation_id),
        format!("{}-attempt-+1", store.conversation_id),
        format!("{}-attempt-9223372036854775808", store.conversation_id),
        "other🙂-attempt-1".to_owned(),
        format!("{}-attempt-1\0extra", store.conversation_id),
        "1".to_owned(),
    ];
    let turns = [
        "1",
        "01",
        "+1",
        "9223372036854775808",
        "other",
        "1\0extra",
        "-0",
    ];
    for (index, (attempt, turn)) in owners.iter().zip(turns).enumerate() {
        let sequence = index + 1;
        let json = serde_json::json!({"sequence":sequence,"event":{"type":"turn_started"}});
        connection.execute("INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,turn_id,event_json,id,context,kind,at) VALUES(?1,?2,?3,'time',?4,?5,?6,(SELECT coalesce(max(position),0) FROM entries)+?1,0,'test_journal',0)", params![sequence,format!("alias-{sequence}"),store.conversation_id.as_str(),attempt,turn,json.to_string()]).unwrap();
        let query = FactQuery {
            scope: FactScope::Step(AttemptId::new(attempt.as_str()), TurnId::new(turn)),
            kinds: vec!["turn_started"],
            before: None,
            after: 0,
            ascending: true,
            through: 100,
            limit: 2,
        };
        let (sql, values) = presentation_statements(&query).unwrap().remove(0);
        let rows = connection
            .prepare(&sql)
            .unwrap()
            .query_map(rusqlite::params_from_iter(values), |row| {
                row.get::<_, String>(0)
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(rows, [json.to_string()]);
    }
    let distinct: (usize, usize) = connection
        .query_row(
            "SELECT count(DISTINCT attempt_key),count(DISTINCT turn_key) FROM entries",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(distinct, (owners.len(), turns.len()));
    for attempt in owners {
        let query = FactQuery {
            scope: FactScope::Attempt(AttemptId::new(attempt)),
            kinds: vec!["turn_started"],
            before: None,
            after: 0,
            ascending: true,
            through: 100,
            limit: 16,
        };
        let (sql, values) = presentation_statements(&query).unwrap().remove(0);
        let rows = connection
            .prepare(&sql)
            .unwrap()
            .query_map(rusqlite::params_from_iter(values), |row| {
                row.get::<_, String>(0)
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(rows.len(), 1);
    }
    connection.execute_batch("SAVEPOINT owner_mutation; UPDATE entries SET attempt_id='external',turn_id='02' WHERE wire_sequence=1;").unwrap();
    let keys: (String, String) = connection
        .query_row(
            "SELECT attempt_key,turn_key FROM entries WHERE wire_sequence=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(keys, ("external".into(), "02".into()));
    connection
        .execute_batch("ROLLBACK TO owner_mutation; RELEASE owner_mutation")
        .unwrap();
    let keys: (u64, u64) = connection
        .query_row(
            "SELECT attempt_key,turn_key FROM entries WHERE wire_sequence=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(keys, (1, 1));
}

#[test]
fn partial_tool_scope_keeps_null_owners_order_and_historical_cut() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    for (sequence, call, attempt, turn) in [
        (1, None, None, None::<&str>),
        (2, Some("call"), None, None),
        (3, Some("call"), None, None),
        (4, Some("call"), Some("different"), None),
        (5, Some("other"), None, None),
        (6, Some("call"), None, None),
    ] {
        let value = serde_json::json!({"sequence":sequence,"event":{"type":"tool_execution_started","tool_call_id":call}});
        connection.execute("INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,turn_id,event_json,id,context,kind,at) VALUES(?1,?2,?3,'time',?4,?5,?6,(SELECT coalesce(max(position),0) FROM entries)+?1,0,'test_journal',0)",params![sequence,format!("event-{sequence}"),store.conversation_id.as_str(),attempt,turn,value.to_string()]).unwrap();
    }
    for ascending in [false, true] {
        let query = FactQuery {
            scope: FactScope::ToolCall {
                call_id: "call".into(),
                attempt: None,
                turn: None,
            },
            kinds: vec!["tool_execution_started"],
            before: None,
            after: 0,
            ascending,
            through: 5,
            limit: 32,
        };
        let (sql, values) = presentation_statements(&query).unwrap().remove(0);
        let mut statement = connection.prepare(&sql).unwrap();
        let results = statement
            .query_map(rusqlite::params_from_iter(values), |row| {
                row.get::<_, String>(0)
            })
            .unwrap()
            .map(|row| {
                serde_json::from_str::<serde_json::Value>(&row.unwrap()).unwrap()["sequence"]
                    .as_u64()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(results, if ascending { vec![2, 3] } else { vec![3, 2] });
        assert_eq!(
            statement.get_status(rusqlite::StatementStatus::FullscanStep),
            0
        );
        assert!(statement.get_status(rusqlite::StatementStatus::VmStep) < 200);
    }
}

#[test]
#[allow(clippy::too_many_lines)] // One shared fixture compares both layouts, cuts, plans and pages.
fn agent_request_scope_keeps_bounded_seeks_and_excludes_unrelated_index_rows() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    connection
        .execute_batch(
            "CREATE INDEX full_reference ON entries(
            event_kind, event_owner_kind, wire_sequence
        );",
        )
        .unwrap();
    {
        let mut insert = connection
            .prepare(
                "INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,event_json,id,context,kind,at) VALUES(?1,?2,?3,'time',?4,(SELECT coalesce(max(position),0) FROM entries)+?1,0,'test_journal',0)",
            )
            .unwrap();
        for sequence in 1..=4096 {
            let owner = match sequence % 16 {
                0 => serde_json::json!({"type":"agent"}),
                1..=7 => serde_json::json!({"type":"auxiliary"}),
                _ => serde_json::Value::Null,
            };
            let kind = if sequence % 32 < 16 {
                "model_request_started"
            } else {
                "model_request_completed"
            };
            let value =
                serde_json::json!({"sequence":sequence,"event":{"type":kind,"owner":owner}});
            insert
                .execute(params![
                    sequence,
                    format!("event-{sequence}"),
                    store.conversation_id.as_str(),
                    value.to_string(),
                ])
                .unwrap();
        }
    }

    let mut measurements = Vec::new();
    for ascending in [true, false] {
        let query = FactQuery {
            scope: FactScope::AgentRequest,
            kinds: vec!["model_request_started", "model_request_completed"],
            before: Some(2064),
            after: 1951,
            ascending,
            through: 2079,
            limit: 3,
        };
        let statements = presentation_statements(&query).unwrap();
        for ((sql, values), kind) in statements.into_iter().zip(query.kinds) {
            let read = |sql: &str| {
                let mut statement = connection.prepare(sql).unwrap();
                let results = statement.query_map(rusqlite::params_from_iter(&values), |row| {
                    row.get::<_, String>(0)
                }).unwrap().map(|row| {
                    serde_json::from_str::<serde_json::Value>(&row.unwrap()).unwrap()["sequence"].as_u64().unwrap()
                }).collect::<Vec<_>>();
                assert_eq!(
                    statement.get_status(rusqlite::StatementStatus::FullscanStep),
                    0
                );
                assert_eq!(statement.get_status(rusqlite::StatementStatus::Sort), 0);
                results
            };
            let old = sql.replace("entries_journal_primary_request_kind_idx", "full_reference");
            let mut expected = (1952..2064)
                .filter(|sequence| {
                    sequence % 16 == 0 && (sequence % 32 == 0) == (kind == "model_request_started")
                })
                .collect::<Vec<_>>();
            if !ascending {
                expected.reverse();
            }
            expected.truncate(3);
            assert_eq!(read(&sql), expected);
            assert_eq!(read(&old), expected);
            for (name, sql) in [
                ("entries_journal_primary_request_kind_idx", sql),
                ("full_reference", old),
            ] {
                let plan = connection
                    .query_row(
                        &format!("EXPLAIN QUERY PLAN {sql}"),
                        rusqlite::params_from_iter(&values),
                        |row| row.get::<_, String>(3),
                    )
                    .unwrap();
                assert!(
                    plan.contains("SEARCH entries") && plan.contains(name),
                    "{plan}"
                );
                assert!(
                    plan.contains("wire_sequence>? AND wire_sequence<?"),
                    "{plan}"
                );
                measurements.push(plan);
            }
        }
    }
    let index = |name| {
        connection
            .query_row(
                "SELECT count(*), sum(ncell) FROM dbstat WHERE name=?1",
                [name],
                |row| Ok((row.get::<_, usize>(0)?, row.get::<_, usize>(1)?)),
            )
            .unwrap()
    };
    let (old_pages, old_cells) = index("full_reference");
    let (new_pages, new_cells) = index("entries_journal_primary_request_kind_idx");
    assert_eq!((old_cells, new_cells), (4096, 256));
    assert!(new_pages < old_pages);
    println!("Agent index pages {old_pages} -> {new_pages}, cells {old_cells} -> {new_cells}");
    for plan in measurements {
        println!("{plan}");
    }
}

#[test]
fn scoped_indexes_require_partial_predicates() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scope.sqlite");
    let id = ConversationId::generate();
    let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
    {
        let connection = store.lock().unwrap();
        for (name, _) in PRESENTATION_INDEXES {
            let partial: bool = connection
                .query_row(
                    "SELECT partial FROM pragma_index_list('entries') WHERE name=?1",
                    [name],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(partial, "{name}");
        }
        let duplicate: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='entries_journal_sequence_idx')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!duplicate);
    }
    drop(store);
}

#[test]
fn primary_and_unique_keys_replace_duplicate_btrees_for_bounded_seeks() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    for retired in [
        "pending_inbound_sequence_idx",
        "entries_id_idx",
        "transcript_entries_reference_idx",
        "surface_ops_revision_idx",
        "publication_frames_stream_idx",
        "transcript_entries_transcript_idx",
        "entries_journal_trace_holes_idx",
        "entries_journal_observation_trace_holes_idx",
        "entries_journal_observation_statistics_holes_idx",
        "entries_journal_execution_holes_idx",
        "entries_journal_observation_turn_holes_idx",
        "entries_journal_observation_member_holes_sequence_idx",
    ] {
        assert!(
            !connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name=?1)",
                    [retired],
                    |row| row.get::<_, bool>(0)
                )
                .unwrap(),
            "{retired}"
        );
    }
    for (sql, bound) in [
        (
            "SELECT inbound_sequence FROM submissions WHERE conversation_id=1 AND channel='inbound' AND status='queued' AND inbound_sequence>7 ORDER BY inbound_sequence LIMIT 32",
            "inbound_sequence>?",
        ),
        (
            "SELECT message_ordinal FROM conversation_entries WHERE message_id='message'",
            "message_id=?",
        ),
        (
            "SELECT position FROM conversation_entries WHERE message_id='message' AND transcript_kind='message'",
            "message_id=?",
        ),
        (
            "SELECT position FROM conversation_entries WHERE position>7 ORDER BY position LIMIT 32",
            "conversation_id=? AND id>?",
        ),
        (
            "SELECT position FROM conversation_entries WHERE wire_sequence=7",
            "entries_wire (conversation_id=? AND wire_sequence=?)",
        ),
        (
            "SELECT event_json FROM conversation_entries WHERE wire_sequence>7 ORDER BY wire_sequence LIMIT 32",
            "entries_wire (conversation_id=? AND wire_sequence>?)",
        ),
        (
            "SELECT seq FROM addressed_revisions WHERE scope=1 AND kind='live' AND key='stream' AND seq>7 ORDER BY seq LIMIT 32",
            "PRIMARY KEY (document_id=? AND seq>?)",
        ),
        (
            "SELECT header_json FROM conversation_entries WHERE position=7",
            "INTEGER PRIMARY KEY",
        ),
        (
            "SELECT content FROM request_documents WHERE kind='request' AND key='request-id' AND wire_sequence<=9",
            "event_request_id=? AND event_kind=? AND wire_sequence<?",
        ),
        (
            "SELECT key FROM request_documents WHERE kind='request' AND wire_sequence=7",
            "wire_sequence=?",
        ),
        (
            "SELECT wire_sequence FROM request_documents WHERE wire_sequence IS NOT NULL ORDER BY wire_sequence DESC LIMIT 1",
            "entries_journal_primary_request_kind_idx",
        ),
    ] {
        let plan = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|line| line.contains("SEARCH") && line.contains(bound)),
            "{sql}: {plan:?}"
        );
        assert!(
            !plan
                .iter()
                .any(|line| line.contains("SCAN") || line.contains("TEMP B-TREE")),
            "{sql}: {plan:?}"
        );
    }
}

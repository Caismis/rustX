use rusqlite::types::Value;
use rusqlite::{Connection, StatementStatus, params};
use rustx_session::observation::TraceFactKind;
use rustx_session::sqlite::event_kind_key::parameter;
use rustx_session::sqlite::test_support::store;

fn insert(connection: &Connection, sequence: u64, kind: &serde_json::Value) -> Value {
    let json = serde_json::json!({"event":{"type":kind}}).to_string();
    connection
        .query_row(
            "INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,
                             event_json,id,context,kind,at)
         VALUES(?1,?2,rustx_conversation(),'time',?3,?1,0,'other',0)
         RETURNING event_kind_key",
            params![sequence, format!("event-{sequence}"), json],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn sql_and_parameter_keys_preserve_all_kinds_and_disjoint_sql_types() {
    let store = store();
    let connection = store.lock().unwrap();
    let mut sequence = 0;
    let mut next = |value| {
        sequence += 1;
        insert(&connection, sequence, &value)
    };
    let mut keys = Vec::new();
    for kind in TraceFactKind::ALL {
        let actual = next(serde_json::json!(kind.as_str()));
        assert_eq!(actual, parameter(kind.as_str()));
        assert!(!keys.contains(&actual), "duplicate key for {kind:?}");
        keys.push(actual);
    }
    for text in [
        "",
        "2",
        "attempt_started\0",
        "ATTEMPT_STARTED",
        "foreign🙂",
        "unknown'kind",
    ] {
        let actual = next(serde_json::json!(text));
        assert_eq!(actual, Value::Text(text.into()));
    }
    for invalid in [
        serde_json::json!(null),
        serde_json::json!(2),
        serde_json::json!(2.0),
        serde_json::json!(true),
    ] {
        assert_eq!(next(invalid), Value::Null);
    }
}

#[test]
fn compact_keys_seek_the_native_journal_independently_of_record_kind() {
    let store = store();
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    for sequence in 1..=8192 {
        let kind = if sequence % 1024 == 0 {
            "attempt_started"
        } else {
            "model_request_completed"
        };
        insert(&transaction, sequence, &serde_json::json!(kind));
    }
    transaction.commit().unwrap();
    for direction in ["ASC", "DESC"] {
        let sql = format!(
            "SELECT wire_sequence FROM entries INDEXED BY entries_journal_kind_idx
             WHERE conversation_id=rustx_conversation_row() AND event_kind_key=?1
               AND wire_sequence>?2 AND wire_sequence<=?3 ORDER BY wire_sequence {direction} LIMIT 3"
        );
        let mut statement = connection.prepare(&sql).unwrap();
        let rows = statement
            .query_map(params![parameter("attempt_started"), 2048, 6144], |row| {
                row.get::<_, u64>(0)
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            rows,
            if direction == "ASC" {
                vec![3072, 4096, 5120]
            } else {
                vec![6144, 5120, 4096]
            }
        );
        assert_eq!(statement.get_status(StatementStatus::FullscanStep), 0);
        assert_eq!(statement.get_status(StatementStatus::Sort), 0);
        assert!(statement.get_status(StatementStatus::VmStep) < 100);
    }
    let after: (String, Value) = connection
        .query_row(
            "UPDATE entries SET event_json=json_set(event_json,'$.event.type','turn_started')
         WHERE wire_sequence=3072 RETURNING kind,event_kind_key",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(after, ("other".to_string(), parameter("turn_started")));
}

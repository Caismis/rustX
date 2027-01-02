use rusqlite::{Connection, StatementStatus, params};
use rustx_session::observation::TraceFactKind;
use rustx_session::sqlite::event_kind_key::{code_for_name, name_for_code};
use rustx_session::sqlite::test_support::store;

fn insert(connection: &Connection, sequence: u64, kind_code: i64) {
    let json = serde_json::json!({"type": name_for_code(kind_code).unwrap_or("unknown")}).to_string();
    connection
        .execute(
            "INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,
                             event_json,kind_code,id,context,kind,at)
         VALUES(?1,?2,rustx_conversation(),'time',?3,?4,?1,0,'other',0)",
            params![sequence, format!("event-{sequence}"), json, kind_code],
        )
        .unwrap();
}

#[test]
fn sql_and_parameter_keys_preserve_all_kinds_and_disjoint_sql_types() {
    let mut codes = Vec::new();
    for kind in TraceFactKind::ALL {
        let code = code_for_name(kind.as_str()).expect("known kind code");
        assert_eq!(name_for_code(code), Some(kind.as_str()));
        assert!(!codes.contains(&code), "duplicate code for {kind:?}");
        codes.push(code);
    }
    for unknown in ["", "2", "attempt_started\0", "ATTEMPT_STARTED", "foreign🙂", "unknown'kind"] {
        assert_eq!(code_for_name(unknown), None);
    }
}

#[test]
fn compact_keys_seek_the_native_journal_independently_of_record_kind() {
    let store = store();
    let mut connection = store.lock().unwrap();
    let start_code = code_for_name("attempt_started").unwrap();
    let completed_code = code_for_name("model_request_completed").unwrap();
    let transaction = connection.transaction().unwrap();
    for sequence in 1..=8192 {
        let code = if sequence % 1024 == 0 {
            start_code
        } else {
            completed_code
        };
        insert(&transaction, sequence, code);
    }
    transaction.commit().unwrap();
    for direction in ["ASC", "DESC"] {
        let sql = format!(
            "SELECT wire_sequence FROM entries INDEXED BY entries_kind
             WHERE conversation_id=rustx_conversation_row() AND kind_code=?1
               AND wire_sequence>?2 AND wire_sequence<=?3 ORDER BY wire_sequence {direction} LIMIT 3"
        );
        let mut statement = connection.prepare(&sql).unwrap();
        let rows = statement
            .query_map(params![start_code, 2048, 6144], |row| {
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
}

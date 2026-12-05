use super::*;
use crate::sqlite::{SqliteConversationStore, params};
use rusqlite::{Connection, OptionalExtension, StatementStatus, types::Value};
use rustx_types::runtime::identity::ConversationId;

const CASES: &[(&str, &str, bool, usize)] = &[
    (STATISTICS, "observation_statistics", false, 1),
    (TRACE_TOTAL, "observation_trace_total", false, 1),
    (EXECUTION, "observation_execution", true, 0),
    (MEMBERS, "observation_members", true, 0),
];

fn insert(connection: &Connection, sequence: u64, mask: u8, attempt: Option<&str>) {
    connection.execute(
        "INSERT INTO events(sequence,event_id,conversation_id,event_timestamp,event_json,attempt_id,observation_trace_total,observation_statistics,observation_execution,observation_members) VALUES(?1,?2,(SELECT conversation_id FROM rustx_store WHERE id=1),'time','{}',?3,CASE WHEN (?4&1)>0 THEN ?1 END,CASE WHEN (?4&2)>0 THEN CAST(?2 AS BLOB) END,CASE WHEN (?4&4)>0 THEN CAST(?2 AS BLOB) END,CASE WHEN (?4&8)>0 THEN CAST(?2 AS BLOB) END)",
        params![sequence, format!("event-{sequence}"), attempt, mask],
    ).unwrap();
}

fn selected(
    connection: &Connection,
    sql: &str,
    attempt: Option<&str>,
    through: u64,
    column: usize,
) -> Option<Value> {
    let read = |row: &rusqlite::Row<'_>| row.get::<_, Option<Value>>(column);
    if let Some(attempt) = attempt {
        connection.query_row(sql, params![attempt, through], read)
    } else {
        connection.query_row(sql, [through], read)
    }
    .optional()
    .unwrap()
    .flatten()
}

fn compare_all_cuts(connection: &Connection, last: u64) {
    for &(sql, column, scoped, result_column) in CASES {
        let predicate = if scoped {
            "attempt_id=?1 AND sequence<=?2"
        } else {
            "sequence<=?1"
        };
        let oracle = format!(
            "SELECT {column} FROM events NOT INDEXED WHERE {column} IS NOT NULL AND {predicate} ORDER BY sequence DESC LIMIT 1"
        );
        for attempt in ["first", "second", "absent"] {
            let attempt = scoped.then_some(attempt);
            for through in 0..=last {
                assert_eq!(
                    selected(connection, sql, attempt, through, result_column),
                    selected(connection, &oracle, attempt, through, 0),
                    "{column} at {through}, {attempt:?}"
                );
            }
        }
    }
}

#[test]
fn shared_head_indexes_preserve_all_optional_cells_attempts_and_historical_cuts() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    for mask in 0..16_u8 {
        insert(&connection, u64::from(mask) * 2 + 1, mask, Some("first"));
        insert(&connection, u64::from(mask) * 2 + 2, mask, Some("second"));
    }
    insert(&connection, 33, 15, None);
    compare_all_cuts(&connection, 34);
    for name in [
        "events_observation_statistics_idx",
        "events_observation_trace_total_idx",
        "events_observation_execution_idx",
        "events_observation_members_idx",
    ] {
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?1)",
                [name],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!exists, "obsolete B-tree {name}");
    }
}

#[test]
fn shared_head_indexes_follow_null_mutations_deletion_and_savepoint_rollback() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    insert(&connection, 1, 15, Some("first"));
    insert(&connection, 2, 15, Some("first"));
    insert(&connection, 3, 15, Some("second"));
    connection.execute_batch("SAVEPOINT mutate_heads").unwrap();
    connection.execute_batch("UPDATE events SET observation_statistics=NULL,observation_members=NULL WHERE sequence=2; UPDATE events SET observation_execution=NULL,observation_trace_total=NULL WHERE sequence=3").unwrap();
    compare_all_cuts(&connection, 4);
    connection
        .execute("DELETE FROM events WHERE sequence=1", [])
        .unwrap();
    compare_all_cuts(&connection, 4);
    connection
        .execute_batch("ROLLBACK TO mutate_heads; RELEASE mutate_heads")
        .unwrap();
    compare_all_cuts(&connection, 4);
    let heads: (u8, u8) = connection.query_row("SELECT observation_aggregate_heads,observation_attempt_heads FROM events WHERE sequence=2", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    assert_eq!(heads, (3, 3));
}

#[test]
fn shared_head_seeks_stay_bounded_with_unrelated_and_missing_domain_history() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    // One domain in each index is absent, but thousands of other-domain rows
    // exist. Neither the negative nor the positive lookup may walk that prefix.
    for sequence in 1..=4096 {
        insert(&connection, sequence, 1 | 4, Some("first"));
    }
    insert(&connection, 4097, 15, Some("second"));
    for &(sql, _, scoped, column) in CASES {
        for through in [0_u64, 4096, 4097] {
            let mut statement = connection.prepare(sql).unwrap();
            let read = |row: &rusqlite::Row<'_>| row.get::<_, Option<Value>>(column);
            let _ = if scoped {
                statement.query_row(params!["first", through], read)
            } else {
                statement.query_row([through], read)
            }
            .optional()
            .unwrap();
            assert_eq!(statement.get_status(StatementStatus::FullscanStep), 0);
            assert_eq!(statement.get_status(StatementStatus::Sort), 0);
            assert!(statement.get_status(StatementStatus::VmStep) < 180);
        }
    }
}

#[test]
fn event_indexes_store_sequence_once_and_keep_covering_range_order() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    let names:Vec<String>=connection.prepare("SELECT name FROM sqlite_schema WHERE type='index' AND tbl_name='events' AND sql LIKE 'CREATE INDEX%'").unwrap().query_map([],|row|row.get(0)).unwrap().collect::<Result<_,_>>().unwrap();
    let mut narrowed = 0;
    for name in names {
        let keys: Vec<(i64, Option<String>, bool)> = connection
            .prepare(&format!("PRAGMA index_xinfo('{name}')"))
            .unwrap()
            .query_map([], |row| Ok((row.get(1)?, row.get(2)?, row.get(5)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let explicit: Vec<_> = keys.iter().filter(|(_, _, key)| *key).collect();
        if explicit[0].1.as_deref() != Some("sequence") {
            assert!(
                !explicit
                    .iter()
                    .any(|(_, column, _)| column.as_deref() == Some("sequence")),
                "{name}"
            );
            assert_eq!(
                keys.iter()
                    .filter(|(cid, _, key)| *cid == -1 && !*key)
                    .count(),
                1,
                "{name}"
            );
            narrowed += 1;
        }
    }
    assert!(narrowed >= 20);
    connection.execute_batch("CREATE TABLE rowid_probe(sequence INTEGER PRIMARY KEY,kind TEXT NOT NULL); CREATE INDEX probe_wide ON rowid_probe(kind,sequence); CREATE INDEX probe_narrow ON rowid_probe(kind);
        WITH RECURSIVE n(v) AS (VALUES(1) UNION ALL SELECT v+1 FROM n WHERE v<20000) INSERT INTO rowid_probe SELECT v,printf('type%d',v%12) FROM n;").unwrap();
    for through in [0, 1, 127, 128, 16383, 16384, 20000, 20001] {
        for kind in ["type0", "type3", "absent"] {
            let query = |index: &str| -> Vec<u64> {
                connection.prepare(&format!("SELECT sequence FROM rowid_probe INDEXED BY {index} WHERE kind=?1 AND sequence<=?2 ORDER BY sequence DESC LIMIT 17")).unwrap().query_map(params![kind,through],|row|row.get(0)).unwrap().collect::<Result<_,_>>().unwrap()
            };
            assert_eq!(query("probe_narrow"), query("probe_wide"));
        }
    }
    let plan:String=connection.query_row("EXPLAIN QUERY PLAN SELECT sequence FROM rowid_probe INDEXED BY probe_narrow WHERE kind='type3' AND sequence<=12345 ORDER BY sequence DESC LIMIT 1",[],|row|row.get(3)).unwrap();
    assert!(plan.contains("COVERING INDEX probe_narrow"));
    assert!(!plan.contains("TEMP"));
    let bytes = |name: &str| -> u64 {
        connection
            .query_row(
                "SELECT sum(payload) FROM dbstat WHERE name=?1",
                [name],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert!(bytes("probe_narrow") < bytes("probe_wide"));
}

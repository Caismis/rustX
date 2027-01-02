//! Chronological folds merge a fixed set of kind seeks from the shared index.
//! SQLite's UNION ALL merge keeps one current row per branch, so these readers
//! need neither a second attempt index nor an in-memory sort of the history.
use std::sync::LazyLock;

const EXECUTION_KINDS: &[&str] = &[
    "turn_started",
    "model_request_started",
    "model_request_completed",
    "model_request_failed",
    "tool_execution_started",
    "tool_execution_completed",
    "tool_execution_failed",
    "compaction_started",
    "compaction_completed",
    "assistant_message_committed",
    "attempt_completed",
];
const LINEAGE_KINDS: &[&str] = &[
    "assistant_message_committed",
    "attempt_completed",
    "attempt_cancelled",
    "attempt_failed",
    "attempt_timed_out",
    "attempt_limit_exceeded",
];

pub static EXECUTION: LazyLock<String> = LazyLock::new(|| ordered(EXECUTION_KINDS));
pub static LINEAGE: LazyLock<String> = LazyLock::new(|| ordered(LINEAGE_KINDS));

pub(in crate::sqlite) fn kind_sql(kind: &str) -> String {
    match crate::sqlite::event_kind_key::parameter(kind) {
        rusqlite::types::Value::Integer(code) => code.to_string(),
        _ => format!("'{kind}'"),
    }
}

pub(in crate::sqlite) fn ordered(kinds: &[&str]) -> String {
    let codes = kinds
        .iter()
        .map(|kind| kind_sql(kind))
        .collect::<Vec<_>>()
        .join(",");
    let branches = kinds
        .iter()
        .map(|kind| {
            format!(
                "SELECT r.wire_sequence,e.wire_conversation_id,e.event_id,e.attempt_num,e.attempt_id,e.turn_num,e.turn_id,e.event_timestamp,e.event_json \
                 FROM event_refs r CROSS JOIN entries e INDEXED BY entries_wire \
                   ON e.conversation_id=r.conversation_id AND e.wire_sequence=r.wire_sequence \
                 WHERE r.conversation_id=rustx_conversation_row() AND r.scope_kind=16 AND r.ref_key=?1 \
                   AND r.wire_sequence<=?2 AND r.kind_code={code}",
                code = kind_sql(kind),
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    format!(
        "SELECT wire_sequence,wire_conversation_id,event_id,attempt_num,attempt_id,turn_num,turn_id,event_timestamp,event_json \
         FROM entries INDEXED BY entries_attempt_seq \
         WHERE conversation_id=rustx_conversation_row() AND attempt_num=rustx_attempt_num(?1) \
           AND wire_sequence<=?2 AND kind_code IN ({codes}) \
         UNION ALL {branches} \
         ORDER BY wire_sequence"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;
    use rusqlite::{Connection, StatementStatus, params};
    use rustx_identity::ConversationId;

    fn rows(
        connection: &Connection,
        sql: &str,
        owner: Option<&str>,
        through: i64,
    ) -> Vec<(String, i64)> {
        let mut statement = connection.prepare(sql).unwrap();
        let is_oracle = statement.column_count() == 2;
        statement
            .query_map(params![owner, through], |row| {
                if is_oracle {
                    Ok((row.get(0)?, row.get(1)?))
                } else {
                    Ok((row.get(8)?, row.get(0)?))
                }
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn merged_attempt_folds_preserve_native_selection_order_and_every_history_cut() {
        let store = Session::in_memory(ConversationId::generate()).unwrap();
        let connection = store.lock().unwrap();
        for sequence in 1..=36 {
            let kind = EXECUTION_KINDS[(sequence * 7) % EXECUTION_KINDS.len()];
            let owner = match sequence % 5 {
                0 => None,
                1 => Some("other"),
                _ => Some("selected"),
            };
            let code = crate::sqlite::event_kind_key::parameter(kind);
            let json = serde_json::json!({"type":kind,"attempt_id":"different"}).to_string();
            connection.execute("INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,event_json,id,context,kind,kind_code,at) VALUES(?1,?2,rustx_conversation(),'time',?3,?4,(SELECT coalesce(max(id),0) FROM conversation_entries)+?1,0,?5,?6,0)", params![sequence, format!("event-{sequence}"), owner, json, kind, code]).unwrap();
            if let Some(raw) = owner {
                connection.execute("INSERT INTO event_refs(conversation_id,scope_kind,ref_key,kind_code,wire_sequence) VALUES(rustx_conversation_row(),16,?1,?2,?3)", params![raw, code, sequence]).unwrap();
            }
        }
        for (sql, kinds) in [(&**EXECUTION, EXECUTION_KINDS), (&**LINEAGE, LINEAGE_KINDS)] {
            let oracle = format!(
                "SELECT event_json,wire_sequence FROM conversation_entries NOT INDEXED WHERE attempt_id=?1 AND wire_sequence<=?2 AND kind IN ('{}') ORDER BY wire_sequence",
                kinds.join("','")
            );
            for through in 0..=37 {
                for owner in [None, Some("selected"), Some("other"), Some("absent")] {
                    assert_eq!(
                        rows(&connection, sql, owner, through),
                        rows(&connection, &oracle, owner, through)
                    );
                }
            }
            connection.execute("UPDATE entries SET event_json=json_set(event_json,'$.type','attempt_failed'),kind='attempt_failed',kind_code=9 WHERE conversation_id=rustx_conversation_row() AND wire_sequence=7", []).unwrap();
            connection.execute("UPDATE event_refs SET kind_code=9 WHERE conversation_id=rustx_conversation_row() AND wire_sequence=7", []).unwrap();
            assert_eq!(
                rows(&connection, sql, Some("selected"), 36),
                rows(&connection, &oracle, Some("selected"), 36)
            );
        }
    }

    #[test]
    fn merged_attempt_folds_seek_each_kind_without_history_sort_or_secondary_attempt_index() {
        let mut baseline_steps = None;
        for history in [8_i64, 64, 512, 4096] {
            let store = Session::in_memory(ConversationId::generate()).unwrap();
            let connection = store.lock().unwrap();
            assert!(
                !connection
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='entries_journal_attempt_idx')",
                        [],
                        |row| row.get::<_, bool>(0)
                    )
                    .unwrap()
            );
            connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?1) INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,event_json,id,context,kind,kind_code,at) SELECT x,'event-'||x,rustx_conversation(),'time','selected','{\"type\":\"unrelated\"}',(SELECT coalesce(max(id),0) FROM conversation_entries)+x,0,'unrelated',-1,0 FROM n", [history]).unwrap();
            connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?1) INSERT INTO event_refs(conversation_id,scope_kind,ref_key,kind_code,wire_sequence) SELECT rustx_conversation_row(),16,'selected',-1,x FROM n", [history]).unwrap();
            for (sequence, kind) in [
                (history + 1, "assistant_message_committed"),
                (history + 2, "attempt_completed"),
                (history + 3, "assistant_message_committed"),
            ] {
                let code = crate::sqlite::event_kind_key::parameter(kind);
                connection.execute("INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,event_json,id,context,kind,kind_code,at) VALUES(?1,?2,rustx_conversation(),'time','selected',?3,(SELECT coalesce(max(id),0) FROM conversation_entries)+?1,0,?4,?5,0)", params![sequence, format!("event-{sequence}"), serde_json::json!({"type":kind}).to_string(), kind, code]).unwrap();
                connection.execute("INSERT INTO event_refs(conversation_id,scope_kind,ref_key,kind_code,wire_sequence) VALUES(rustx_conversation_row(),16,'selected',?1,?2)", params![code, sequence]).unwrap();
            }
            let mut current_steps = Vec::new();
            for (sql, kinds) in [(&**EXECUTION, EXECUTION_KINDS), (&**LINEAGE, LINEAGE_KINDS)] {
                let plan = connection
                    .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                    .unwrap()
                    .query_map(params!["selected", history + 3], |row| {
                        row.get::<_, String>(3)
                    })
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap();
                assert_eq!(
                    plan.iter()
                        .filter(|line| line.contains("SEARCH r USING PRIMARY KEY")
                            && line.contains("kind_code=?")
                            && line.contains("wire_sequence<?"))
                        .count(),
                    kinds.len(),
                    "{plan:?}"
                );
                assert!(
                    plan.iter().any(|line| line.contains("MERGE (UNION ALL)")),
                    "{plan:?}"
                );
                assert!(
                    !plan
                        .iter()
                        .any(|line| line.contains("SCAN") || line.contains("TEMP B-TREE")),
                    "{plan:?}"
                );
                let mut statement = connection.prepare(sql).unwrap();
                assert_eq!(
                    statement
                        .query_map(params!["selected", history + 3], |row| row.get::<_, i64>(0))
                        .unwrap()
                        .collect::<Result<Vec<_>, _>>()
                        .unwrap(),
                    [history + 1, history + 2, history + 3]
                );
                assert_eq!(statement.get_status(StatementStatus::FullscanStep), 0);
                assert_eq!(statement.get_status(StatementStatus::Sort), 0);
                let steps = statement.get_status(StatementStatus::VmStep);
                assert!(steps < 800, "H={history}: {steps} VM steps");
                current_steps.push(steps);
            }
            if let Some(expected) = &baseline_steps {
                assert_eq!(&current_steps, expected, "H={history}");
            } else {
                baseline_steps = Some(current_steps);
            }
        }
    }
}

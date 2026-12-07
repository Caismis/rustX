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

pub(in crate::sqlite) fn ordered(kinds: &[&str]) -> String {
    // Only the closed literal kind lists above enter SQL. ?1 and ?2 are shared
    // by every branch, including nullable/mismatched native owner cases.
    let branches = kinds
        .iter()
        .map(|kind| {
            format!(
                concat!(
                    "SELECT event_json,wire_sequence FROM entries INDEXED BY entries_journal_attempt_kind_idx \
             WHERE conversation_id=rustx_conversation_row() AND attempt_key = ",
                    crate::sqlite::event_owner_key::attempt_parameter!("?1"),
                    " AND wire_sequence<=?2 \
             AND event_kind_key={kind}"
                ),
                kind = match crate::sqlite::event_kind_key::parameter(kind) {
                    rusqlite::types::Value::Blob(code) => format!("x'00{:02x}'", code[1]),
                    _ => format!("'{kind}'"),
                }
            )
        })
        .collect::<Vec<_>>();
    format!("{} ORDER BY wire_sequence", branches.join(" UNION ALL "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SqliteConversationStore;
    use rusqlite::{Connection, StatementStatus, params};
    use rustx_types::runtime::identity::ConversationId;

    fn rows(
        connection: &Connection,
        sql: &str,
        owner: Option<&str>,
        through: i64,
    ) -> Vec<(String, i64)> {
        let mut statement = connection.prepare(sql).unwrap();
        statement
            .query_map(params![owner, through], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn merged_attempt_folds_preserve_native_selection_order_and_every_history_cut() {
        let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
        let connection = store.lock().unwrap();
        for sequence in 1..=36 {
            let kind = EXECUTION_KINDS[(sequence * 7) % EXECUTION_KINDS.len()];
            let owner = match sequence % 5 {
                0 => None,
                1 => Some("other"),
                _ => Some("selected"),
            };
            // Deliberately incomplete native envelopes must reach the caller's
            // decoder in exactly the same order instead of being filtered out.
            let json =
                serde_json::json!({"event":{"type":kind},"attempt_id":"different"}).to_string();
            connection.execute("INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,event_json,id,context,kind,at) VALUES(?1,?2,rustx_conversation(),'time',?3,?4,(SELECT coalesce(max(position),0) FROM conversation_entries)+?1,0,'test_journal',0)", params![sequence, format!("event-{sequence}"), owner, json]).unwrap();
        }
        for (sql, kinds) in [(&**EXECUTION, EXECUTION_KINDS), (&**LINEAGE, LINEAGE_KINDS)] {
            let oracle = format!(
                "SELECT event_json,wire_sequence FROM conversation_entries NOT INDEXED WHERE attempt_id=?1 AND wire_sequence<=?2 AND event_kind IN ('{}') ORDER BY wire_sequence",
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
            connection.execute("UPDATE entries SET event_json=json_set(event_json,'$.event.type','attempt_failed') WHERE conversation_id=rustx_conversation_row() AND wire_sequence=7", []).unwrap();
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
            let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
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
            connection.execute("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?1) INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,event_json,id,context,kind,at) SELECT x,'event-'||x,rustx_conversation(),'time','selected','{\"event\":{\"type\":\"unrelated\"}}',(SELECT coalesce(max(position),0) FROM conversation_entries)+x,0,'test_journal',0 FROM n", [history]).unwrap();
            for (sequence, kind) in [
                (history + 1, "assistant_message_committed"),
                (history + 2, "attempt_completed"),
                (history + 3, "assistant_message_committed"),
            ] {
                connection.execute("INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,event_timestamp,attempt_id,event_json,id,context,kind,at) VALUES(?1,?2,rustx_conversation(),'time','selected',?3,(SELECT coalesce(max(position),0) FROM conversation_entries)+?1,0,'test_journal',0)", params![sequence, format!("event-{sequence}"), serde_json::json!({"event":{"type":kind}}).to_string()]).unwrap();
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
                        .filter(|line| line.contains(
                            "SEARCH entries USING INDEX entries_journal_attempt_kind_idx"
                        ) && line.contains("attempt_key=?")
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
                        .query_map(params!["selected", history + 3], |row| row.get::<_, i64>(1))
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

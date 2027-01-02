use super::*;
use crate::presentation::{FactQuery, FactScope};
use crate::sqlite::event_envelope;
use crate::sqlite::schema::presentation_statements;
use rustx_identity::TurnId;

fn insert_raw_event(
    connection: &Connection,
    conv: &ConversationId,
    seq: u64,
    event_id_str: &str,
    attempt_str: Option<&str>,
    turn_str: Option<&str>,
    payload: &serde_json::Value,
) {
    let kind = payload["type"].as_str().unwrap();
    let kind_code = crate::sqlite::event_kind_key::code_for_name(kind).unwrap();
    let attempt_id = attempt_str.map(AttemptId::new);
    let turn_id = turn_str.map(TurnId::new);
    let (attempt_num, attempt_raw) =
        event_envelope::parse_attempt_key(conv.as_str(), attempt_id.as_ref());
    let (turn_num, turn_raw) = event_envelope::parse_turn_key(turn_id.as_ref());
    let eid = rustx_identity::EventId::new(event_id_str);
    let eid_override = event_envelope::event_id_override(conv.as_str(), seq, &eid);
    connection
        .execute(
            "INSERT INTO entries(id,context,kind,at,wire_sequence,kind_code,attempt_num,attempt_id,turn_num,turn_id,event_id,event_timestamp,event_json)
             VALUES((SELECT coalesce(max(id),0)+1 FROM entries),0,?1,0,?2,?3,?4,?5,?6,?7,?8,'2026-01-01T00:00:00Z',?9)",
            params![
                kind,
                seq,
                kind_code,
                attempt_num,
                attempt_raw,
                turn_num,
                turn_raw,
                eid_override,
                payload.to_string(),
            ],
        )
        .unwrap();
    let env = RuntimeEventEnvelope {
        event_id: eid,
        sequence: seq,
        tool_occurrence: None,
        observation: None,
        conversation_id: conv.clone(),
        attempt_id: attempt_id.clone(),
        turn_id: turn_id.clone(),
        timestamp: chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc),
        event: serde_json::from_value(payload.clone()).unwrap(),
    };
    let conv_row: i64 = connection
        .query_row("SELECT rustx_conversation_row()", [], |r| r.get(0))
        .unwrap();
    event_envelope::index_event_side_tables(
        connection,
        conv_row,
        &env,
        kind_code,
        seq as i64,
        attempt_num,
        attempt_raw,
        turn_num,
        turn_raw,
        None,
    )
    .unwrap();
}

#[test]
fn entries_has_zero_generated_columns_and_only_plain_hot_indexes() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    let generated: i64 = connection
        .query_row(
            "SELECT count(*) FROM pragma_table_xinfo('entries') WHERE hidden IN (2,3)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(generated, 0, "entries must have zero generated columns");
    let indexes: Vec<(String, String)> = connection
        .prepare("SELECT name, coalesce(sql,'') FROM sqlite_schema WHERE type='index' AND tbl_name='entries' ORDER BY name")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(indexes.len(), 10, "expected 10 plain hot indexes: {indexes:?}");
    for (name, sql) in &indexes {
        assert!(!sql.contains("json_extract"), "{name}: {sql}");
        assert!(!sql.contains("->>"), "{name}: {sql}");
    }
}

#[test]
fn step_and_tool_and_agent_scopes_use_bounded_side_tables() {
    use rusqlite::StatementStatus;
    let conv = ConversationId::generate();
    let store = Session::in_memory(conv.clone()).unwrap();
    let connection = store.lock().unwrap();
    for ordinal in 0..16u64 {
        let attempt = AttemptId::for_conversation(&conv, ordinal);
        for turn in 0..2u64 {
            let seq = ordinal * 2 + turn + 1;
            insert_raw_event(
                &connection,
                &conv,
                seq,
                &format!("{conv}-event-{seq}"),
                Some(attempt.as_str()),
                Some(&turn.to_string()),
                &serde_json::json!({"type":"turn_started"}),
            );
        }
    }
    let query = FactQuery {
        scope: FactScope::Step(AttemptId::for_conversation(&conv, 15), TurnId::new("0")),
        kinds: vec!["turn_started"],
        before: None,
        after: 0,
        ascending: true,
        through: 64,
        limit: 1,
    };
    let (sql, values) = presentation_statements(&query).unwrap().remove(0);
    let mut statement = connection.prepare(&sql).unwrap();
    let seq: u64 = statement
        .query_row(rusqlite::params_from_iter(values), |row| row.get(0))
        .unwrap();
    assert_eq!(seq, 31);
    assert_eq!(statement.get_status(StatementStatus::FullscanStep), 0);
    assert_eq!(statement.get_status(StatementStatus::Sort), 0);
}

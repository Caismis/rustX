use rustx_session::model::snapshot::RequestSnapshot;
use rustx_session::sqlite::request::snapshot::*;
use rustx_session::sqlite::test_support::*;
use rustx_session::sqlite::*;

use chrono::Utc;
use rusqlite::{Connection, params};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, EventId, RequestId, TurnId};
use rustx_session::StoreError;
use rustx_transcript::model::finish::ModelFinishReason;

pub(super) fn seeded_probe_request(
    store: &Session,
) -> (RequestSnapshot, RuntimeEventEnvelope, RuntimeEventEnvelope) {
    store.initialize(&[]).unwrap();
    let snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
    store.open_request_turn(&snapshot).unwrap();
    let mut started = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started;
    started.observation = None;
    let mut completed = envelope(
        store.conversation_id(),
        "selected-request-outcome",
        Some(snapshot.identity.attempt_id.clone()),
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: snapshot.identity.clone(),
            },
            request_id: snapshot.request_id.clone(),
            finish_reason: ModelFinishReason::Stop,
            usage: None,
            generation: None,
        },
    );
    completed.turn_id = Some(snapshot.identity.turn.clone());
    let mut completed = store.append_fixture_event(completed).unwrap();
    completed.observation = None;
    (snapshot, started, completed)
}

pub(super) fn probe_sql_work(
    connection: &Connection,
    sql: &str,
    request: &RequestId,
) -> (usize, i32) {
    let plan = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap()
        .query_map([request.as_str()], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.replace("USING COVERING INDEX", "USING INDEX")
            .contains("SEARCH entries USING INDEX entries_journal_request_id_kind_idx"),
        "{plan}"
    );
    assert!(!plan.contains("SCAN entries"), "{plan}");
    let mut statement = connection.prepare(sql).unwrap();
    let count = statement
        .query_map([request.as_str()], |_| Ok(()))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .len();
    assert_eq!(statement.get_status(rusqlite::StatementStatus::Sort), 0);
    (
        count,
        statement.get_status(rusqlite::StatementStatus::VmStep),
    )
}

pub(super) fn assert_original_probe_event(
    actual: Option<RuntimeEventEnvelope>,
    expected: &RuntimeEventEnvelope,
) {
    assert_eq!(
        serde_json::to_value(actual.expect("original selected Journal fact")).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
}

#[test]
fn t14_t19_t20_native_request_probes_skip_unrelated_giant_original_journal_rows() {
    let store = store();
    let (snapshot, started, completed) = seeded_probe_request(&store);
    response_complete(&store, &snapshot.identity.attempt_id);
    let baseline = {
        let connection = store.lock().unwrap();
        [REQUEST_START_PROBE_SQL, REQUEST_OUTCOME_PROBE_SQL]
            .map(|sql| probe_sql_work(&connection, sql, &snapshot.request_id))
    };
    let giant = "unrelated-original-event".repeat(48_000);
    assert!(giant.len() > 1_048_576);
    for ordinal in 0..16 {
        let attempt = AttemptId::new(format!("unrelated-probe-attempt-{ordinal}"));
        store
            .append_fixture_event(envelope(
                store.conversation_id(),
                &format!("{ordinal}-{giant}"),
                Some(attempt.clone()),
                RuntimeEvent::AttemptStarted {
                    attempt_id: attempt.clone(),
                },
            ))
            .unwrap();
        response_complete(&store, &attempt);
    }
    let cut = store.observation_read_cut().unwrap();
    let mut connection = store.lock().unwrap();
    for (index, sql) in [REQUEST_START_PROBE_SQL, REQUEST_OUTCOME_PROBE_SQL]
        .into_iter()
        .enumerate()
    {
        let (rows, steps) = probe_sql_work(&connection, sql, &snapshot.request_id);
        let (baseline_rows, baseline_steps) = baseline[index];
        assert_eq!(rows, baseline_rows);
        assert!(
            steps <= baseline_steps + 1,
            "{steps} vs {baseline_steps}: {sql}"
        );
    }
    let transaction = connection.transaction().unwrap();
    REQUEST_PROBE_WORK.with(|work| work.set((0, 0)));
    assert_original_probe_event(
        find_request_start_event(&transaction, &snapshot.request_id).unwrap(),
        &started,
    );
    assert_original_probe_event(
        find_request_outcome_event(&transaction, &snapshot.request_id).unwrap(),
        &completed,
    );
    let (rows, bytes) = REQUEST_PROBE_WORK.with(std::cell::Cell::get);
    assert_eq!(rows, 2);
    assert!(
        bytes < 4096,
        "only original selected envelopes were loaded: {bytes}"
    );
    assert!(
        find_request_start_event(&transaction, &RequestId::new("absent-request"))
            .unwrap()
            .is_none()
    );
    assert!(
        find_request_outcome_event(&transaction, &RequestId::new("absent-request"))
            .unwrap()
            .is_none()
    );
    assert_eq!(REQUEST_PROBE_WORK.with(std::cell::Cell::get), (rows, bytes));
    drop(transaction);
    drop(connection);
    assert_eq!(store.observation_read_cut().unwrap(), cut);
}

pub(super) fn insert_corrupt_probe_fact(connection: &Connection, event: &RuntimeEventEnvelope) {
    connection.execute(
        "INSERT INTO entries(wire_sequence,event_id,wire_conversation_id,attempt_id,turn_id,event_json,event_timestamp,id,context,kind,at) VALUES(?1,?2,?3,?4,?5,?6,?7,(SELECT coalesce(max(position),0) FROM entries)+?1,0,'test_journal',0)",
        params![event.sequence,event.event_id.as_str(),event.conversation_id.as_str(),event.attempt_id.as_ref().map(AttemptId::as_str),event.turn_id.as_ref().map(TurnId::as_str),serde_json::to_string(event).unwrap(),event.timestamp.to_rfc3339()],
    ).unwrap();
}

#[test]
fn t14_t19_native_request_probe_rejects_duplicate_original_starts_and_owner_mismatch() {
    let store = store();
    let (snapshot, started, completed) = seeded_probe_request(&store);
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    let mut wrong_owner = started.clone();
    wrong_owner.turn_id = Some(TurnId::new("foreign-selected-step"));
    transaction
        .execute(
            "UPDATE entries SET event_json=?1 WHERE wire_sequence=?2",
            params![
                serde_json::to_string(&wrong_owner).unwrap(),
                started.sequence
            ],
        )
        .unwrap();
    assert!(matches!(
        require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id),
        Err(StoreError::InvalidReference(_))
    ));
    transaction
        .execute(
            "UPDATE entries SET event_json=?1 WHERE wire_sequence=?2",
            params![serde_json::to_string(&started).unwrap(), started.sequence],
        )
        .unwrap();
    let (metadata, actual_start, actual_completion) =
        require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id)
            .unwrap();
    assert_eq!(metadata.0, snapshot);
    assert_eq!(
        (actual_start, actual_completion),
        (started.sequence, Some(completed.sequence))
    );
    let mut duplicate = started;
    duplicate.sequence = completed.sequence + 1;
    duplicate.event_id = EventId::new("corrupt-duplicate-request-start");
    insert_corrupt_probe_fact(&transaction, &duplicate);
    REQUEST_PROBE_WORK.with(|work| work.set((0, 0)));
    assert!(
        matches!(find_request_start_event(&transaction, &snapshot.request_id), Err(StoreError::InvalidReference(message)) if message.contains("duplicate request-start"))
    );
    assert_eq!(REQUEST_PROBE_WORK.with(std::cell::Cell::get).0, 2);
}

#[test]
fn t14_t19_native_request_outcome_probe_keeps_earliest_original_success_or_failure() {
    let store = store();
    let (snapshot, _, completed) = seeded_probe_request(&store);
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    let mut failed = completed.clone();
    failed.sequence += 1;
    failed.event_id = EventId::new("corrupt-later-request-failure");
    failed.event = RuntimeEvent::ModelRequestFailed {
        owner: rustx_model::snapshot::ModelRequestOwner::Agent {
            identity: snapshot.identity.clone(),
        },
        request_id: snapshot.request_id.clone(),
        error: rustx_model::error::ModelError::timeout(
            rustx_model::deadline::ModelTimeoutPhase::ResponseStart,
        ),
        usage: None,
        generation: None,
    };
    insert_corrupt_probe_fact(&transaction, &failed);
    assert_original_probe_event(
        find_request_outcome_event(&transaction, &snapshot.request_id).unwrap(),
        &completed,
    );
    failed.sequence = completed.sequence;
    failed.event_id = completed.event_id.clone();
    let mut later_success = completed;
    later_success.sequence += 1;
    later_success.event_id = EventId::new("corrupt-later-request-failure");
    for event in [&failed, &later_success] {
        transaction
            .execute(
                "UPDATE entries SET event_json=?1 WHERE wire_sequence=?2",
                params![serde_json::to_string(event).unwrap(), event.sequence],
            )
            .unwrap();
    }
    REQUEST_PROBE_WORK.with(|work| work.set((0, 0)));
    assert_original_probe_event(
        find_request_outcome_event(&transaction, &snapshot.request_id).unwrap(),
        &failed,
    );
    assert_eq!(REQUEST_PROBE_WORK.with(std::cell::Cell::get).0, 1);
}

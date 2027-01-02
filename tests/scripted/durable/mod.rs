pub use rustx_session::sqlite::test_support::*;
pub use rustx_session::sqlite::*;

pub mod auxiliary_supervision;
pub mod compaction_resources_tests;
pub mod model_snapshot_tests;
pub mod observation;
pub mod projection_store_tests;
pub mod projection_tests;
pub mod request_tests;
pub mod workflow_trace_tests;

fn finish_attempt(store: &Session, snapshot: &rustx_session::model::snapshot::RequestSnapshot) {
    let attempt = snapshot.identity.attempt_id.clone();
    store
        .append_fixture_event(envelope(
            store.conversation_id(),
            "",
            Some(attempt.clone()),
            rustx_events::types::RuntimeEvent::AttemptTimedOut {
                attempt_id: attempt,
            },
        ))
        .unwrap();
}

pub(crate) fn prepare_numbered_turn(
    store: &Session,
    snapshot: &rustx_session::model::snapshot::RequestSnapshot,
) {
    let turn = snapshot.identity.turn.as_str().parse().unwrap();
    if turn == 1 {
        store.open_request_turn(snapshot).unwrap();
    } else {
        store
            .advance_turn(
                &snapshot.identity.attempt_id,
                turn,
                rustx_session::TurnStep::Start,
            )
            .unwrap();
    }
}

pub(crate) fn seed_completed_requests(
    store: &Session,
    count: u32,
    tools: &[rustx_transcript::tools::types::ModelToolDefinition],
) {
    let revision = store.load_head().unwrap().revision;
    for ordinal in 1..=count {
        let mut snapshot =
            progress_request_snapshot("previous", &ordinal.to_string(), 0, revision, vec![]);
        snapshot.tool_definitions = tools.to_vec();
        freeze_test_input(store, &mut snapshot, &[]);
        prepare_numbered_turn(store, &snapshot);
        store
            .commit_model_turn_start(&[], &snapshot, chrono::Utc::now())
            .unwrap();
        complete_fixture_request(store, &snapshot.identity);
    }
    response_complete(store, &rustx_identity::AttemptId::new("previous"));
}

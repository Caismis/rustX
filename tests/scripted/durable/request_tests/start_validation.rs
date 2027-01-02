use rustx_session::sqlite::request::configuration;

use rustx_model::snapshot::ModelRequestOwner;
use rustx_session::model::snapshot::RequestSnapshot;
use rustx_session::sqlite::journal::reference::*;
use rustx_session::sqlite::journal::*;
use rustx_session::sqlite::request::snapshot::*;
use rustx_session::sqlite::request::*;
use rustx_session::sqlite::test_support::*;
use rustx_session::sqlite::*;

use chrono::Utc;
use rustx_events::types::RuntimeEvent;
use rustx_identity::{AttemptId, RequestId};
use rustx_session::StoreError;
use rustx_transcript::message::types::MessageBlock;

pub(super) fn fresh_start_fixture() -> (Session, RequestSnapshot, Vec<MessageBlock>) {
    let store = store();
    let messages = (0..64)
        .map(|index| user_message(&format!("one-pass-{index}"), &"水🙂".repeat(300)))
        .collect::<Vec<_>>();
    store.initialize(&messages).unwrap();
    let mut snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
    freeze_test_input(&store, &mut snapshot, &[]);
    store.open_request_turn(&snapshot).unwrap();
    (store, snapshot, messages)
}

#[test]
fn t14_t19_t20_fresh_request_start_uses_prepared_input_and_rejects_duplicates() {
    let (store, snapshot, messages) = fresh_start_fixture();
    let expected = snapshot.reconstruct_from_canonical(&messages).unwrap();
    take_request_input_reconstructions();
    let first = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    assert_eq!(take_request_input_reconstructions(), (0, 0));
    assert_eq!(
        store.load_request_snapshot(&snapshot.request_id).unwrap(),
        snapshot
    );
    assert_eq!(
        store
            .reconstruct_model_request(&snapshot.request_id)
            .unwrap(),
        expected
    );
    let journal = store.read_events(Some(2), 32).unwrap().events;
    assert_eq!(journal.len(), 1);
    assert_eq!(journal[0].sequence, first.started.sequence);
    validate_request_start_metadata(&snapshot, &journal[0]).unwrap();
    let stored: String = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT content->'$.snapshot' FROM documents WHERE kind='request' AND key=?1",
            [snapshot.request_id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        configuration::full(&store.lock().unwrap(), &stored, 64 * 1024 * 1024)
            .unwrap()
            .0,
        {
            let mut metadata = snapshot.clone();
            metadata.input.clear();
            metadata
        }
    );
    take_request_input_reconstructions();
    assert!(
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .is_err()
    );
    assert_eq!(take_request_input_reconstructions(), (0, 0));

    assert_eq!(store.read_events(Some(2), 32).unwrap().events, journal);
    let mut conflicting = snapshot.clone();
    conflicting
        .effective_system_prompt
        .push_str("different frozen input");
    assert!(
        store
            .commit_model_turn_start(&[], &conflicting, Utc::now())
            .is_err()
    );
    assert_eq!(store.read_events(Some(2), 32).unwrap().events, journal);
    assert_eq!(store.load_canonical().unwrap(), messages);
}

#[test]
fn t14_t19_reading_a_frozen_request_rejects_changed_snapshot_or_selected_original() {
    for action in [
        "UPDATE documents SET content=json_set(content,'$.snapshot.effective_system_prompt','changed original R') WHERE kind='request'",
        "UPDATE entries SET record=json_set(record,'$.message',json(json_set(record->>'$.message','$.content[0].text','changed original C'))) WHERE message_ordinal=1",
    ] {
        let (store, snapshot, _) = fresh_start_fixture();
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .unwrap();
        store.lock().unwrap().execute_batch(action).unwrap();
        assert!(
            store
                .reconstruct_model_request(&snapshot.request_id)
                .is_err()
        );
        assert!(
            store
                .commit_model_turn_start(&[], &snapshot, Utc::now())
                .is_err()
        );
        assert_eq!(store.event_high_watermark().unwrap(), 3);
    }
}

#[test]
fn t14_t19_generic_request_start_reference_still_reconstructs_and_rejects_tamper() {
    let (store, snapshot, messages) = fresh_start_fixture();
    let original = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started;
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    take_request_input_reconstructions();
    validate_event_reference(&transaction, &original).unwrap();
    assert_eq!(take_request_input_reconstructions(), (1, messages.len()));
    let mut foreign = original.clone();
    foreign.attempt_id = Some(AttemptId::new("different-native-owner"));
    assert!(validate_event_reference(&transaction, &foreign).is_err());
    assert_eq!(take_request_input_reconstructions(), (0, 0));
    transaction.execute(
        "UPDATE entries SET record=json_set(record,'$.message',json(json_set(record->>'$.message','$.content[0].text','changed after start'))) WHERE message_ordinal=1", [],
    ).unwrap();
    assert!(matches!(
        validate_event_reference(&transaction, &original),
        Err(StoreError::InvalidReference(message)) if message.contains("frozen request input integrity mismatch")
    ));
    assert_eq!(take_request_input_reconstructions(), (0, 0));
    transaction.rollback().unwrap();
    drop(connection);
    assert_eq!(store.load_canonical().unwrap(), messages);
    assert_eq!(store.presentation_frontier().unwrap(), original.sequence);
}

#[test]
fn t14_t19_validated_fresh_start_cannot_cross_transaction_or_request_identity() {
    let (store, snapshot, _) = fresh_start_fixture();
    let event = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap()
        .started;
    let mut first = store.lock().unwrap();
    let transaction = first.transaction().unwrap();
    reconstruct_request_start_reference(&transaction, &event).unwrap();
    let foreign_store = rustx_session::sqlite::test_support::store();
    foreign_store.initialize(&[]).unwrap();
    let mut second = foreign_store.lock().unwrap();
    let foreign_transaction = second.transaction().unwrap();
    let mut foreign = event.clone();
    foreign.conversation_id = foreign_store.conversation_id().clone();
    assert!(
        persist_event_tx(
            foreign_store.connection_owner(),
            &rustx_session::sqlite::WriteTx::detached(&foreign_transaction),
            foreign_store.conversation_id(),
            foreign,
        )
        .is_err()
    );
    let original = event.sequence;
    let mut different_request = event;
    different_request.event = RuntimeEvent::ModelRequestStarted {
        owner: ModelRequestOwner::Agent {
            identity: snapshot.identity.clone(),
        },
        request_id: RequestId::new("unrelated-request"),
        model: snapshot.invocation.model.clone(),
    };
    assert!(
        persist_event_tx(
            store.connection_owner(),
            &rustx_session::sqlite::WriteTx::detached(&transaction),
            store.conversation_id(),
            different_request,
        )
        .is_err()
    );
    assert_eq!(
        transaction
            .query_row("SELECT max(wire_sequence) FROM entries", [], |row| row
                .get::<_, u64>(0))
            .unwrap(),
        original
    );
    assert_eq!(
        foreign_transaction
            .query_row(
                "SELECT count(*) FROM entries WHERE wire_sequence IS NOT NULL",
                [],
                |row| row.get::<_, u64>(0)
            )
            .unwrap(),
        0
    );
}

use rustx_session::sqlite::request::configuration;

use rustx_session::model::snapshot::RequestSnapshot;
use rustx_session::sqlite::journal::reference::*;
use rustx_session::sqlite::request::snapshot::*;
use rustx_session::sqlite::request::*;
use rustx_session::sqlite::test_support::*;
use rustx_session::sqlite::*;

use chrono::Utc;
use rusqlite::params;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_identity::{AttemptId, PublicationStreamId, RequestId, TurnId};
use rustx_session::StoreError;
use rustx_session::stream::{PublicationFrame, PublicationStreamStart};
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::AssistantMessageBlock;
use rustx_transcript::message::types::{AssistantContentBlock, ContentBlockIndex, MessageBlock};
use rustx_transcript::model::finish::ModelFinishReason;

pub(super) fn snapshot_fixture() -> (Session, RequestSnapshot, RuntimeEventEnvelope) {
    let store = store();
    store.initialize(&[]).unwrap();
    let mut snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
    snapshot.effective_system_prompt = "original frozen 水🙂 input".repeat(4096);
    store.open_request_turn(&snapshot).unwrap();
    freeze_test_input(&store, &mut snapshot, &[]);
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    let mut event = envelope(
        store.conversation_id(),
        "provider-outcome-reuse",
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
    event.turn_id = Some(snapshot.identity.turn.clone());
    (store, snapshot, event)
}

pub(super) fn take_snapshot_work() -> (usize, usize) {
    REQUEST_SNAPSHOT_READ_WORK.with(|work| work.replace((0, 0)))
}

fn take_configuration_decodes() -> usize {
    configuration::CONFIGURATION_DECODES.with(|count| count.replace(0))
}

fn assert_no_snapshot_decode() {
    assert_eq!(take_snapshot_work(), (0, 0));
    assert_eq!(take_configuration_decodes(), 0);
}

#[test]
fn t14_t19_t20_provider_outcomes_validate_their_own_request_identity_without_snapshot_reads() {
    let (store, snapshot, mut event) = snapshot_fixture();
    let mut connection = store.lock().unwrap();
    let transaction = connection.transaction().unwrap();
    for failed in [false, true] {
        if failed {
            event.event = RuntimeEvent::ModelRequestFailed {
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
        }
        take_snapshot_work();
        take_configuration_decodes();
        validate_event_reference(&transaction, &event).unwrap();
        for field in 0..3 {
            let mut foreign = event.clone();
            match field {
                0 => foreign.attempt_id = Some(AttemptId::new("foreign")),
                1 => foreign.turn_id = Some(TurnId::new("foreign")),
                _ => {
                    let (RuntimeEvent::ModelRequestCompleted {
                        request_id: request,
                        ..
                    }
                    | RuntimeEvent::ModelRequestFailed {
                        request_id: request,
                        ..
                    }) = &mut foreign.event
                    else {
                        unreachable!()
                    };
                    *request = RequestId::new("different-request");
                }
            }
            assert!(matches!(
                validate_event_reference(&transaction, &foreign),
                Err(StoreError::InvalidReference(_))
            ));
        }
        assert_no_snapshot_decode();
    }
}

#[test]
fn t14_t19_lost_request_source_refuses_owner_and_snapshot_reads() {
    for missing in [
        "DELETE FROM entries WHERE kind_code=3; DELETE FROM event_refs WHERE kind_code=3",
        "DELETE FROM documents WHERE kind='request'",
    ] {
        let (store, snapshot, _) = snapshot_fixture();
        store
            .lock()
            .unwrap()
            .execute_batch(&format!(
                "PRAGMA foreign_keys=OFF; {missing}; PRAGMA foreign_keys=ON;"
            ))
            .unwrap();
        assert!(
            store.load_request_owner(&snapshot.request_id).is_err(),
            "{missing}"
        );
        assert!(
            store.load_request_snapshot(&snapshot.request_id).is_err(),
            "{missing}"
        );
    }
}

pub(super) fn publication_start(snapshot: &RequestSnapshot) -> PublicationStreamStart {
    PublicationStreamStart {
        stream_id: PublicationStreamId::for_request(
            &snapshot.identity.attempt_id,
            &snapshot.provisional_message_id,
        ),
        attempt_id: snapshot.identity.attempt_id.clone(),
        turn_id: snapshot.identity.turn.clone(),
        request_id: snapshot.request_id.clone(),
        message_id: snapshot.provisional_message_id.clone(),
    }
}

#[test]
fn t14_t19_t20_live_output_and_settlement_do_not_read_the_request_snapshot() {
    for discard in [false, true] {
        let (store, snapshot, outcome) = snapshot_fixture();
        let start = publication_start(&snapshot);
        take_snapshot_work();
        take_configuration_decodes();

        let frame = PublicationFrame {
            stream_id: start.stream_id.clone(),
            message_id: start.message_id.clone(),
            sequence: 0,
            payload: rustx_session::stream::PublicationPayload::TextSuffix {
                block_index: ContentBlockIndex::new(0),
                suffix: "original released output".into(),
            },
        };
        let before = store.presentation_frontier().unwrap();
        let (receipts, began) = store.hold_publication_frames(&start, vec![frame]).unwrap();
        assert!(began);
        assert_eq!(receipts.revision(), 1);
        assert_eq!(take_snapshot_work(), (0, 0));
        assert_eq!(take_configuration_decodes(), 0);
        assert_eq!(store.presentation_frontier().unwrap(), before);
        if discard {
            store.abort_publication(&start, Utc::now()).unwrap();
            assert_eq!(take_snapshot_work(), (0, 0));
            assert_eq!(take_configuration_decodes(), 0);
        } else {
            let message = MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: start.message_id.clone(),
                content: vec![AssistantContentBlock::Text(TextBlock {
                    text: "original released output".into(),
                })],
            });
            let mut committed = envelope(
                store.conversation_id(),
                "canonical-reuse",
                Some(start.attempt_id.clone()),
                RuntimeEvent::AssistantMessageCommitted {
                    aborted: false,
                    message_id: start.message_id.clone(),
                },
            );
            committed.turn_id = Some(start.turn_id.clone());
            store
                .settle_model_turn(rustx_session::ModelTurnSettlement {
                    start: &start,
                    provider: outcome,
                    assistant: &message,
                    canonical: committed,
                    frames: &[PublicationFrame {
                        stream_id: start.stream_id.clone(),
                        message_id: start.message_id.clone(),
                        sequence: 1,
                        payload: rustx_session::stream::PublicationPayload::TerminalOnly,
                    }],
                    start_tools: &[],
                    batch: rustx_session::work::BatchPolicy::default(),
                    stop_hooks: None,
                })
                .unwrap();
            assert_eq!(store.load_canonical().unwrap(), vec![message]);
            assert_no_snapshot_decode();
        }
        assert_eq!(
            store.load_request_snapshot(&snapshot.request_id).unwrap(),
            snapshot
        );
    }
}

pub(super) fn selected_snapshot_fixture() -> (Session, RequestSnapshot) {
    let store = store();
    let messages: Vec<_> = (0..8)
        .map(|index| user_message(&format!("selected-{index}"), &"original 水".repeat(4096)))
        .collect();
    store.initialize(&messages).unwrap();
    let mut snapshot = test_request_snapshot(store.load_head().unwrap().revision, invocation());
    freeze_test_input(&store, &mut snapshot, &[]);
    store.open_request_turn(&snapshot).unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    (store, snapshot)
}

#[test]
fn history_reconstructs_one_verified_snapshot_and_distinguishes_absence_from_corruption() {
    use crate::runtime::{RequestHistory, RequestHistoryError};

    let store = std::sync::Arc::new(store());
    append_completed_turns(&store, 1, 1, true);
    let snapshots = store.read_request_snapshots(None, 2).unwrap().snapshots;
    assert_eq!(snapshots.len(), 2);
    let target = &snapshots[1];
    let expected = store.reconstruct_model_request(&target.request_id).unwrap();
    let history = RequestHistory::new(&store);
    take_snapshot_work();
    assert_eq!(history.reconstruct(&target.identity).unwrap(), expected);
    assert_eq!(take_snapshot_work().0, 1);

    let mut missing = target.identity.clone();
    missing.retry_number += 1;
    assert_eq!(history.get(&missing).unwrap(), None);
    assert_eq!(
        history.reconstruct(&missing),
        Err(RequestHistoryError::NotFound(missing))
    );
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE documents SET content=json_set(content,'$.snapshot.identity.retry_number',99)
         WHERE kind='request' AND key=?1",
            [target.request_id.as_str()],
        )
        .unwrap();
    assert!(matches!(
        history.reconstruct(&target.identity),
        Err(RequestHistoryError::Reconstruction(_))
    ));
    assert_eq!(
        history.get(&snapshots[0].identity).unwrap().as_ref(),
        Some(&snapshots[0])
    );
}

#[test]
fn normalized_request_metadata_publication_never_hydrates_selected_input_bodies() {
    let (store, snapshot) = selected_snapshot_fixture();
    let encoded = encode_snapshot(&snapshot).unwrap();
    let normalized: RequestSnapshot = decode(&encoded, "normalized test request").unwrap();
    assert!(normalized.input.is_empty());
    assert!(encoded.len() < serde_json::to_vec(&snapshot).unwrap().len());
    {
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        let (metadata, _, _) =
            require_started_request_tx(&transaction, store.conversation_id(), &snapshot.request_id)
                .unwrap();
        assert!(metadata.input.is_empty());
        assert_eq!(metadata.identity, snapshot.identity);
    }
    store
        .hold_publication_frames(
            &publication_start(&snapshot),
            vec![PublicationFrame {
                stream_id: publication_start(&snapshot).stream_id,
                message_id: snapshot.provisional_message_id.clone(),
                sequence: 0,
                payload: rustx_session::stream::PublicationPayload::TextSuffix {
                    block_index: ContentBlockIndex::new(0),
                    suffix: "output".into(),
                },
            }],
        )
        .unwrap();
    assert_eq!(
        store.load_request_snapshot(&snapshot.request_id).unwrap(),
        snapshot
    );
}

#[test]
fn normalized_request_resource_budget_charges_metadata_and_the_exact_flat_input_array() {
    let (store, snapshot) = selected_snapshot_fixture();
    let bytes = serde_json::to_vec(&snapshot).unwrap().len();
    let normalized = encode_snapshot(&snapshot).unwrap();
    assert_eq!(
        bytes,
        normalized.len() - 2 + serde_json::to_vec(&snapshot.input).unwrap().len()
    );
    let cut = store.compaction_resource_cut().unwrap();
    let mut limits = rustx_session::context_resources::ResourceLimits {
        record_bytes: bytes - 1,
        page_bytes: bytes - 1,
        ..rustx_session::context_resources::ResourceLimits::default()
    };
    assert!(
        store
            .compaction_request(&cut, &snapshot.request_id, limits)
            .is_err()
    );
    limits.record_bytes = bytes;
    limits.page_bytes = bytes;
    assert_eq!(
        store
            .compaction_request(&cut, &snapshot.request_id, limits)
            .unwrap(),
        snapshot
    );
}

#[test]
fn normalized_request_metadata_budget_rejects_before_returning_any_owned_json() {
    let (store, snapshot) = selected_snapshot_fixture();
    let metadata_bytes = encode_snapshot(&snapshot).unwrap().len();
    let full_bytes = serde_json::to_vec(&snapshot).unwrap().len();
    let connection = store.lock().unwrap();
    let stored_bytes: usize = connection
        .query_row(
            "SELECT octet_length(content->'$.snapshot') FROM documents WHERE kind='request' AND key=?1",
            [snapshot.request_id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    take_snapshot_work();
    assert!(
        load_request_snapshot_bounded(
            &connection,
            store.conversation_id(),
            &snapshot.request_id,
            metadata_bytes - 1,
        )
        .is_err()
    );
    assert_eq!(take_snapshot_work(), (1, 0));
    assert!(
        load_request_snapshot_bounded(
            &connection,
            store.conversation_id(),
            &snapshot.request_id,
            metadata_bytes,
        )
        .is_err()
    );
    assert_eq!(take_snapshot_work(), (1, stored_bytes));
    assert_eq!(
        load_request_snapshot_bounded(
            &connection,
            store.conversation_id(),
            &snapshot.request_id,
            full_bytes,
        )
        .unwrap(),
        snapshot
    );
    assert_eq!(take_snapshot_work(), (1, stored_bytes));
}

pub(super) fn assert_manifest_digest_rejected<T>(result: &Result<T, StoreError>) {
    assert!(matches!(result, Err(StoreError::InvalidReference(_))));
    assert_eq!(
        MANIFEST_DIGEST_READ_WORK.with(|work| work.replace((0, 0))),
        (1, 0)
    );
}

#[test]
fn normalized_request_digest_guards_every_reader_before_materializing_malformed_cells() {
    use rusqlite::types::Value;
    let (store, snapshot) = selected_snapshot_fixture();
    let before = store.presentation_frontier().unwrap();
    let (digest, started) = {
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        let digest: String = transaction
            .query_row(
                "SELECT content->>'$.manifest_digest' FROM documents WHERE kind='request' AND key=?1",
                [snapshot.request_id.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        (
            digest,
            find_request_start_event(&transaction, &snapshot.request_id)
                .unwrap()
                .unwrap(),
        )
    };
    for invalid in [
        Value::Text("x".repeat(131_072)),
        Value::Text("x".repeat(63)),
        Value::Integer(5),
    ] {
        {
            let mut connection = store.lock().unwrap();
            connection
                .execute_batch("PRAGMA ignore_check_constraints=ON")
                .unwrap();
            connection
                .execute(
                    "UPDATE documents SET content=json_set(content,'$.manifest_digest',?2) WHERE kind='request' AND key=?1",
                    params![snapshot.request_id.as_str(), invalid],
                )
                .unwrap();
            connection
                .execute_batch("PRAGMA ignore_check_constraints=OFF")
                .unwrap();
            MANIFEST_DIGEST_READ_WORK.with(|work| work.set((0, 0)));
            let transaction = connection.transaction().unwrap();
            assert_manifest_digest_rejected(&require_started_request_tx(
                &transaction,
                store.conversation_id(),
                &snapshot.request_id,
            ));
            assert_manifest_digest_rejected(&reconstruct_request_start_reference(
                &transaction,
                &started,
            ));
        }
        assert_manifest_digest_rejected(&store.load_request_snapshot(&snapshot.request_id));
        assert!(
            store
                .commit_model_turn_start(&[], &snapshot, Utc::now())
                .is_err()
        );
        assert_eq!(
            MANIFEST_DIGEST_READ_WORK.with(|work| work.replace((0, 0))),
            (0, 0)
        );
        assert_eq!(store.presentation_frontier().unwrap(), before);
    }
    store
        .lock()
        .unwrap()
        .execute(
            "UPDATE documents SET content=json_set(content,'$.manifest_digest',?2) WHERE kind='request' AND key=?1",
            params![snapshot.request_id.as_str(), digest],
        )
        .unwrap();
    assert_eq!(
        store.load_request_snapshot(&snapshot.request_id).unwrap(),
        snapshot
    );
    assert_eq!(
        MANIFEST_DIGEST_READ_WORK.with(|work| work.replace((0, 0))),
        (1, 64)
    );
    assert!(
        store
            .commit_model_turn_start(&[], &snapshot, Utc::now())
            .is_err()
    );
    assert_eq!(store.presentation_frontier().unwrap(), before);
}

#[test]
fn archived_normalized_request_preserves_the_exact_original_flat_snapshot() {
    let (store, snapshot) = selected_snapshot_fixture();
    store.archive_barrier().unwrap();
    let through = store.archive_frontiers().unwrap().0.requests;
    let (ordinal, json) = store
        .archive_record(archive::Authority::Requests, 0, through)
        .unwrap()
        .unwrap();
    assert_eq!(json, serde_json::to_string(&snapshot).unwrap());
    let restored: RequestSnapshot = decode(&json, "archived original snapshot").unwrap();
    assert_eq!(restored.input.len(), 8);
    assert_eq!(restored, snapshot);
    assert!(
        store
            .archive_record(archive::Authority::Requests, ordinal, through)
            .unwrap()
            .is_none()
    );
    store.archive_release().unwrap();
}

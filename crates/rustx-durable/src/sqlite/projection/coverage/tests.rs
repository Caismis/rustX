use super::*;
use crate::compaction_coverage::capture_digest;
use crate::{CanonicalStore, ConversationStore, ProjectionStore, SqliteConversationStore};
use rustx_types::context::checkpoint::{CheckpointItem, CheckpointMessage};
use rustx_types::context::coverage::{CoverageRoot, PrefixCoverage};
use rustx_types::message::content::TextBlock;
use rustx_types::message::types::{
    InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_types::model::projected::{
    CanonicalMessageRef, DerivedModelMessage, ProjectedMessage, SemanticTransformation,
};
use rustx_types::runtime::identity::MessageId;

fn message(n: usize) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(format!("coverage-{n}")),
        content: vec![UserContentBlock::Text(TextBlock {
            text: format!("source {n}"),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    })
}

fn record(store: &SqliteConversationStore, count: usize) -> PrefixCoverage {
    let cut = store.compaction_resource_cut().unwrap();
    let history = store.projected_history().unwrap();
    PrefixCoverage::from_capture(
        cut.clone(),
        count.try_into().unwrap(),
        capture_digest(&cut, &history.messages, count).unwrap(),
        10,
        "a".repeat(64),
        None,
    )
    .unwrap()
}

fn candidate(store: &SqliteConversationStore, record: &PrefixCoverage) -> CheckpointCandidate {
    let cut = store.compaction_resource_cut().unwrap();
    let history = store.projected_history().unwrap();
    let count = record.captured_prefix_items as usize;
    let summary = CheckpointItem {
        message: CheckpointMessage::Derived(Box::new(DerivedModelMessage {
            message: ProjectedMessage::User {
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "summary".into(),
                })],
                source: UserSource::Runtime,
                kind: rustx_types::model::projected::ProjectedUserKind::CompactionContext,
                timestamp: None,
            },
            sources: history
                .messages
                .shared_iter()
                .take(count)
                .map(|source| {
                    CanonicalMessageRef::of(store.conversation_id(), source.as_canonical().unwrap())
                })
                .collect(),
            checkpoint_sources: [].into(),
            transformations: vec![SemanticTransformation::Summary],
        })),
        call_sources: Vec::new(),
        result_call: None,
    };
    let mut items = vec![summary];
    items.extend(
        history
            .checkpoint_items(None)
            .unwrap()
            .into_iter()
            .skip(count),
    );
    CheckpointCandidate {
        checkpoint_id: CheckpointId::new("coverage-new"),
        expected_head: None,
        base_frontier: cut.ledger,
        read_cut: cut,
        items: items.try_into().unwrap(),
        prefix_coverage: Some(record.clone()),
        summary_metadata: None,
        summary_generation: None,
    }
}

#[test]
fn captured_prefix_requires_exact_cut_digest_and_frontier() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    store
        .initialize(&[message(1), message(2), message(3)])
        .unwrap();
    let record = record(&store, 1);
    let connection = store.lock().unwrap();
    captured_history(&connection, store.conversation_id(), &record).unwrap();
    let mut forged_frontier = record.clone();
    forged_frontier.retired_through = 2;
    assert!(captured_history(&connection, store.conversation_id(), &forged_frontier).is_err());
    let mut forged_root = record.clone();
    forged_root.root = CoverageRoot::LedgerGenesis {
        conversation_id: ConversationId::new("conv_019a0000-0000-7000-8000-000000000004"),
    };
    assert!(captured_history(&connection, store.conversation_id(), &forged_root).is_err());
    let mut changed_digest = record.clone();
    changed_digest.capture_digest = "b".repeat(64);
    assert!(captured_history(&connection, store.conversation_id(), &changed_digest).is_err());
    let mut out_of_range = record;
    out_of_range.captured_prefix_items = 4;
    assert!(captured_history(&connection, store.conversation_id(), &out_of_range).is_err());
}

#[test]
fn coverage_replays_a_spilled_prefix_at_its_frozen_cut_and_keeps_the_new_tail() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[]).unwrap();
    for n in 1..=33 {
        let mut large = message(n);
        let MessageBlock::User(user) = &mut large else {
            unreachable!()
        };
        user.content = vec![UserContentBlock::Text(TextBlock {
            text: format!("{n}:{}", "x".repeat(512 * 1024)),
        })];
        store.append_canonical(&large).unwrap();
    }
    let record = record(&store, 33);
    store.append_canonical(&message(34)).unwrap();
    let candidate = candidate(&store, &record);
    let connection = store.lock().unwrap();
    let history = captured_history(&connection, store.conversation_id(), &record).unwrap();
    assert_eq!(history.messages.len(), 33);
    assert_eq!(history.cut.ledger, record.capture_cut.ledger);
    assert!(history.messages.visible_bytes(0..33).unwrap() > 16 * 1024 * 1024);
    assert_eq!(
        history.messages.try_shared(32).unwrap().canonical_id(),
        Some(message(33).id())
    );
    drop(history);
    validate_current_suffix(
        &connection,
        store.conversation_id(),
        &candidate,
        &record,
        None,
        None,
    )
    .unwrap();
    let mut missing = candidate;
    missing.items.edit_fixture(|items| {
        items.pop();
    });
    assert!(
        validate_current_suffix(
            &connection,
            store.conversation_id(),
            &missing,
            &record,
            None,
            None
        )
        .is_err()
    );
}

#[test]
fn summary_proof_authenticates_the_last_byte_beyond_the_old_encoding_limits() {
    use crate::compaction_coverage::VerifiedPrefixCoverage;
    use rustx_types::runtime::cancellation::CancellationSignal;
    use rustx_types::runtime::types::{TokenMeasurement, TokenMeasurementSource};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("large-summary.sqlite");
    let scope = ConversationId::generate();
    let store = SqliteConversationStore::open(scope.clone(), &path).unwrap();
    store.initialize(&[message(1)]).unwrap();
    let record = record(&store, 1);
    let history = store.projected_history().unwrap();
    let mut value = candidate(&store, &record);
    let CheckpointMessage::Derived(summary) = &mut value.items.first_mut().unwrap().message else {
        unreachable!()
    };
    let ProjectedMessage::User { content, .. } = &mut summary.message else {
        unreachable!()
    };
    *content = vec![UserContentBlock::Text(TextBlock {
        text: "a".repeat(16 * 1024 * 1024 + 1),
    })];
    let proof = VerifiedPrefixCoverage::seal(
        record.clone(),
        &history.messages,
        None,
        summary,
        None,
        false,
    )
    .unwrap();
    assert!(proof.authorizes(&record, summary, None));
    let replace_last = |summary: &mut DerivedModelMessage, before, after| {
        let ProjectedMessage::User { content, .. } = &mut summary.message else {
            unreachable!()
        };
        let UserContentBlock::Text(text) = &mut content[0] else {
            unreachable!()
        };
        assert_eq!(text.text.pop(), Some(before));
        text.text.push(after);
    };
    replace_last(summary, 'a', 'b');
    assert!(!proof.authorizes(&record, summary, None));
    replace_last(summary, 'b', 'a');
    let operation_id = CompactionOperationId::new("large-summary");
    let receipt = store
        .commit_projection(ProjectionCommitInput {
            direct: crate::DirectDeclarations::default(),
            code_mode: None,
            grant: CancellationSignal::new()
                .authorize_compaction_commit(operation_id.clone())
                .unwrap(),
            operation_id,
            candidate: value,
            prefix_proof: Some(proof),
            owner: store.projection_owner(None).unwrap(),
            tokens_before: TokenMeasurement {
                input_tokens: 100,
                source: TokenMeasurementSource::Estimated,
            },
            estimated_tokens_after: 10,
            occupancy: None,
            turn_id: None,
            timestamp: chrono::Utc::now(),
        })
        .unwrap();
    let fingerprint = receipt.checkpoint.fingerprint.clone();
    drop(receipt);
    drop(store);
    let store = SqliteConversationStore::open(scope, &path).unwrap();
    let reopened = store.projected_history().unwrap();
    assert_eq!(
        reopened.checkpoint_fingerprint.as_deref(),
        Some(fingerprint.as_str())
    );
    assert_eq!(reopened.messages.len(), 1);
    assert!(reopened.messages.visible_bytes(0..1).unwrap() > 16 * 1024 * 1024);
    let owner = store.projection_head().unwrap().unwrap();
    assert_eq!(
        reopened.checkpoint_items(Some(&owner)).unwrap(),
        owner.candidate.items.fixture_items()
    );
    let mut forged = reopened;
    let mut changed = forged.messages[0].clone();
    let rustx_types::model::input::ModelInputMessage::Derived(summary) = &mut changed else {
        unreachable!()
    };
    summary.checkpoint_sources.fixture_mut()[0]
        .content_digest
        .clear();
    forged.input_manifest = forged
        .input_manifest
        .replace(store.conversation_id(), 0, &changed);
    assert!(forged.checkpoint_items(Some(&owner)).is_err());
}

#[test]
fn large_summary_proof_survives_cold_selection_and_primary_request_replay() {
    use crate::RequestStore;
    use crate::compaction_coverage::VerifiedPrefixCoverage;
    use crate::sqlite::bounded_work_tests::freeze_native_input;
    use crate::sqlite::test_support::{progress_request_snapshot, user_message};
    use rustx_types::runtime::cancellation::CancellationSignal;
    use rustx_types::runtime::types::{TokenMeasurement, TokenMeasurementSource};

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("large-proof.sqlite");
    let scope = ConversationId::generate();
    let open = || SqliteConversationStore::open(scope.clone(), &path).unwrap();
    let store = open();
    let count = 8192;
    let messages: Vec<_> = (0..count)
        .map(|n| user_message(&format!("{n:0900}"), "small"))
        .collect();
    store.initialize(&messages).unwrap();
    drop(messages);
    let record = record(&store, count);
    let value = candidate(&store, &record);
    let CheckpointMessage::Derived(summary) = &value.items.first().unwrap().message else {
        unreachable!()
    };
    assert!(summary.sources.is_spooled());
    let mut size = rustx_types::model::projected::DigestWriter::default();
    serde_json::to_writer(&mut size, &summary.sources).unwrap();
    assert!(size.finish().0 > 8 * 1024 * 1024);
    let proof = VerifiedPrefixCoverage::seal(
        record,
        &store.projected_history().unwrap().messages,
        None,
        summary,
        None,
        false,
    )
    .unwrap();
    let operation_id = CompactionOperationId::new("large-proof");
    store
        .commit_projection(ProjectionCommitInput {
            direct: crate::DirectDeclarations::default(),
            code_mode: None,
            grant: CancellationSignal::new()
                .authorize_compaction_commit(operation_id.clone())
                .unwrap(),
            operation_id,
            candidate: value,
            prefix_proof: Some(proof),
            owner: store.projection_owner(None).unwrap(),
            tokens_before: TokenMeasurement {
                input_tokens: 100,
                source: TokenMeasurementSource::Estimated,
            },
            estimated_tokens_after: 10,
            occupancy: None,
            turn_id: None,
            timestamp: chrono::Utc::now(),
        })
        .unwrap();
    drop(store);
    let store = open();
    {
        let cold = store.projection_head().unwrap().unwrap();
        let CheckpointMessage::Derived(summary) = &cold.candidate.items.first().unwrap().message
        else {
            unreachable!()
        };
        assert!(summary.sources.is_spooled());
        assert_eq!(summary.sources.len(), count);
        for (n, source) in summary.sources.iter().enumerate() {
            assert_eq!(
                source,
                CanonicalMessageRef::of(
                    store.conversation_id(),
                    &user_message(&format!("{n:0900}"), "small")
                )
            );
        }
    }
    let mut snapshot =
        progress_request_snapshot("proof", "1", 0, store.load_head().unwrap().revision, vec![]);
    freeze_native_input(&store, &mut snapshot);
    assert!(serde_json::to_vec(&snapshot.input).unwrap().len() < 1024);
    store
        .commit_model_turn_start(&[], &snapshot, chrono::Utc::now())
        .unwrap();
    drop(store);
    let store = open();
    let request = store
        .reconstruct_model_request(&snapshot.request_id)
        .unwrap();
    assert_eq!(
        request.messages,
        store.projected_history().unwrap().messages
    );
}

#[test]
fn installation_retains_every_current_suffix_occurrence_once() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    store
        .initialize(&[message(1), message(2), message(3)])
        .unwrap();
    let record = record(&store, 1);
    store.append_canonical(&message(4)).unwrap();
    let candidate = candidate(&store, &record);
    let connection = store.lock().unwrap();
    validate_current_suffix(
        &connection,
        store.conversation_id(),
        &candidate,
        &record,
        None,
        None,
    )
    .unwrap();
    let mut missing = candidate.clone();
    missing.items.edit_fixture(|items| {
        items.pop();
    });
    assert!(
        validate_current_suffix(
            &connection,
            store.conversation_id(),
            &missing,
            &record,
            None,
            None
        )
        .is_err()
    );
    let mut reordered = candidate.clone();
    reordered.items.edit_fixture(|items| items.swap(1, 2));
    assert!(
        validate_current_suffix(
            &connection,
            store.conversation_id(),
            &reordered,
            &record,
            None,
            None
        )
        .is_err()
    );
    let mut duplicated = candidate;
    duplicated
        .items
        .edit_fixture(|items| items[1] = items[2].clone());
    assert!(
        validate_current_suffix(
            &connection,
            store.conversation_id(),
            &duplicated,
            &record,
            None,
            None
        )
        .is_err()
    );
}

#[test]
fn competing_native_head_must_have_less_compatible_coverage() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    store
        .initialize(&[message(1), message(2), message(3)])
        .unwrap();
    let first = record(&store, 1);
    let second = record(&store, 2);
    let first_candidate = candidate(&store, &first);
    let activation = ProjectionActivation {
        activation: ProjectionActivationId(1),
        ledger: first_candidate.base_frontier,
        checkpoint_id: first_candidate.checkpoint_id.clone(),
        origin: OriginActivation {
            conversation_id: store.conversation_id().clone(),
            activation: ProjectionActivationId(1),
            completed_journal: JournalFrontier(1),
        },
        destination_installation: None,
    };
    let current = ProjectionCheckpoint {
        fingerprint: first_candidate.fingerprint(),
        candidate: first_candidate,
        activation,
        occupancy: None,
    };
    store.append_canonical(&message(4)).unwrap();
    let candidate = candidate(&store, &second);
    let connection = store.lock().unwrap();
    validate_current_suffix(
        &connection,
        store.conversation_id(),
        &candidate,
        &second,
        None,
        Some(&current),
    )
    .unwrap();
    assert!(
        validate_current_suffix(
            &connection,
            store.conversation_id(),
            &candidate,
            &first,
            None,
            Some(&current)
        )
        .is_err()
    );
    let mut foreign = second;
    foreign.root = CoverageRoot::LedgerGenesis {
        conversation_id: ConversationId::new("conv_019a0000-0000-7000-8000-000000000004"),
    };
    assert!(
        validate_current_suffix(
            &connection,
            store.conversation_id(),
            &candidate,
            &foreign,
            None,
            Some(&current)
        )
        .is_err()
    );
}

#[test]
fn serialized_coverage_record_alone_cannot_authorize_a_commit() {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[message(1), message(2)]).unwrap();
    let record = record(&store, 1);
    let operation_id = CompactionOperationId::new("missing-proof");
    let signal = rustx_types::runtime::cancellation::CancellationSignal::new();
    let input = ProjectionCommitInput {
        direct: crate::DirectDeclarations::default(),
        code_mode: None,
        grant: signal
            .authorize_compaction_commit(operation_id.clone())
            .unwrap(),
        operation_id,
        candidate: candidate(&store, &record),
        prefix_proof: None,
        owner: store.projection_owner(None).unwrap(),
        tokens_before: rustx_types::runtime::types::TokenMeasurement {
            input_tokens: 100,
            source: rustx_types::runtime::types::TokenMeasurementSource::Estimated,
        },
        estimated_tokens_after: 10,
        occupancy: None,
        turn_id: None,
        timestamp: chrono::Utc::now(),
    };
    let connection = store.lock().unwrap();
    assert!(matches!(
        validate_commit(&connection, store.conversation_id(), &input, None),
        Err(ConversationStoreError::InvalidReference(message)) if message.contains("sealed completed-generation proof")
    ));
}

#[test]
fn head_competition_is_distinct_from_corruption_and_preserves_receipt_replay() {
    use rustx_types::runtime::cancellation::CancellationSignal;
    use rustx_types::runtime::types::{TokenMeasurement, TokenMeasurementSource};

    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&[message(1), message(2)]).unwrap();
    let record = record(&store, 1);
    let mut first_candidate = candidate(&store, &record);
    first_candidate.prefix_coverage = None;
    let mut stale_candidate = first_candidate.clone();
    stale_candidate.checkpoint_id = CheckpointId::new("stale-coverage-test");
    let make_input = |operation: &str, candidate| {
        let operation_id = CompactionOperationId::new(operation);
        ProjectionCommitInput {
            direct: crate::DirectDeclarations::default(),
            code_mode: None,
            grant: CancellationSignal::new()
                .authorize_compaction_commit(operation_id.clone())
                .unwrap(),
            operation_id,
            candidate,
            prefix_proof: None,
            owner: store.projection_owner(None).unwrap(),
            tokens_before: TokenMeasurement {
                input_tokens: 100,
                source: TokenMeasurementSource::Estimated,
            },
            estimated_tokens_after: 10,
            occupancy: None,
            turn_id: None,
            timestamp: chrono::Utc::now(),
        }
    };
    let first = make_input("first-coverage-test", first_candidate);
    let stale = make_input("stale-coverage-test", stale_candidate);
    let receipt = store.commit_projection(first.clone()).unwrap();
    assert!(matches!(
        store.commit_projection(stale.clone()),
        Err(ConversationStoreError::ProjectionHeadChanged)
    ));
    let replay = store.commit_projection(first).unwrap();
    assert!(!replay.newly_committed);
    assert_eq!(replay.candidate_fingerprint, receipt.candidate_fingerprint);
    store
        .lock()
        .unwrap()
        .execute("UPDATE entries SET context=0,head=NULL WHERE context=3", [])
        .unwrap();
    assert!(matches!(
        store.commit_projection(stale),
        Err(ConversationStoreError::InvalidReference(_))
    ));
}

#[test]
fn restart_evidence_refuses_missing_or_corrupted_atomic_commit_parts() {
    use rustx_types::runtime::cancellation::CancellationSignal;
    use rustx_types::runtime::types::{TokenMeasurement, TokenMeasurementSource};
    for damage in ["head", "activation_digest", "checkpoint"] {
        let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
        store.initialize(&[message(1), message(2)]).unwrap();
        let record = record(&store, 1);
        let mut candidate = candidate(&store, &record);
        candidate.prefix_coverage = None;
        let operation = CompactionOperationId::new("restart-evidence");
        store
            .commit_projection(ProjectionCommitInput {
                direct: crate::DirectDeclarations::default(),
                code_mode: None,
                grant: CancellationSignal::new()
                    .authorize_compaction_commit(operation.clone())
                    .unwrap(),
                operation_id: operation.clone(),
                candidate,
                prefix_proof: None,
                owner: store.projection_owner(None).unwrap(),
                tokens_before: TokenMeasurement {
                    input_tokens: 100,
                    source: TokenMeasurementSource::Estimated,
                },
                estimated_tokens_after: 10,
                occupancy: None,
                turn_id: None,
                timestamp: chrono::Utc::now(),
            })
            .unwrap();
        assert!(
            store
                .compaction_restart_evidence(&operation)
                .unwrap()
                .committed
        );
        let connection = store.lock().unwrap();
        match damage {
            "head" => connection.execute("UPDATE entries SET context=0,head=NULL WHERE event_operation_id=?1 AND context=3", [operation.as_str()]),
            "activation_digest" => connection.execute("UPDATE entries SET record=json_set(record,'$.activation_digest',?1) WHERE event_operation_id=?2 AND context=3", rusqlite::params!["0".repeat(64), operation.as_str()]),
            "checkpoint" => connection.execute("UPDATE document_revisions SET content=json_set(content,'$.fingerprint',?1) WHERE kind='checkpoint' AND seq=1 AND key='coverage-new'", ["0".repeat(64)]),
            _ => unreachable!(),
        }.unwrap();
        drop(connection);
        assert!(
            store.compaction_restart_evidence(&operation).is_err(),
            "{damage}"
        );
    }
}

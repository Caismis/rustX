//! Checkpoint publication, replay and bounded projection readers share one page root.
use super::*;
use crate::local_runtime::session::{LineageSide, lineage_cut};
use rustx_types::model::projected::CheckpointSourceRef;

#[test]
fn timeline_and_lineage_cross_the_old_materialization_limit() {
    for (count, size) in [(1, 17 * 1024 * 1024), (17, 1024 * 1024)] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("timeline.sqlite");
        let scope = ConversationId::generate();
        let store = SqliteConversationStore::open(scope.clone(), &path).unwrap();
        store.initialize(&[message(1)]).unwrap();
        let mut cut = 0;
        for index in 1..=count {
            let id = format!("checkpoint-{index}");
            let value = candidate(&store, &id, vec![summary(&"x".repeat(size))]);
            cut = store
                .commit_projection(commit_input(&store, &id, value, &CancellationSignal::new()))
                .unwrap()
                .completed
                .sequence;
        }
        drop(store);
        let store = SqliteConversationStore::open(scope, &path).unwrap();
        take_candidate_decodes();
        let mut after = ProjectionActivationId(0);
        loop {
            let page = store
                .projection_timeline_at_journal_cut(cut, after, 3)
                .unwrap();
            assert!(page.records.len() <= 3);
            for record in page.records {
                after.0 += 1;
                assert_eq!(record.activation.activation, after);
                assert_eq!(
                    record.activation.checkpoint_id.as_str(),
                    format!("checkpoint-{}", after.0)
                );
            }
            if page.next_activation.is_none() {
                break;
            }
            assert_eq!(page.next_activation, Some(after));
        }
        assert_eq!(after.0, count);
        let cold = store.projected_history().unwrap();
        let warm = store.projected_history().unwrap();
        assert_eq!(cold.cut.activation, after);
        assert_eq!(warm.checkpoint_fingerprint, cold.checkpoint_fingerprint);
        assert_eq!(take_candidate_decodes(), 0);
        let lineage = store
            .read_projection_lineage_cut(LedgerFrontier(1), after)
            .unwrap();
        assert_eq!(lineage.projections.len() as u64, count);
        let destination = ConversationId::generate();
        let seed = lineage_cut(&destination, &lineage, None, LineageSide::After).unwrap();
        let fork_path = root.path().join("fork.sqlite");
        let fork = SqliteConversationStore::open(destination.clone(), &fork_path).unwrap();
        fork.initialize_lineage(&seed).unwrap();
        drop(fork);
        let fork = SqliteConversationStore::open(destination, &fork_path).unwrap();
        let history = fork.projected_history().unwrap();
        assert_eq!(history.cut.activation, after);
        assert_eq!(history.messages.len(), 1);
        assert_eq!(
            history.checkpoint_fingerprint.as_deref(),
            Some(
                seed.projections()
                    .iter()
                    .last()
                    .unwrap()
                    .unwrap()
                    .fingerprint
                    .as_str()
            )
        );
    }
}

fn parent_item(
    store: &SqliteConversationStore,
    parent: &ProjectionCommitReceipt,
) -> CheckpointItem {
    let mut item = summary("from checkpoint");
    let CheckpointMessage::Derived(body) = &mut item.message else {
        unreachable!()
    };
    body.checkpoint_sources
        .fixture_mut()
        .push(CheckpointSourceRef {
            conversation_id: store.conversation_id().clone(),
            checkpoint_id: parent.checkpoint.candidate.checkpoint_id.clone(),
            content_digest: parent.checkpoint.fingerprint.clone(),
        });
    item
}

#[test]
#[allow(clippy::too_many_lines)]
fn large_checkpoint_reopens_with_exact_occurrences_and_a_bounded_trace_prefix() {
    use crate::durable::compaction_coverage::{VerifiedPrefixCoverage, capture_digest};
    use crate::durable::observation::trace::bounds::TRACE_DETAIL_BLOCKS;
    use rustx_types::context::coverage::PrefixCoverage;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("checkpoint.sqlite");
    let scope = ConversationId::generate();
    let store = SqliteConversationStore::open(scope.clone(), &path).unwrap();
    store.initialize(&[message(1)]).unwrap();
    let original = CheckpointItem {
        message: CheckpointMessage::Original(CanonicalMessageRef::of(&scope, &message(1))),
        call_sources: Vec::new(),
        result_call: None,
    };
    // Repeated occurrences are distinct. The unshown final Derived item spans
    // many pages, including page boundaries inside UTF-8 scalars.
    let mut items = vec![original; 8193];
    items.push(summary(&"水🙂".repeat(1024 * 1024)));
    let candidate = candidate(&store, "large", items);
    let (bytes, digest) = candidate.encoded_identity();
    assert!(bytes > 8 * 1024 * 1024);
    let receipt = store
        .commit_projection(commit_input(
            &store,
            "publish",
            candidate,
            &CancellationSignal::new(),
        ))
        .unwrap();
    assert_eq!(receipt.checkpoint.fingerprint, digest);
    let id = &receipt.checkpoint.candidate.checkpoint_id;
    let cut = store.compaction_resource_cut().unwrap();
    let (header, length, pages, count, largest): (usize, usize, usize, usize, usize) = store.lock().unwrap().query_row(
        "SELECT control_bytes, candidate_bytes, candidate_json->>'$.pages',
                (SELECT count(*) FROM document_revisions WHERE document_id=c.document_id AND seq>1),
                (SELECT max(octet_length(content)) FROM document_revisions WHERE document_id=c.document_id AND seq>1)
         FROM checkpoint_documents c WHERE checkpoint_id=?1", [id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    ).unwrap();
    assert!(header < 1024 * 1024 && largest <= 64 * 1024);
    assert_eq!(length, bytes);
    assert_eq!(pages, count);
    assert!(pages > 128);
    drop(store);

    let store = SqliteConversationStore::open(scope, &path).unwrap();
    take_candidate_decodes();
    let (messages, truncated) = store.projection_trace(&receipt.completed).unwrap();
    assert_eq!(messages.len(), TRACE_DETAIL_BLOCKS);
    assert!(truncated);
    assert_eq!(take_candidate_decodes(), 0);
    assert_eq!(
        store
            .compaction_checkpoint_at(&cut, id, ResourceLimits::default())
            .unwrap(),
        receipt.checkpoint
    );
    let replay = store
        .projection_receipt(&receipt.operation_id, &digest)
        .unwrap()
        .unwrap();
    assert_eq!(replay.checkpoint, receipt.checkpoint);
    drop(replay);
    let history = store.projected_history().unwrap();
    assert_eq!(history.messages.len(), 8194);
    assert_eq!(
        history.checkpoint_items(Some(&receipt.checkpoint)).unwrap(),
        receipt.checkpoint.candidate.items.fixture_items()
    );
    let mut wrong = receipt.checkpoint.clone();
    wrong.activation.checkpoint_id = CheckpointId::new("different");
    assert!(history.checkpoint_items(Some(&wrong)).is_err());
    drop(wrong);
    let mut child = super::candidate(&store, "child", vec![parent_item(&store, &receipt)]);
    take_candidate_decodes();
    validate_current_dependencies(&store.lock().unwrap(), store.conversation_id(), &child).unwrap();
    assert_eq!(take_candidate_decodes(), 0);
    let mut wrong_completion = receipt.completed.clone();
    let RuntimeEvent::CompactionCompleted { operation_id, .. } = &mut wrong_completion.event else {
        unreachable!()
    };
    *operation_id = CompactionOperationId::new("wrong-operation");
    assert!(store.projection_trace(&wrong_completion).is_err());

    // Retire the entire reopened selection. Its repeated occurrences belong in
    // the capture digest, even though they share one canonical provenance ID.
    let CheckpointMessage::Derived(body) = &mut child.items.first_mut().unwrap().message else {
        unreachable!()
    };
    let ProjectedMessage::User { kind, .. } = &mut body.message else {
        unreachable!()
    };
    *kind = rustx_types::model::projected::ProjectedUserKind::CompactionContext;
    body.sources.fixture_mut().push(CanonicalMessageRef::of(
        store.conversation_id(),
        &message(1),
    ));
    let prior = (body.checkpoint_sources.single().unwrap(), None);
    let count = history.messages.len();
    let record = PrefixCoverage::from_capture(
        cut.clone(),
        count.try_into().unwrap(),
        capture_digest(&cut, &history.messages, count).unwrap(),
        10,
        "a".repeat(64),
        Some(prior),
    )
    .unwrap();
    let proof = VerifiedPrefixCoverage::seal(
        record.clone(),
        &history.messages,
        Some(prior),
        body,
        None,
        false,
    )
    .unwrap();
    child.prefix_coverage = Some(record);
    let mut input = commit_input(&store, "compact", child, &CancellationSignal::new());
    input.prefix_proof = Some(proof);
    let committed = store.commit_projection(input).unwrap();
    assert_eq!(store.projection_head().unwrap(), Some(committed.checkpoint));
}

#[test]
fn exact_checkpoint_page_boundaries_round_trip_without_empty_revisions() {
    let raw_page: usize = (64 * 1024 - 2) / 4 * 3;
    for bytes in [raw_page - 1, raw_page, raw_page + 1, 2 * raw_page] {
        let store = store();
        store.initialize(&[message(1)]).unwrap();
        let empty = candidate(&store, "page", vec![summary("")])
            .encoded_identity()
            .0;
        let value = candidate(&store, "page", vec![summary(&"x".repeat(bytes - empty))]);
        assert_eq!(value.encoded_identity().0, bytes);
        let receipt = store
            .commit_projection(commit_input(
                &store,
                "page",
                value,
                &CancellationSignal::new(),
            ))
            .unwrap();
        let pages: usize = store
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM document_revisions WHERE kind='checkpoint' AND seq>1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pages, bytes.div_ceil(raw_page));
        assert_eq!(store.projection_head().unwrap(), Some(receipt.checkpoint));
    }
}

#[test]
fn checkpoint_pages_fail_closed_for_damage_even_outside_the_trace_prefix() {
    for sql in [
        "DELETE FROM document_revisions WHERE kind='checkpoint' AND seq=3",
        "UPDATE document_revisions SET content=(SELECT content FROM document_revisions WHERE kind='checkpoint' AND seq=4) WHERE kind='checkpoint' AND seq=3",
        "UPDATE document_revisions SET version=version+1 WHERE kind='checkpoint' AND seq=3",
        "UPDATE document_revisions SET key='other' WHERE kind='checkpoint' AND seq=3",
        "UPDATE document_revisions SET scope=scope+1 WHERE kind='checkpoint' AND seq=3",
        "UPDATE document_revisions SET content=json_set(content,'$.candidate.bytes',1) WHERE kind='checkpoint' AND seq=1",
        "UPDATE document_revisions SET content=json_set(content,'$.candidate.read_cut.ledger',99) WHERE kind='checkpoint' AND seq=1",
        "UPDATE document_revisions SET content=json_set(content,'$.candidate.items',1) WHERE kind='checkpoint' AND seq=1",
        "UPDATE documents SET record=json_set(record,'$.revision',2) WHERE kind='checkpoint'",
        "UPDATE entries SET record=json_set(record,'$.operation_fingerprint',printf('%064d',0)) WHERE context=3",
    ] {
        let store = store();
        store.initialize(&[message(1)]).unwrap();
        let mut items = vec![summary("visible"); 32];
        items.push(summary(&format!(
            "{}{}",
            "a".repeat(55_000),
            "b".repeat(140_000)
        )));
        let parent = store
            .commit_projection(commit_input(
                &store,
                "op",
                candidate(&store, "parent", items),
                &CancellationSignal::new(),
            ))
            .unwrap();
        let child = candidate(&store, "child", vec![parent_item(&store, &parent)]);
        assert_eq!(store.lock().unwrap().execute(sql, []).unwrap(), 1, "{sql}");
        assert!(store.projection_head().is_err(), "{sql}");
        assert!(store.projected_history().is_err(), "{sql}");
        assert!(store.projection_trace(&parent.completed).is_err(), "{sql}");
        assert!(
            validate_current_dependencies(&store.lock().unwrap(), store.conversation_id(), &child)
                .is_err(),
            "{sql}"
        );
    }
}

#[test]
fn repeated_checkpoint_sources_must_agree_on_the_complete_digest() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    let parent = store
        .commit_projection(commit_input(
            &store,
            "parent",
            candidate(&store, "parent", vec![summary("parent")]),
            &CancellationSignal::new(),
        ))
        .unwrap();
    let item = parent_item(&store, &parent);
    let mut child = candidate(&store, "child", vec![item.clone(), item]);
    validate_current_dependencies(&store.lock().unwrap(), store.conversation_id(), &child).unwrap();
    child.items.edit_fixture(|items| {
        let CheckpointMessage::Derived(body) = &mut items[1].message else {
            unreachable!()
        };
        body.checkpoint_sources.fixture_mut()[0].content_digest = "0".repeat(64);
    });
    assert!(
        validate_current_dependencies(&store.lock().unwrap(), store.conversation_id(), &child)
            .is_err()
    );
}

#[test]
fn failed_page_publication_rolls_back_the_document_and_all_revisions() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    let input = commit_input(
        &store,
        "op",
        candidate(&store, "multi", vec![summary(&"a".repeat(250_000))]),
        &CancellationSignal::new(),
    );
    let before = projection_authority_counts(&store);
    store.arm_compaction_fault_script([
        crate::durable::sqlite::CompactionFaultOperation::AfterContentInsert,
    ]);
    assert!(store.commit_projection(input.clone()).is_err());
    assert_eq!(projection_authority_counts(&store), before);
    assert!(store.projection_head().unwrap().is_none());
    assert!(store.commit_projection(input).unwrap().newly_committed);
}

#[test]
fn reactivation_of_the_same_id_cannot_authorize_a_stale_candidate() {
    let store = store();
    store.initialize(&[message(1)]).unwrap();
    let prepare = |id: &str| {
        commit_input(
            &store,
            id,
            candidate(&store, id, vec![summary(id)]),
            &CancellationSignal::new(),
        )
    };
    let first = store.commit_projection(prepare("first")).unwrap();
    let first_cut = store.compaction_resource_cut().unwrap();
    let stale = prepare("stale");
    let second = store.commit_projection(prepare("second")).unwrap();
    let mut restored = first.checkpoint.candidate;
    restored.expected_head = Some(second.checkpoint.candidate.checkpoint_id);
    let restored = store
        .commit_projection(commit_input(
            &store,
            "reactivate",
            restored,
            &CancellationSignal::new(),
        ))
        .unwrap();
    assert!(store.projection_trace(&restored.completed).is_ok());
    let id = &restored.checkpoint.candidate.checkpoint_id;
    for (cut, expected) in [
        (first_cut, first.checkpoint.activation),
        (
            store.compaction_resource_cut().unwrap(),
            restored.checkpoint.activation,
        ),
    ] {
        let selected = store
            .compaction_checkpoint_at(&cut, id, ResourceLimits::default())
            .unwrap();
        assert_eq!(selected.activation, expected);
    }
    let mut mismatched = first.completed;
    mismatched.sequence = restored.completed.sequence;
    assert!(store.projection_trace(&mismatched).is_err());
    let before = projection_authority_counts(&store);
    assert!(matches!(
        store.commit_projection(stale),
        Err(ConversationStoreError::ProjectionHeadChanged)
    ));
    assert_eq!(projection_authority_counts(&store), before);
}

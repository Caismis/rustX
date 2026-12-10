use crate::durable::ConversationStore;
use crate::observation::preflight;
use crate::runtime_client::checkpoint;
use crate::runtime_client::projection::CheckpointSeed;
use crate::runtime_client::projection::{encoded_event_bytes, publication::compact_replay_storage};

fn compare_original(seed: &CheckpointSeed) {
    let (mut original, eviction) = seed.checkpoint_unfitted().unwrap();
    let (mut actual, actual_eviction, budget) = seed.checkpoint_prepared().unwrap();
    assert_eq!(actual_eviction, eviction);
    assert_eq!(actual.snapshot, original.snapshot);
    assert_eq!(actual.cursor, original.cursor);
    assert_eq!(actual.read_cut, original.read_cut);
    if let Some(budget) = budget {
        let direct = preflight::required_safe_integer_budget(
            &actual,
            crate::observation::bounded::CHECKPOINT_TARGET_BYTES,
        );
        assert!(
            direct.is_some_and(|direct| direct <= budget),
            "additive certificate is conservative"
        );
    }
    let original_fitted = checkpoint::fit_checkpoint(&mut original).unwrap();
    let actual_fitted = checkpoint::fit_checkpoint_with_budget(&mut actual, budget).unwrap();
    assert_eq!(actual_fitted, original_fitted);
    assert_eq!(
        serde_json::to_vec(&actual).unwrap(),
        serde_json::to_vec(&original).unwrap()
    );
}

#[test]
fn incremental_checkpoint_reuses_unchanged_domains_without_capture_or_whole_fit() {
    let (mut projection, store) = initialized_source_projection();
    for index in 0..8 {
        let mut message = compactable_user(&format!("prepared-message-{index}"));
        let MessageBlock::User(user) = &mut message else {
            unreachable!()
        };
        user.content = vec![crate::message::types::UserContentBlock::Text(
            crate::message::content::TextBlock {
                text: "immutable 水\n".repeat(40),
            },
        )];
        let receipt = store.append_canonical(&message).unwrap();
        publish_source_fact(&mut projection, |projection| {
            projection.apply(ConversationObservation::CanonicalCommitted {
                attempt_id: None,
                receipt,
            });
        });
    }
    let historical = projection.checkpoint_seed();
    let old = historical.checkpoint_candidate().unwrap();
    crate::observation::capture::take_capture_work();
    checkpoint::metadata_fragment::take_array_work();
    publish_source_fact(&mut projection, |projection| {
        projection.publish(RuntimeClientEvent::TraceChanged);
    });
    let current = projection.checkpoint_seed();
    let work = crate::observation::capture::take_capture_work();
    assert_eq!(
        checkpoint::metadata_fragment::take_array_work(),
        [0, 0, 2],
        "installed unchanged domains reuse both metadata array certificates"
    );
    assert_eq!(work[0], 0, "no immutable domain recapture: {work:?}");
    assert!(work[1] >= 19, "prepared domains replay admission: {work:?}");
    assert_eq!(work[2], 0, "normal workset stays inside certified budgets");
    assert_eq!(work[3], 0, "no complete checkpoint fit walk");
    assert_eq!(
        work[4], 0,
        "ordinary delta never materializes a full checkpoint"
    );
    assert_eq!(
        work[5], 0,
        "prepared charges skip repeated full-event preflight"
    );
    assert!(current.prepared.shared(&historical.prepared, "messages"));
    compare_original(&current);
    assert_eq!(
        historical.checkpoint_candidate().unwrap(),
        old,
        "held cut remains immutable"
    );
}

#[test]
fn incremental_checkpoint_changed_domains_and_cursor_widths_match_original_bytes() {
    for revision in [9, 99, 999, 9_007_199_254_740_990] {
        let (mut projection, store) = initialized_source_projection();
        projection.cursor = RuntimeClientCursor::new(revision);
        projection.initialize_publication_view();
        let before = projection.checkpoint_seed();
        before.checkpoint_candidate().unwrap();
        let receipt = store
            .append_canonical(&compactable_user(&format!("cut-{revision}")))
            .unwrap();
        publish_source_fact(&mut projection, |projection| {
            projection.apply(ConversationObservation::CanonicalCommitted {
                attempt_id: None,
                receipt,
            });
            projection.snapshot.context.compaction_count += 1;
            projection.snapshot.model.as_mut().unwrap().unavailable =
                Some(format!("model-{revision}"));
        });
        let seed = projection.checkpoint_seed();
        assert!(!seed.prepared.shared(&before.prepared, "messages"));
        assert!(!seed.prepared.shared(&before.prepared, "context"));
        assert!(!seed.prepared.shared(&before.prepared, "model"));
        compare_original(&seed);
        compare_original(&before);
    }
}

#[test]
fn incremental_checkpoint_budget_pressure_and_unsafe_quantities_match_original() {
    let (projection, _) = initialized_source_projection();
    for size in [0, 16_000, 16_384, 32_768, 100_000] {
        let mut seed = (*projection.checkpoint_seed()).clone();
        seed.prepared = super::super::prepared_capture::PreparedCaptures::default();
        seed.snapshot.model.as_mut().unwrap().unavailable = Some("x".repeat(size));
        seed.read_cut
            .domain_revisions
            .insert("wide".into(), u64::MAX);
        compare_original(&seed);
        assert!(
            seed.checkpoint_prepared().unwrap().2.is_none(),
            "wide quantities keep schema admission"
        );
    }
}

fn transcript_capture_seed() -> CheckpointSeed {
    let (projection, store) = initialized_source_projection();
    let mut seed = (*projection.checkpoint_seed()).clone();
    seed.snapshot.transcript.source_cut = Some(store.observation_read_cut().unwrap());
    seed.snapshot.transcript.statistics =
        Some(crate::observation::statistics::ConversationStatistics::default()).into();
    seed.snapshot.transcript.entries = (1..=8)
        .map(
            |index| crate::observation::transcript::RuntimeClientTranscriptEntry {
                cursor: crate::observation::transcript::RuntimeClientTranscriptCursor::new(index),
                item: crate::observation::transcript::RuntimeClientTranscriptItem::Message {
                    message: compactable_user(&format!("transcript-{index}")),
                },
                turn_process: None,
                response_pending: false,
                completed_response: None,
                tool_calls: Vec::new(),
            },
        )
        .map(std::sync::Arc::new)
        .collect::<Vec<_>>()
        .into();
    seed.prepared = super::super::prepared_capture::PreparedCaptures::default();
    seed.transcript_head = crate::observation::transcript::PreparedTranscriptHead::from_entries(
        &seed.snapshot.conversation_id,
        &seed.snapshot.transcript.entries,
    );
    seed
}

fn change_transcript_seed(
    previous: &CheckpointSeed,
    change: impl FnOnce(&mut CheckpointSeed),
) -> CheckpointSeed {
    let mut next = previous.clone();
    change(&mut next);
    // Test mutations own replacement rows; use encoded equality only in this
    // fixture to retain the owner for cut-only changes (including map order).
    if serde_json::to_vec(&next.snapshot.transcript.entries).unwrap()
        != serde_json::to_vec(&previous.snapshot.transcript.entries).unwrap()
    {
        next.transcript_head = crate::observation::transcript::PreparedTranscriptHead::from_entries(
            &next.snapshot.conversation_id,
            &next.snapshot.transcript.entries,
        );
    }
    next.prepared =
        super::super::prepared_capture::PreparedCaptures::inherit(&next, Some(previous));
    next
}

#[test]
fn incremental_transcript_cut_changes_reuse_rows_and_keep_current_envelope() {
    let original = transcript_capture_seed();
    let retained = original.checkpoint_candidate().unwrap();
    for revision in [9, 99, 999, 9_007_199_254_740_990] {
        let current = change_transcript_seed(&original, |seed| {
            seed.cursor = RuntimeClientCursor::new(revision);
            seed.read_cut.revision = revision;
            let page = &mut seed.snapshot.transcript;
            page.source_cut.as_mut().unwrap().read.journal = revision;
            page.next_cursor =
                Some(crate::observation::transcript::RuntimeClientTranscriptCursor::new(1));
            page.inherited_through =
                Some(crate::observation::transcript::RuntimeClientTranscriptCursor::new(1));
            page.collections
                .push(crate::observation::cut::CollectionFrontier {
                    domain: "transcript.native".into(),
                    revision,
                    total: 8,
                    loaded: 8,
                    next_offset: None,
                });
        });
        crate::observation::capture::take_capture_work();
        let captured = current.capture_checkpoint().unwrap();
        let work = crate::observation::capture::take_capture_work();
        assert_eq!(
            work[0], 0,
            "cut changes must not normalize any rows: {work:?}"
        );
        assert_eq!(work[2], 0, "ordinary head fits its original admission");
        assert_eq!(work[4], 0, "capture remains borrowed until materialization");
        assert!(
            current
                .transcript_head
                .same_owners(&original.transcript_head)
        );
        let page = captured.materialize().snapshot.transcript;
        assert_eq!(page.source_cut, current.snapshot.transcript.source_cut);
        assert_eq!(page.next_cursor, current.snapshot.transcript.next_cursor);
        assert_eq!(&page.collections, &current.snapshot.transcript.collections);
        compare_original(&current);
    }
    assert_eq!(original.checkpoint_candidate().unwrap(), retained);
}

#[test]
fn incremental_transcript_statistics_and_deferred_rows_have_independent_admission() {
    let original = transcript_capture_seed();
    original.checkpoint_candidate().unwrap();
    let statistics = change_transcript_seed(&original, |seed| {
        seed.snapshot.transcript.statistics.as_mut().unwrap().turns = 17;
    });
    let deferred = change_transcript_seed(&original, |seed| {
        seed.snapshot.transcript.deferred_entries.push(
            crate::observation::cut::CheckpointPageItem {
                body_complete: None,
                key: None,
                offset: 8,
                identity: "deferred-transcript".into(),
                value: None,
                content: Vec::new(),
                deferred: true,
            },
        );
    });
    for (seed, changed) in [
        (&statistics, "transcript_statistics"),
        (&deferred, "transcript_deferred_entries"),
    ] {
        assert!(seed.transcript_head.same_owners(&original.transcript_head));
        assert!(!seed.prepared.shared(&original.prepared, changed));
        crate::observation::capture::take_capture_work();
        seed.capture_checkpoint().unwrap();
        assert_eq!(
            crate::observation::capture::take_capture_work()[0],
            1,
            "only {changed} rebuilt"
        );
        compare_original(seed);
    }
    let changed = change_transcript_seed(&original, |seed| {
        std::sync::Arc::make_mut(&mut seed.snapshot.transcript.entries[0]).response_pending = true;
    });
    assert!(
        !changed
            .transcript_head
            .same_owners(&original.transcript_head)
    );
    compare_original(&changed);
}

#[test]
fn incremental_transcript_split_capture_keeps_shared_budget_pressure_exact() {
    let original = transcript_capture_seed();
    original.checkpoint_candidate().unwrap();
    for (count, text_bytes) in [(0, 0), (4, 12_000), (8, 12_000), (32, 12_000), (32, 16_383)] {
        let seed = change_transcript_seed(&original, |seed| {
            seed.snapshot.messages = (0..count)
                .map(|index| {
                    let mut message = compactable_user(&format!("pressure-{index}"));
                    let MessageBlock::User(user) = &mut message else {
                        unreachable!()
                    };
                    user.content = vec![UserContentBlock::Text(TextBlock {
                        text: "x".repeat(text_bytes),
                    })];
                    message
                })
                .collect::<Vec<_>>()
                .into();
        });
        assert!(seed.transcript_head.same_owners(&original.transcript_head));
        crate::observation::capture::take_capture_work();
        seed.checkpoint_prepared().unwrap();
        let work = crate::observation::capture::take_capture_work();
        if count == 32 && text_bytes == 12_000 {
            assert!(work[2] > 0, "pressure exercises actual admission: {work:?}");
        }
        compare_original(&seed);
    }
}

#[test]
fn incremental_transcript_row_ownership_keeps_opaque_json_encoding_exact() {
    use crate::message::types::{AssistantContentBlock, AssistantMessageBlock};
    let mut original = transcript_capture_seed();
    let argument = |value| crate::observation::transcript::RuntimeClientTranscriptItem::Message {
        message: MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("transcript-call"),
            content: vec![AssistantContentBlock::ToolCall(
                crate::tools::types::ToolCall {
                    id: crate::runtime::identity::ToolCallId::new("call"),
                    tool_id: crate::runtime::identity::ToolId::new("tool"),
                    name: "inspect".into(),
                    arguments: value,
                    arguments_error: None,
                },
            )],
        }),
    };
    for (before, after) in [
        (serde_json::json!(-0.0), serde_json::json!(0.0)),
        (
            serde_json::json!({"alpha": 1, "beta": 2}),
            serde_json::json!({"beta": 2, "alpha": 1}),
        ),
        (
            serde_json::json!([]),
            serde_json::Value::Array(vec![serde_json::Value::Null; 33]),
        ),
        (serde_json::json!(0), serde_json::json!(u64::MAX)),
    ] {
        std::sync::Arc::make_mut(&mut original.snapshot.transcript.entries[0]).item =
            argument(before);
        original.prepared = super::super::prepared_capture::PreparedCaptures::default();
        original.transcript_head =
            crate::observation::transcript::PreparedTranscriptHead::from_entries(
                &original.snapshot.conversation_id,
                &original.snapshot.transcript.entries,
            );
        original.checkpoint_candidate().unwrap();
        let changed = change_transcript_seed(&original, |seed| {
            std::sync::Arc::make_mut(&mut seed.snapshot.transcript.entries[0]).item =
                argument(after);
        });
        assert!(
            !changed
                .transcript_head
                .same_owners(&original.transcript_head)
        );
        compare_original(&changed);
        compare_original(&original);
    }
}

#[test]
fn checkpoint_descriptor_and_metadata_rows_keep_the_admitted_owner() {
    let (mut projection, store) = initialized_source_projection();
    let receipt = store
        .append_canonical(&compactable_user("shared-checkpoint-row"))
        .unwrap();
    publish_source_fact(&mut projection, |projection| {
        projection.apply(ConversationObservation::CanonicalCommitted {
            attempt_id: None,
            receipt,
        });
    });
    let seed = projection.checkpoint_seed();
    let first = seed.checkpoint_prepared().unwrap().0;
    let frozen = serde_json::to_vec(&first).unwrap();
    let mut later = seed.checkpoint_prepared().unwrap().0;
    assert_ne!(
        first.snapshot.message_descriptors,
        [] as [std::sync::Arc<crate::observation::transcript::RuntimeClientMessageDescriptor>; 0]
    );
    assert!(std::sync::Arc::ptr_eq(
        &first.snapshot.message_descriptors[0],
        &later.snapshot.message_descriptors[0]
    ));
    assert_eq!(first.content.len(), later.content.len());
    assert!(
        first
            .content
            .iter()
            .zip(later.content.iter())
            .all(|(left, right)| left.same_owner(right))
    );
    assert!(
        first
            .collections
            .iter()
            .zip(later.collections.iter())
            .all(|(left, right)| left.same_owner(right))
    );
    if let Some(frontier) = Arc::make_mut(&mut later.collections).first_mut() {
        frontier.loaded = 0;
    }
    std::sync::Arc::make_mut(&mut later.snapshot.message_descriptors[0]).role = "changed".into();
    assert_eq!(serde_json::to_vec(&first).unwrap(), frozen);
}

#[test]
fn retained_vector_compaction_preserves_exact_event_bytes_and_rows() {
    let (projection, _store) = initialized_source_projection();
    let mut metadata = projection
        .checkpoint_seed()
        .capture_checkpoint()
        .unwrap()
        .metadata;
    Arc::make_mut(&mut metadata.content).reserve(1024);
    Arc::make_mut(&mut metadata.collections).reserve(1024);
    let mut events = Vec::with_capacity(128);
    events.push(RuntimeClientEvent::TraceChanged);
    let mut event = RuntimeClientEvent::ProjectionTransition { events, metadata };
    let before =
        encoded_event_bytes(&event, crate::observation::bounded::CHECKPOINT_TARGET_BYTES).unwrap();
    compact_replay_storage(&mut event);
    assert_eq!(
        encoded_event_bytes(&event, crate::observation::bounded::CHECKPOINT_TARGET_BYTES).unwrap(),
        before
    );
    let RuntimeClientEvent::ProjectionTransition { events, metadata } = &event else {
        unreachable!()
    };
    assert!(events.capacity() <= events.len() * 2);
    assert!(metadata.content.capacity() <= metadata.content.len().max(1) * 2);
    assert!(metadata.collections.capacity() <= metadata.collections.len() * 2);
}

#[test]
fn incremental_checkpoint_publishes_async_compaction_lifecycle_without_mutating_held_cuts() {
    use crate::context::operation::{
        CompactionMode, CompactionOperationPhase as Phase, CompactionOperationStatus,
    };
    use crate::runtime::identity::CompactionOperationId;

    let (mut projection, store) = initialized_source_projection();
    let operation_id = CompactionOperationId::new("incremental-native-compaction");
    let status = |phase| CompactionOperationStatus {
        operation_id: operation_id.clone(),
        admission_generation: 1,
        triggering_attempt_id: Some(attempt()),
        waiting_attempt_id: None,
        phase,
        accepted_fragments: 0,
        diagnostic: None,
    };
    let envelope = |id: &str, event| RuntimeEventEnvelope {
        event_id: EventId::new(id),
        sequence: 0,
        conversation_id: store.conversation_id().clone(),
        attempt_id: None,
        turn_id: None,
        timestamp: chrono::DateTime::UNIX_EPOCH,
        tool_occurrence: None,
        observation: None,
        event,
    };
    let (started, generating) = store
        .append_compaction_admission(
            envelope(
                "incremental-compaction-start",
                RuntimeEvent::CompactionStarted {
                    operation_id: operation_id.clone(),
                    mode: CompactionMode::Proactive,
                },
            ),
            envelope(
                "incremental-compaction-generating",
                RuntimeEvent::CompactionOperationUpdated {
                    status: status(Phase::Generating),
                },
            ),
        )
        .unwrap();
    publish_source_fact(&mut projection, |projection| {
        projection.apply_native_batch(started.observation.as_ref().and_then(|receipt| receipt.get::<crate::durable::observation::NativeObservationBatch>()).unwrap());
        projection.apply_native_batch(generating.observation.as_ref().and_then(|receipt| receipt.get::<crate::durable::observation::NativeObservationBatch>()).unwrap());
    });
    let held = projection.checkpoint_seed();
    let held_bytes = serde_json::to_vec(&held.checkpoint_candidate().unwrap()).unwrap();
    let mut prior = held.clone();
    for (id, phase) in [
        ("incremental-compaction-ready", Phase::Ready),
        ("incremental-compaction-superseded", Phase::Superseded),
    ] {
        let event = store
            .append_event(envelope(
                id,
                RuntimeEvent::CompactionOperationUpdated {
                    status: status(phase),
                },
            ))
            .unwrap();
        publish_source_fact(&mut projection, |projection| {
            projection.apply_native_batch(event.observation.as_ref().and_then(|receipt| receipt.get::<crate::durable::observation::NativeObservationBatch>()).unwrap());
        });
        let current = projection.checkpoint_seed();
        assert!(!current.prepared.shared(&prior.prepared, "context"));
        let checkpoint = current.checkpoint_candidate().unwrap();
        let operations = &checkpoint.snapshot.context.compaction_operations;
        assert_eq!(operations.len(), 1);
        assert_eq!(operations[0].status, status(phase));
        assert_eq!(operations[0].live, !phase.is_terminal());
        assert!(projection.replay.back().unwrap().1.facts().iter().any(
            |fact| matches!(fact, RuntimeClientEvent::ContextCompactionOperationUpdated { context }
                if context.compaction_operations[0].status == status(phase))
        ));
        compare_original(&current);
        assert_eq!(
            serde_json::to_vec(&held.checkpoint_candidate().unwrap()).unwrap(),
            held_bytes,
            "a later native status must preserve the held generating checkpoint"
        );
        prior = current;
    }
    compare_original(&held);
    assert_eq!(
        store
            .latest_compaction_operations(store.observation_read_cut().unwrap().read.journal)
            .unwrap()[0],
        status(Phase::Superseded),
        "prepared native insertion must retain durable operation status authority"
    );
}

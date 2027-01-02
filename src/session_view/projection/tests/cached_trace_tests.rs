use super::*;
use rustx_session::observation::EnvelopeNativeObservation;

use crate::session_view::ViewError;

#[test]
fn native_terminal_keeps_trace_invalidation_before_its_final_settlement() {
    let (mut projection, store) = initialized_source_projection();
    let started = append_source_attempt_start(&store, "terminal-trace-start");
    publish_source_fact(&mut projection, |projection| {
        projection.apply_native_batch(started.observation.native_batch().unwrap());
    });
    let before = projection.checkpoint_candidate().unwrap();
    let terminal = store
        .append_fixture_event(source_tool_event(
            &store,
            RuntimeEvent::AttemptCompleted {
                attempt_id: attempt(),
                finish_reason: ModelFinishReason::Stop,
            },
            "terminal-trace-completed",
        ))
        .unwrap();
    crate::session_view::trace::take_page_read_work();
    publish_source_fact(&mut projection, |projection| {
        projection.apply_native_batch(terminal.observation.native_batch().unwrap());
    });
    let after = projection.checkpoint_candidate().unwrap();
    assert_eq!(after.cursor.get(), before.cursor.get() + 1);
    assert_eq!(after.read_cut.through, terminal.sequence);
    assert_eq!(after.snapshot.trace, before.snapshot.trace);
    assert_eq!(crate::session_view::trace::take_page_read_work(), 0);
    assert_eq!(*latest(&mut projection, before.cursor), after);
    assert!(matches!(
        after.snapshot.attempt.as_ref().unwrap().phase,
        ViewAttemptPhase::Settled { .. }
    ));
}

#[test]
fn native_receipt_invalidates_trace_inside_its_existing_publication() {
    let (mut projection, store) = initialized_source_projection();
    let initial = projection.checkpoint_candidate().unwrap();
    let started = append_source_attempt_start(&store, "recovery-native-start");
    let receipt = started.observation.native_batch().unwrap();
    crate::session_view::trace::take_page_read_work();
    publish_source_fact(&mut projection, |projection| {
        projection.apply_native_batch(receipt);
    });
    let current = projection.checkpoint_candidate().unwrap();
    assert_eq!(current.cursor.get(), initial.cursor.get() + 1);
    assert_eq!(current.read_cut.through, started.sequence);
    assert_eq!(
        current.read_cut.source_cut,
        Some(store.observation_read_cut().unwrap())
    );
    assert_eq!(current.snapshot.trace, initial.snapshot.trace);
    assert_eq!(crate::session_view::trace::take_page_read_work(), 0);
    assert_eq!(*latest(&mut projection, initial.cursor), current);
    assert_eq!(
        current.snapshot.attempt.as_ref().unwrap().phase,
        ViewAttemptPhase::Running
    );
}

#[test]
fn native_trace_only_duplicate_and_delayed_receipts_do_not_add_publications() {
    let (mut projection, store) = initialized_source_projection();
    let initial = projection.checkpoint_candidate().unwrap();
    let mut receipts = Vec::new();
    for (index, identity) in ["native-trace-first", "native-trace-second"]
        .into_iter()
        .enumerate()
    {
        let mut envelope = source_tool_event(&store, RuntimeEvent::TurnCompleted, identity);
        envelope.turn_id = Some(TurnId::new((index + 1).to_string()));
        let event = store.append_fixture_event(envelope).unwrap();
        publish_source_fact(&mut projection, |projection| {
            projection.apply_native_batch(event.observation.native_batch().unwrap());
        });
        receipts.push(event);
    }
    let current = projection.checkpoint_candidate().unwrap();
    assert_eq!(current.cursor.get(), initial.cursor.get() + 2);
    assert_eq!(current.read_cut.through, receipts[1].sequence);
    for event in &receipts {
        publish_source_fact(&mut projection, |projection| {
            projection.apply_native_batch(event.observation.native_batch().unwrap());
        });
        let witness = store
            .observation_event_witness(event.sequence, receipts[1].sequence)
            .unwrap()
            .unwrap();
        publish_source_fact(&mut projection, |projection| {
            projection.apply(ConversationObservation::JournalBatch {
                through: Some(event.sequence),
                observations: vec![ConversationObservation::JournalFact(witness)],
            });
        });
        assert_eq!(projection.checkpoint_candidate().unwrap(), current);
    }
    assert_eq!(
        latest(&mut projection, initial.cursor).cursor.get(),
        initial.cursor.get() + 2
    );
}

#[test]
fn canonical_only_cut_invalidates_trace_without_retagging_its_cached_cut() {
    let (mut projection, store, call, witness) = native_running_tool_fixture();
    install_current_trace(&mut projection, &store);
    let seed = projection.checkpoint_seed();
    assert_eq!(seed.snapshot.trace.read_cut.as_ref(), Some(&seed.read_cut));
    let initial = projection.checkpoint_candidate().unwrap();
    let issued = initial.snapshot.trace.read_cut.as_ref().unwrap().clone();
    crate::session_view::trace::take_page_read_work();
    commit_result_without_terminal_j(&mut projection, &store, call);
    let current = projection.checkpoint_candidate().unwrap();
    assert_eq!(current.cursor.get(), initial.cursor.get() + 1);
    assert_eq!(current.read_cut.through, initial.read_cut.through);
    assert!(
        current.read_cut.source_cut.as_ref().unwrap().ledger_through
            > initial.read_cut.source_cut.as_ref().unwrap().ledger_through
    );
    assert_eq!(current.snapshot.trace, initial.snapshot.trace);
    assert_eq!(crate::session_view::trace::take_page_read_work(), 0);
    assert_eq!(*latest(&mut projection, initial.cursor), current);
    crate::session_view::trace_observation::validate_published(
        &issued,
        &projection.checkpoint_read_cut(),
    )
    .unwrap();
    assert_frozen_tool_result_absent(&store, &issued, &witness.tool_occurrence.unwrap());
}

fn install_current_trace(projection: &mut LiveProjection, store: &rustx_session::Session) {
    let fence = projection.read_domain_cut().unwrap();
    let read = fence.read(store).unwrap();
    publish_source_fact(projection, |projection| {
        assert!(projection.install_read_domains(&fence, Ok(read), true));
    });
}

fn commit_result_without_terminal_j(
    projection: &mut LiveProjection,
    store: &rustx_session::Session,
    call: ToolCall,
) {
    let receipt = store
        .append_canonical(&MessageBlock::Tool(ToolMessageBlock {
            id: MessageId::new("cached-trace-result"),
            occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                MessageId::new("progress-proposal"),
                ContentBlockIndex::new(0),
            ),
            tool_call_id: call.id,
            tool_id: call.tool_id,
            result: success_result().into(),
        }))
        .unwrap();
    publish_source_fact(projection, |projection| {
        projection.apply_canonical_receipt(Some(attempt()), &receipt);
    });
}

fn assert_frozen_tool_result_absent(
    store: &rustx_session::Session,
    cut: &crate::observation::cut::ViewSources,
    occurrence: &rustx_events::types::ToolObservationOccurrence,
) {
    let frozen = super::super::super::trace::TraceProjection::at_cut(
        store,
        cut.source_cut.as_ref().unwrap(),
    )
    .unwrap()
    .page(None, 32)
    .unwrap();
    assert!(
        frozen
            .records
            .iter()
            .find(|row| row.kind == crate::observation::trace::TraceKind::Tool)
            .unwrap()
            .tool
            .as_ref()
            .unwrap()
            .outcome
            .is_none()
    );
    assert!(
        store
            .observation_trace_tool_result(cut.source_cut.as_ref().unwrap(), occurrence)
            .unwrap()
            .is_none()
    );
}

#[test]
fn live_domain_refresh_defers_trace_and_keeps_issued_pins_while_checkpoint_reads_its_cut() {
    let (mut projection, store, call, witness) = native_running_tool_fixture();
    install_current_trace(&mut projection, &store);
    let cached = projection.checkpoint_candidate().unwrap().snapshot.trace;
    let issued = cached.read_cut.clone().unwrap();
    let occurrence = witness.tool_occurrence.unwrap();
    commit_result_without_terminal_j(&mut projection, &store, call);
    let fence = projection.read_domain_cut().unwrap();
    crate::session_view::trace::take_page_read_work();
    let live = fence
        .read_live(&store, &projection.read_supersession())
        .unwrap();
    assert!(live.trace.is_none());
    assert_eq!(crate::session_view::trace::take_page_read_work(), 0);
    publish_source_fact(&mut projection, |projection| {
        assert!(projection.install_read_domains(&fence, Ok(live), true));
    });
    assert_eq!(
        projection.checkpoint_candidate().unwrap().snapshot.trace,
        cached
    );
    crate::session_view::trace_observation::validate_published(
        &issued,
        &projection.checkpoint_read_cut(),
    )
    .unwrap();
    assert_frozen_tool_result_absent(&store, &issued, &occurrence);
    let cursor = projection.cursor;
    crate::session_view::trace::take_page_read_work();
    let complete = projection
        .checkpoint_seed()
        .checkpoint_with_read_domains(&store)
        .unwrap();
    assert_eq!(crate::session_view::trace::take_page_read_work(), 0);
    assert_eq!(
        complete.snapshot.trace.records,
        [] as [crate::observation::trace::TraceRecord; 0]
    );
    assert!(complete.snapshot.trace.read_cut.is_none());
    assert!(
        store
            .observation_trace_tool_result(
                complete.read_cut.source_cut.as_ref().unwrap(),
                &occurrence
            )
            .unwrap()
            .is_some()
    );
    assert_eq!(
        projection.cursor, cursor,
        "inspection publishes no replacement"
    );
    assert_eq!(
        projection.checkpoint_candidate().unwrap().snapshot.trace,
        cached
    );
    crate::session_view::trace_observation::validate_published(
        &issued,
        &projection.checkpoint_read_cut(),
    )
    .unwrap();
}

mod scale {
    use super::*;

    #[test]
    fn t08_t14_t19_cached_trace_cut_survives_c_without_j_and_4097_unrelated_publications() {
        let (mut projection, store, call, witness) = native_running_tool_fixture();
        install_current_trace(&mut projection, &store);
        let initial = projection.checkpoint_candidate().unwrap();
        let cached = initial.snapshot.trace.clone();
        let issued = cached.read_cut.as_ref().unwrap().clone();
        assert_eq!(issued, initial.read_cut);
        assert_eq!(
            projection
                .checkpoint_seed()
                .display()
                .unwrap()
                .snapshot
                .trace,
            cached
        );
        let held_fence = projection.read_domain_fence();
        let held_read = held_fence.read(&store).unwrap();
        let occurrence = witness.tool_occurrence.unwrap();
        assert!(
            store
                .observation_trace_tool_result(issued.source_cut.as_ref().unwrap(), &occurrence)
                .unwrap()
                .is_none()
        );

        commit_result_without_terminal_j(&mut projection, &store, call);
        let later = projection.checkpoint_candidate().unwrap();
        assert_eq!(later.read_cut.through, issued.through);
        assert!(
            later.read_cut.source_cut.as_ref().unwrap().ledger_through
                > issued.source_cut.as_ref().unwrap().ledger_through
        );
        assert_eq!(later.snapshot.trace, cached);
        assert!(
            !projection.install_read_domains(&held_fence, Ok(held_read), true),
            "a gated old worker result cannot install after C advances"
        );
        assert!(
            store
                .observation_trace_tool_result(
                    later.read_cut.source_cut.as_ref().unwrap(),
                    &occurrence
                )
                .unwrap()
                .is_some()
        );

        for _ in 0..4_097 {
            publish_source_fact(&mut projection, |projection| {
                projection.publish();
            });
        }
        assert!(projection.cursor().get() >= initial.cursor.get() + 4097);
        assert_eq!(
            projection.checkpoint_candidate().unwrap().snapshot.trace,
            cached
        );
        crate::session_view::trace_observation::validate_published(
            &issued,
            &projection.checkpoint_read_cut(),
        )
        .unwrap();
        assert_frozen_tool_result_absent(&store, &issued, &occurrence);
        let mut tampered = issued.clone();
        tampered.through += 1;
        assert!(matches!(
            crate::session_view::trace_observation::validate_published(
                &tampered,
                &projection.checkpoint_read_cut()
            ),
            Err(ViewError::ReadCutExpired)
        ));

        install_current_trace(&mut projection, &store);
        let refreshed = projection.checkpoint_candidate().unwrap();
        assert_eq!(
            refreshed.snapshot.trace.read_cut.as_ref(),
            Some(&refreshed.read_cut)
        );
        crate::session_view::trace_observation::validate_published(&issued, &refreshed.read_cut)
            .unwrap();
        assert_durable_detail_survives_eviction_and_mutation(&store, &cached, &issued);
    }

    fn assert_durable_detail_survives_eviction_and_mutation(
        store: &rustx_session::Session,
        cached: &crate::observation::trace::TracePage,
        issued: &crate::observation::cut::ViewSources,
    ) {
        let pending = store
            .accept_inbound(rustx_session::InboundDraft {
                message_id: Some(MessageId::new("post-eviction-pending")),
                source: UserSource::Human,
                kind: InboundKind::Message,
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "advance mutation revision".into(),
                })],
                timestamp: chrono::DateTime::from_timestamp(1_700_000_005, 0).unwrap(),
                correlation: None,
            })
            .unwrap();
        store
            .remove_pending(&rustx_session::PendingInboundRef {
                sequence: pending.sequence,
                revision: 0,
            })
            .unwrap();
        assert!(
            store.observation_read_cut().unwrap().read.mutation_revision
                > issued.source_cut.as_ref().unwrap().read.mutation_revision
        );
        let row = cached
            .records
            .iter()
            .find(|record| record.kind == crate::observation::trace::TraceKind::Tool)
            .expect("cached tool row");

        let live_detail =
            crate::session_view::trace_observation::history_detail(store, issued, &row.id).unwrap();
        assert_eq!(&live_detail.read_cut, issued);
        assert_eq!(live_detail.total, 1);

        let cold_cut = crate::session_view::trace_observation::history_cut(store).unwrap();

        let cold_detail =
            crate::session_view::trace_observation::history_detail(store, &cold_cut, &row.id)
                .unwrap();
        assert_eq!(cold_detail.read_cut, cold_cut);
        assert_eq!(cold_detail.total, 1);
    }
}

#[test]
fn t08_t14_cached_trace_cut_is_not_retagged_by_todo_or_unchanged_installation() {
    let (mut projection, store, _, _) = native_running_tool_fixture();
    install_current_trace(&mut projection, &store);
    let cached = projection.checkpoint_candidate().unwrap().snapshot.trace;
    let cursor = projection.cursor;
    projection.read_demand.invalidate();
    install_current_trace(&mut projection, &store);
    assert_eq!(
        projection.cursor, cursor,
        "an identical source installation creates no publication"
    );
    publish_source_fact(&mut projection, |projection| {
        projection.publish();
    });
    assert_eq!(
        projection.checkpoint_candidate().unwrap().snapshot.trace,
        cached
    );
    assert_eq!(latest(&mut projection, cursor).snapshot.trace, cached);
}

#[test]
fn unattended_publications_allocate_no_domain_caches_before_first_checkpoint() {
    let (mut projection, store) = initialized_source_projection();
    let initial = projection.checkpoint_seed();
    assert!(!initial.prepared.initialized());
    let started = append_source_attempt_start(&store, "late-attach");
    publish_source_fact(&mut projection, |projection| {
        projection.apply_native_batch(started.observation.native_batch().unwrap());
    });
    let current = projection.checkpoint_seed();
    assert!(!current.prepared.initialized());
    let checkpoint = current.checkpoint_candidate().unwrap();
    assert_eq!(checkpoint.read_cut.through, started.sequence);
    assert_eq!(
        checkpoint.read_cut.source_cut,
        Some(store.observation_read_cut().unwrap())
    );
    assert!(current.prepared.initialized());
    assert!(!initial.prepared.initialized());
}

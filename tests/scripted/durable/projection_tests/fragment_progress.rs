use super::*;
use crate::context::chunks::ChunkPlan;
use crate::context::summarizer::SummaryGeneration;
use rustx_events::context::operation::{
    CompactionMode, CompactionOperationPhase, CompactionOperationStatus, ViewCompactionProgress,
};
use rustx_model::selected_input::SelectedModelInput;
use rustx_model::structured::StructuredOutputStrategy;
use {
    crate::context::coverage::VerifiedPrefixCoverage,
    rustx_model::context::coverage::PrefixCoverage,
};

const BODY: &str = concat!(
    "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz",
    "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz",
);
const HEADER: &str = "[#1 User]: ";

pub(crate) fn next_byte(
    plan: &mut ChunkPlan,
    previous: Option<&SummaryGeneration>,
) -> crate::context::summarizer::SummaryRequest {
    plan.next(previous, None, None, 1, true, |request| {
        Ok(request.fragment.as_ref().unwrap().text.len() as u64)
    })
    .unwrap()
}

fn commit_coverage(
    store: &Session,
    operation: &CompactionOperationId,
    mut checkpoint: CheckpointCandidate,
    input: &SelectedModelInput,
    plan: &ChunkPlan,
) {
    let fragments = u32::try_from(HEADER.len() + BODY.len()).unwrap();
    let witness = plan.completed_coverage().unwrap();
    assert_eq!(witness.source_count(), 1);
    assert_eq!(witness.rendered_bytes(), u64::from(fragments));
    let record = PrefixCoverage::from_capture(
        checkpoint.read_cut.clone(),
        1,
        witness.capture_digest().to_owned(),
        witness.rendered_bytes(),
        witness.rendered_digest().to_owned(),
        None,
    )
    .unwrap();
    let CheckpointMessage::Derived(body) = &mut checkpoint.items.first_mut().unwrap().message
    else {
        panic!()
    };
    let ProjectedMessage::User { kind, .. } = &mut body.message else {
        panic!()
    };
    *kind = rustx_model::projected::ProjectedUserKind::CompactionContext;
    let proof = VerifiedPrefixCoverage::seal(
        record.clone(),
        input,
        None,
        body,
        checkpoint.summary_generation.as_ref(),
        false,
    )
    .unwrap();
    checkpoint.prefix_coverage = Some(record.clone());
    let mut commit = commit_input(
        store,
        operation.as_str(),
        checkpoint,
        &CancellationSignal::new(),
    );
    commit.prefix_proof = Some(proof);
    store.commit_projection(commit).unwrap();
    assert_eq!(
        store
            .projection_head()
            .unwrap()
            .unwrap()
            .candidate
            .prefix_coverage,
        Some(record)
    );
    let evidence = store.compaction_restart_evidence(operation).unwrap();
    assert!(evidence.committed);
    assert_eq!(evidence.accepted_fragments, fragments);
}

fn envelope(store: &Session, event: RuntimeEvent) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(""),
        sequence: 0,
        conversation_id: store.conversation_id().clone(),
        attempt_id: None,
        turn_id: None,
        timestamp: chrono::Utc::now(),
        event,
    }
}

fn status(operation: &CompactionOperationId, accepted_fragments: u32) -> CompactionOperationStatus {
    CompactionOperationStatus {
        operation_id: operation.clone(),
        admission_generation: 1,
        triggering_attempt_id: None,
        waiting_attempt_id: None,
        phase: CompactionOperationPhase::Generating,
        accepted_fragments,
        diagnostic: None,
    }
}

#[test]
fn proactive_status_persists_257_fragments_and_rejects_unearned_progress() {
    run(None);
}

fn admit(store: &Session, operation: &CompactionOperationId, proactive: bool) {
    if proactive {
        let started = envelope(
            store,
            RuntimeEvent::CompactionStarted {
                operation_id: operation.clone(),
                mode: CompactionMode::Proactive,
            },
        );
        let mut initial = envelope(
            store,
            RuntimeEvent::CompactionOperationUpdated {
                status: status(operation, 0),
            },
        );
        initial.timestamp = started.timestamp;
        store.append_compaction_admission(started, initial).unwrap();
    } else {
        begin_compaction(store, operation);
    }
}

fn append_fragment(
    store: &Session,
    operation: &CompactionOperationId,
    count: u32,
    ranges: &[rustx_model::auxiliary::AuxiliarySourceRange],
    generation: &rustx_model::context::checkpoint::SummaryGenerationRef,
) {
    let event = |accepted_fragments| {
        envelope(
            store,
            RuntimeEvent::CompactionChunkAccepted {
                operation_id: operation.clone(),
                accepted_fragments,
                source_manifest: rustx_model::auxiliary::AuxiliarySourceManifest::new(ranges)
                    .unwrap(),
                generation: Some(generation.clone()),
            },
        )
    };
    if count == 257 {
        assert!(store.append_fixture_event(event(256)).is_err());
        assert!(store.append_fixture_event(event(258)).is_err());
    }
    store.append_fixture_event(event(count)).unwrap();
}

type Replay = fn(&Session, u32, &mut ChunkPlan) -> ViewCompactionProgress;

pub(crate) fn run(replay: Option<Replay>) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("fragments.sqlite");
    let conversation = ConversationId::generate();
    let mut store = Session::open(conversation.clone(), &path).unwrap();
    let mut source = message(1);
    let MessageBlock::User(user) = &mut source else {
        panic!()
    };
    user.content = vec![UserContentBlock::Text(TextBlock {
        text: BODY.to_owned(),
    })];
    store.initialize(std::slice::from_ref(&source)).unwrap();
    let mut input = SelectedModelInput::default();
    input.push(source.into());
    let operation = CompactionOperationId::new("durable-fragments");
    let mut checkpoint = candidate(&store, "fragment-summary", vec![summary("result")]);
    let mut plan = ChunkPlan::new_captured(&input, &input, 1, &checkpoint.read_cut).unwrap();
    admit(&store, &operation, replay.is_none());
    let mut previous: Option<SummaryGeneration> = None;
    let mut count = 0u32;
    let rendered = format!("{HEADER}{BODY}");
    while !plan.is_complete() {
        let request = next_byte(&mut plan, previous.as_ref());
        assert_eq!(
            request.fragment.as_ref().unwrap().text,
            &rendered[count as usize..=count as usize]
        );
        let prior = request
            .previous
            .as_ref()
            .and_then(|carry| carry.generation.clone());
        let ranges = request.fragment.as_ref().unwrap().ranges.clone();
        assert_eq!(ranges.len(), 1);
        assert_eq!(
            (ranges[0].byte_start, ranges[0].byte_end),
            (count, count + 1)
        );
        let (call, physical) = start_fragment_call(
            &store,
            &operation,
            checkpoint.read_cut.clone(),
            prior.as_ref().map(preceding),
            prior,
            ranges.to_vec(),
            StructuredOutputStrategy::Prompt,
        );
        settle_summary_call(&store, call.clone(), physical);
        let generation =
            summary_reference(&store, call, store.auxiliary_audit_cut().unwrap().journal);
        plan.accept(&request).unwrap();
        count += 1;
        append_fragment(&store, &operation, count, &ranges, &generation);
        if replay.is_none() && count == 257 {
            let update = |count| RuntimeEvent::CompactionOperationUpdated {
                status: status(&operation, count),
            };
            assert!(
                store
                    .append_fixture_event(envelope(&store, update(258)))
                    .is_err()
            );
            let saved = store
                .append_fixture_event(envelope(&store, update(257)))
                .unwrap();
            drop(store);
            let reopened = Session::open(conversation.clone(), &path).unwrap();
            let page = reopened.read_events(Some(saved.sequence - 1), 1).unwrap();
            assert!(
                matches!(&page.events[0].event, RuntimeEvent::CompactionOperationUpdated { status } if status.accepted_fragments == 257)
            );
            return;
        }
        let restored = if count == 257 || plan.is_complete() {
            drop(store);
            store = Session::open(conversation.clone(), &path).unwrap();
            let evidence = store.compaction_restart_evidence(&operation).unwrap();
            assert!(!evidence.committed);
            assert_eq!(evidence.accepted_fragments, count);
            plan = ChunkPlan::new_captured(&input, &input, 1, &checkpoint.read_cut).unwrap();
            let progress = replay.unwrap()(&store, count, &mut plan);
            assert_eq!(progress.operation_id, operation);
            assert_eq!(progress.accepted_fragments, evidence.accepted_fragments);
            assert_eq!(
                progress.source_manifest,
                rustx_model::auxiliary::AuxiliarySourceManifest::new(&ranges)
            );
            assert_eq!(progress.generation.as_ref(), Some(&generation));
            status(&operation, progress.accepted_fragments)
                .validate()
                .unwrap();
            count = progress.accepted_fragments;
            progress.generation
        } else {
            Some(generation)
        };
        previous = Some(SummaryGeneration {
            text: "result".into(),
            generation: restored,
            validated_refs: std::collections::BTreeSet::new(),
        });
    }
    assert_eq!(count as usize, rendered.len());
    checkpoint.summary_generation = previous.unwrap().generation;
    commit_coverage(&store, &operation, checkpoint, &input, &plan);
}

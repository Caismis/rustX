use super::*;
use crate::context::checkpoint::{OriginActivation, ProjectionActivation, ProjectionActivationId};
use crate::context::resources::{JournalFrontier, LedgerFrontier, ResourceReadCut};
use crate::message::types::{
    InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use crate::model::ModelInputMessage;
use crate::runtime::identity::{CheckpointId, MessageId};

fn scope() -> ConversationId {
    ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18")
}

fn source(index: usize) -> CheckpointSourceRef {
    CheckpointSourceRef {
        conversation_id: scope(),
        checkpoint_id: CheckpointId::new(format!("source-{index}")),
        content_digest: "digest".into(),
    }
}

fn message(index: usize) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(format!("message-{index}")),
        content: vec![UserContentBlock::Text(crate::message::content::TextBlock {
            text: "history".into(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    })
}

fn derived(
    sources: Vec<CanonicalMessageRef>,
    checkpoint_sources: Vec<CheckpointSourceRef>,
    summary: bool,
) -> DerivedModelMessage {
    DerivedModelMessage {
        message: ProjectedMessage::User {
            content: vec![],
            source: UserSource::Runtime,
            kind: if summary {
                crate::model::projected::ProjectedUserKind::CompactionContext
            } else {
                crate::model::projected::ProjectedUserKind::Message
            },
            timestamp: None,
        },
        sources: sources.into(),
        checkpoint_sources: checkpoint_sources.into(),
        transformations: vec![if summary {
            SemanticTransformation::Summary
        } else {
            SemanticTransformation::UploadRendering
        }],
    }
}

fn item(derived: DerivedModelMessage) -> CheckpointItem {
    CheckpointItem {
        message: CheckpointMessage::Derived(Box::new(derived)),
        call_sources: vec![],
        result_call: None,
    }
}

fn candidate(items: Vec<CheckpointItem>) -> CheckpointCandidate {
    CheckpointCandidate {
        checkpoint_id: CheckpointId::new("parent"),
        expected_head: None,
        read_cut: ResourceReadCut {
            conversation_id: scope(),
            ledger: LedgerFrontier(2048),
            journal: JournalFrontier(2048),
            transcript: crate::durable::TranscriptCursor::new(2048),
            projection_activation: ProjectionActivationId(0),
        },
        base_frontier: LedgerFrontier(2048),
        prefix_coverage: None,
        items: items.try_into().unwrap(),
        summary_metadata: None,
        summary_generation: None,
    }
}

fn parent(items: Vec<CheckpointItem>) -> crate::durable::projection::ProjectionCheckpoint {
    let candidate = candidate(items);
    let fingerprint = candidate.fingerprint();
    crate::durable::projection::ProjectionCheckpoint {
        activation: ProjectionActivation {
            activation: ProjectionActivationId(1),
            ledger: candidate.base_frontier,
            checkpoint_id: candidate.checkpoint_id.clone(),
            origin: OriginActivation {
                conversation_id: scope(),
                activation: ProjectionActivationId(1),
                completed_journal: JournalFrontier(1),
            },
            destination_installation: None,
        },
        candidate,
        fingerprint,
        occupancy: None,
    }
}

fn assert_candidate_fits(provenance: &SummaryProvenance, retained: &[CheckpointItem]) {
    let mut summary = derived(vec![], vec![], true);
    summary.sources = provenance.sources.clone();
    summary.checkpoint_sources = provenance.checkpoint_sources.clone();
    let mut items = vec![item(summary)];
    items.extend_from_slice(retained);
    candidate(items).validate_budget().unwrap();
}

#[test]
fn ordered_provenance_uses_the_same_window_on_capture_and_decode() {
    use crate::model::projected::SourceRefs;
    use std::io::{BufReader, Seek};
    let peak = SourceRefs::<CanonicalMessageRef>::take_peak_inline_bytes;
    let reference = |n| CanonicalMessageRef::of(&scope(), &message(100_000 + n));
    let mut previous = None;
    for count in [1025, 8192] {
        let mut input = derived(vec![], vec![], false);
        input.sources = (0..count).rev().chain(0..count).map(reference).collect();
        input.checkpoint_sources = (0..count)
            .rev()
            .chain(0..count)
            .map(|n| source(100_000 + n))
            .collect();
        let selected: crate::model::SelectedModelInput =
            vec![ModelInputMessage::Derived(input)].into();
        peak();
        let proof =
            SummaryProvenance::collect(&selected.freeze(&scope()), 1, &scope(), None).unwrap();
        let hot = peak();
        assert!((1..=64 * 1024).contains(&hot));
        if let Some(prior) = previous.replace(hot) {
            assert_eq!(hot, prior);
        }
        let mut summary = derived(vec![], vec![], true);
        summary.sources = proof.sources;
        summary.checkpoint_sources = proof.checkpoint_sources;
        let value = candidate(vec![item(summary)]);
        let mut file = tempfile::tempfile().unwrap();
        serde_json::to_writer(&mut file, &value).unwrap();
        file.rewind().unwrap();
        let cold: CheckpointCandidate = serde_json::from_reader(BufReader::new(file)).unwrap();
        assert_eq!(peak(), hot);
        assert_eq!(cold.fingerprint(), value.fingerprint());
        let CheckpointMessage::Derived(summary) = &cold.items.first().unwrap().message else {
            unreachable!()
        };
        assert!(summary.sources.is_spooled() && summary.checkpoint_sources.is_spooled());
        assert!(summary.sources.iter().eq((0..count).map(reference)));
        assert!(
            summary
                .checkpoint_sources
                .iter()
                .eq((0..count).map(|n| source(100_000 + n)))
        );
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(16))]
    #[test]
    fn successive_compactions_preserve_retired_sources_across_decode(
        batches in proptest::collection::vec(proptest::collection::vec(0usize..9, 1..8), 2..6)
    ) {
        let mut summary = None;
        for (round, batch) in batches.into_iter().enumerate() {
            let mut selected = Vec::new();
            if let Some(previous) = summary.take() {
                selected.push(ModelInputMessage::Derived(previous));
            }
            selected.extend(batch.iter().map(|&id| ModelInputMessage::Canonical(message(id))));
            let retired = selected.len();
            selected.push(ModelInputMessage::Canonical(message(99)));
            let input: crate::model::SelectedModelInput = selected.into();
            let owner = source(round);
            let proof = SummaryProvenance::collect(
                &input.freeze(&scope()), retired, &scope(),
                (round != 0).then_some((&owner.checkpoint_id, owner.content_digest.as_str())),
            ).unwrap();
            let unique = batch.into_iter().collect::<std::collections::BTreeSet<_>>();
            assert!(proof.sources.iter().eq(unique.into_iter().map(|id| CanonicalMessageRef::of(&scope(), &message(id)))));
            assert_eq!(proof.includes_previous_summary, round != 0);
            assert!(proof.checkpoint_sources.iter().eq((round != 0).then_some(owner)));
            let next = derived(proof.sources.iter().collect(), proof.checkpoint_sources.iter().collect(), true);
            let encoded = serde_json::to_vec(&next).unwrap();
            let decoded: DerivedModelMessage = serde_json::from_slice(&encoded).unwrap();
            assert_eq!(decoded, next);
            summary = Some(decoded);
        }
    }
}

#[test]
fn conflicting_repeated_summary_source_fails_collection() {
    let one = source(1);
    let mut changed = one.clone();
    changed.content_digest.push('x');
    let input: crate::model::SelectedModelInput = vec![ModelInputMessage::Derived(derived(
        vec![],
        vec![one, changed],
        false,
    ))]
    .into();
    assert!(SummaryProvenance::collect(&input.freeze(&scope()), 1, &scope(), None).is_err());
}

#[test]
fn non_summary_checkpoint_sources_are_counted_and_deduplicated() {
    let mut refs: Vec<_> = (0..1023).map(source).collect();
    refs.push(source(0));
    let original = derived(vec![], refs, false);
    let previous = parent(vec![item(original.clone())]);
    assert!(previous.candidate.validate_budget().is_ok());
    assert!(
        crate::context::checkpoint::compile_checkpoint::<
            crate::context::checkpoint::CheckpointError,
        >(&previous.candidate, |_, _| panic!(
            "checkpoint-only provenance needs no canonical body"
        ),)
        .is_ok()
    );
    for canonical_count in [1, 2] {
        let input: crate::model::SelectedModelInput =
            std::iter::once(ModelInputMessage::Derived(original.clone()))
                .chain((0..canonical_count).map(|i| ModelInputMessage::Canonical(message(i))))
                .collect();
        let provenance = SummaryProvenance::collect(
            &input.freeze(&scope()),
            canonical_count + 1,
            &scope(),
            Some((
                &previous.candidate.checkpoint_id,
                previous.fingerprint.as_str(),
            )),
        )
        .unwrap();
        assert_eq!(provenance.checkpoint_sources.len(), 1023);
        assert!(!provenance.includes_previous_summary);
        assert_candidate_fits(&provenance, &[]);
    }

    let input: crate::model::SelectedModelInput = vec![ModelInputMessage::Derived(original)].into();
    let provenance = SummaryProvenance::collect(
        &input.freeze(&scope()),
        1,
        &scope(),
        Some((
            &previous.candidate.checkpoint_id,
            previous.fingerprint.as_str(),
        )),
    )
    .unwrap();
    for count in [1, 2] {
        let retained = vec![item(derived(
            vec![],
            (0..count).map(source).collect(),
            false,
        ))];
        assert_candidate_fits(&provenance, &retained);
    }
}

#[test]
fn parent_is_counted_only_when_a_summary_is_retired() {
    let previous_summary = derived(vec![], vec![source(0)], true);
    let previous = parent(vec![item(previous_summary.clone())]);
    let make_input = |count| {
        std::iter::once(ModelInputMessage::Derived(previous_summary.clone()))
            .chain((0..count).map(|i| ModelInputMessage::Canonical(message(i))))
            .collect::<crate::model::SelectedModelInput>()
    };
    for canonical_count in [1023, 1024] {
        let input = make_input(canonical_count).freeze(&scope());
        let provenance = SummaryProvenance::collect(
            &input,
            canonical_count + 1,
            &scope(),
            Some((
                &previous.candidate.checkpoint_id,
                previous.fingerprint.as_str(),
            )),
        )
        .unwrap();
        assert_eq!(provenance.checkpoint_sources.len(), 1);
        assert_eq!(
            provenance
                .checkpoint_sources
                .single()
                .unwrap()
                .checkpoint_id,
            previous.candidate.checkpoint_id
        );
        assert_candidate_fits(&provenance, &[]);
    }
}

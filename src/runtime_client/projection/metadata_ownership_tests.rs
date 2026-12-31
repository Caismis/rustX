use super::super::CheckpointSeed;
use crate::observation::content::{
    CanonicalContentComponent, CanonicalContentLocator, ContentRef, ContentRepresentation,
    ContentSource,
};
use crate::observation::cut::ContentBinding;
fn seed() -> CheckpointSeed {
    let (projection, _store) = initialized_source_projection();
    (*projection.checkpoint_seed()).clone()
}
fn binding(seed: &CheckpointSeed, message: &MessageBlock, path: Vec<String>) -> ContentBinding {
    ContentBinding {
        source_path: Some(vec!["text".into()]),
        path,
        content_ref: ContentRef {
            conversation_id: seed.snapshot.conversation_id.clone(),
            source: ContentSource::CanonicalMessageBlock {
                component: CanonicalContentComponent::Payload,
                locator: CanonicalContentLocator::ByMessageId {
                    message_id: message.id().clone(),
                },
                block_index: ContentBlockIndex::new(0),
            },
            representation: ContentRepresentation::Utf8Text,
            content_revision: 1,
            readable_end: 7,
        }
        .into(),
        deferred: true,
    }
}

#[test]
fn merged_frontier_pass_preserves_cut_and_duplicate_override_precedence() {
    use crate::observation::capture::Capture;
    use crate::observation::cut::CollectionFrontier;
    use crate::runtime::identity::ObservationCollectionCut;
    let seed = &mut seed();
    seed.live_block_total = 11;
    seed.live_tool_total = 12;
    seed.canonical_foreground = None;
    seed.source_frontiers.clear();
    seed.read_cut.collection_cuts.clear();
    seed.snapshot.pending_interactions.clear();
    seed.read_cut
        .domain_revisions
        .insert("pending_interactions".into(), 8);
    for (domain, total) in [
        ("pending_primary", 3),
        ("pending_children", 4),
        ("pending_interactions", 17),
    ] {
        seed.read_cut.collection_cuts.insert(
            domain.into(),
            ObservationCollectionCut {
                generation: 1,
                total,
            },
        );
    }
    let frontier = |domain: &str| CollectionFrontier {
        domain: domain.into(),
        revision: 0,
        total: 9,
        loaded: 1,
        next_offset: Some(7),
    };
    let mut original = frontier("ordinary");
    original.total = 100;
    original.loaded = 5;
    seed.source_frontiers.insert("ordinary".into(), original);
    let mut capture = Capture::new(7);
    capture.collections = [
        "pending_interactions",
        "pending_interactions",
        "ordinary",
        "ordinary",
        "attempt.in_flight.blocks",
        "attempt.foreground",
        "messages",
        "inbound.pending",
        "transcript.entries",
    ]
    .into_iter()
    .map(frontier)
    .collect();
    let cut = seed.source_cut.as_mut().expect("initialized native cut");
    cut.ledger_through = 31;
    cut.read.pending_total = 32;
    cut.transcript_total = 33;
    seed.capture_collection_frontiers(&mut capture);
    assert_eq!(
        capture
            .collections
            .iter()
            .map(|value| value.total)
            .collect::<Vec<_>>(),
        [7, 17, 100, 9, 11, 12, 31, 32, 33]
    );
    assert_eq!(
        capture
            .collections
            .iter()
            .map(|value| value.next_offset)
            .collect::<Vec<_>>(),
        [
            Some(0),
            Some(1),
            Some(0),
            Some(7),
            Some(1),
            Some(1),
            Some(0),
            Some(0),
            Some(0)
        ]
    );
    assert_eq!(capture.collections[0].revision, 8);
    assert_eq!(capture.collections[1].revision, 8);
}

#[test]
fn content_resolution_keeps_argument_precedence_and_missing_representation_semantics() {
    let mut seed = seed();
    let message = compactable_user("content-resolution-precedence");
    for path in [vec![], vec!["text".into()], vec!["arguments".into()]] {
        for representation in [
            ContentRepresentation::Utf8Text,
            ContentRepresentation::RawJsonUtf8,
        ] {
            for available in [0_u8, 1, 2, 3] {
                seed.content_metadata.clear();
                let mut original = binding(&seed, &message, path.clone());
                Arc::make_mut(&mut original.content_ref).representation = representation;
                let ContentSource::CanonicalMessageBlock {
                    component,
                    locator,
                    block_index,
                } = &original.content_ref.source
                else {
                    unreachable!()
                };
                for (bit, kind, revision) in [
                    (1, ContentRepresentation::Utf8Text, 10),
                    (2, ContentRepresentation::RawJsonUtf8, 20),
                ] {
                    if available & bit == 0 {
                        continue;
                    }
                    let mut reference = original.content_ref.clone();
                    Arc::make_mut(&mut reference).representation = kind;
                    Arc::make_mut(&mut reference).content_revision = revision;
                    seed.content_metadata.insert(
                        (
                            component.key(),
                            locator.key().into_owned(),
                            block_index.get(),
                            kind.key(),
                        ),
                        Arc::new(reference.as_ref().clone()),
                    );
                }
                let expected = if available & 2 != 0
                    && (path.last().is_some_and(|field| field == "arguments")
                        || representation == ContentRepresentation::RawJsonUtf8)
                {
                    20
                } else if available & 1 != 0 && representation == ContentRepresentation::Utf8Text {
                    10
                } else {
                    1
                };
                let historical = original.clone();
                let mut bindings = vec![original.into()];
                seed.resolve_captured_content(&mut bindings);
                assert_eq!(bindings[0].content_ref.content_revision, expected);
                assert_eq!(historical.content_ref.content_revision, 1);
            }
        }
    }
}

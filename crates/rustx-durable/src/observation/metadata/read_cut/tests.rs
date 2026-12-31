use super::*;
use crate::observation::{preflight, structural_json};
use rustx_types::runtime::identity::{ConversationId, ObservationCollectionCut};
use std::collections::BTreeMap;

fn cut() -> ViewSources {
    ViewSources {
        canonical_foreground: None,
        conversation_id: ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        activation_id: None,
        live: None,
        through: 2,
        source_cut: None,
        domain_revisions: super::super::MetadataFragment::default(),
        collection_cuts: super::super::MetadataFragment::default(),
    }
}
#[derive(Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlainCut<'a> {
    canonical_foreground: &'a Option<crate::observation::cut::CanonicalForegroundReadCut>,
    conversation_id: &'a ConversationId,
    activation_id: &'a Option<rustx_types::runtime::identity::SubagentId>,
    live: &'a Option<crate::observation::cut::PublicationFrontier>,
    through: u64,
    /// Immutable durable descriptor frontier captured with this display cut.
    source_cut: &'a Option<crate::observation::ObservationReadCut>,
    domain_revisions: BTreeMap<String, u64>,
    collection_cuts: BTreeMap<String, ObservationCollectionCut>,
}
fn plain(cut: &ViewSources) -> PlainCut<'_> {
    let ViewSources {
        canonical_foreground,
        conversation_id,
        activation_id,
        live,
        through,
        source_cut,
        domain_revisions,
        collection_cuts,
    } = cut;
    PlainCut {
        canonical_foreground,
        conversation_id,
        activation_id,
        live,
        through: *through,
        source_cut,
        domain_revisions: domain_revisions
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect(),
        collection_cuts: collection_cuts
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect(),
    }
}
fn wire<T: Serialize + schemars::JsonSchema>(value: &T) -> Option<Vec<u8>> {
    let root = structural_json::root::<T>();
    serde_json::to_vec(&structural_json::Encoded {
        value,
        schema: &root,
        root: &root,
    })
    .ok()
}
fn check(cut: &ViewSources) {
    let original = plain(cut);
    assert_eq!(
        serde_json::to_vec(cut).unwrap(),
        serde_json::to_vec(&original).unwrap()
    );
    assert_eq!(wire(cut), wire(&original));
    let size = cut.size();
    let budget = preflight::required_safe_integer_budget(&original, CHECKPOINT_TARGET_BYTES);
    assert_eq!(size.budget, budget);
    assert_eq!(
        size.exact,
        crate::observation::bounded::bounded_structural_len_with_budget(
            &original,
            CHECKPOINT_TARGET_BYTES,
            budget
        )
    );
    if let Some(bytes) = wire(cut).filter(|_| size.exact.is_some()) {
        let decoded: ViewSources =
            structural_json::decode(serde_json::from_slice(&bytes).unwrap()).unwrap();
        assert_eq!(&decoded, cut);
    }
}
#[test]
fn read_cut_shared_maps_preserve_plain_wire_schema_and_composed_size() {
    let mut value = cut();
    check(&value);
    for quantity in [0, 1, 127, 128, 9_007_199_254_740_991, u64::MAX] {
        value.live = Some(crate::observation::cut::PublicationFrontier {
            stream_id: rustx_types::runtime::identity::PublicationStreamId::new("stream"),
            revision: quantity,
        });
        value.through = quantity;
        value
            .domain_revisions
            .insert(format!("domain-水\"\\-{quantity}").into(), quantity);
        value.collection_cuts.insert(
            format!("collection-{quantity}").into(),
            ObservationCollectionCut {
                generation: quantity,
                total: quantity,
            },
        );
        check(&value);
        let mut headed = value.clone();
        let locator = crate::observation::content::CanonicalContentLocator::ByMessageId {
            message_id: rustx_types::runtime::identity::MessageId::new("header-水\"\\"),
        };
        headed.canonical_foreground = Some(crate::observation::cut::CanonicalForegroundReadCut {
            locator,
            total: quantity,
        });
        headed.activation_id = Some(rustx_types::runtime::identity::SubagentId::new(
            "activation",
        ));
        headed.source_cut = Some(crate::observation::ObservationReadCut {
            read: crate::reading::ConversationReadCut {
                conversation_id: headed.conversation_id.clone(),
                through: quantity,
                journal: quantity,
                transcript: quantity,
                mutation_revision: quantity,
                ledger_through: quantity,
                surface_revision: rustx_conversation::SurfaceRevision::new(quantity),
                transcript_total: quantity,
                pending_through: quantity,
                pending_total: quantity,
            },
            ledger_through: quantity,
            transcript_total: quantity,
            surface_revision: rustx_conversation::SurfaceRevision::new(quantity),
            inherited_through: crate::TranscriptCursor::new(quantity),
        });
        check(&headed);
    }
    let mut current = serde_json::to_value(schemars::schema_for!(ViewSources)).unwrap();
    let mut previous = serde_json::to_value(schemars::schema_for!(PlainCut)).unwrap();
    current.as_object_mut().unwrap().remove("title");
    previous.as_object_mut().unwrap().remove("title");
    assert_eq!(current, previous);
}
#[test]
fn read_cut_map_certificates_reuse_unchanged_roots_and_invalidate_mutation() {
    use crate::observation::metadata::take_work;
    let mut value = cut();
    value.domain_revisions.insert("a".into(), 1);
    take_work();
    let before = value.size();
    assert_eq!(take_work(), 2);
    let original = value.clone();
    let wire_before = wire(&original);
    value.through += 1;
    value.through += 1;
    let _ = value.size();
    assert_eq!(
        take_work(),
        0,
        "changing only the cut header does not rewalk either map"
    );
    value.domain_revisions.insert("b".into(), u64::MAX);
    let _ = value.size();
    assert_eq!(take_work(), 1, "only the changed map is measured again");
    assert_eq!(original.size(), before);
    assert_eq!(wire(&original), wire_before);
    check(&value);
    check(&original);
    drop(original);
    value.collection_cuts.insert(
        "new".into(),
        ObservationCollectionCut {
            generation: 3,
            total: 4,
        },
    );
    let _ = value.size();
    take_work();
    value.collection_cuts.insert(
        "new".into(),
        ObservationCollectionCut {
            generation: 5,
            total: 6,
        },
    );
    let _ = value.size();
    assert_eq!(
        take_work(),
        1,
        "a unique owner also invalidates its old certificate"
    );
    check(&value);
}

#[test]
fn read_cut_revision_updates_share_keys_and_preserve_issued_cut_and_exhaustion() {
    let mut value = cut();
    assert_eq!(value.domain_revisions.advance_revision("attempt"), Some(1));
    let original = value.clone();
    let old_wire = wire(&original);
    let old_key = original.domain_revisions.keys().next().unwrap();
    for expected in 2..=128 {
        assert_eq!(
            value.domain_revisions.advance_revision("attempt"),
            Some(expected)
        );
        assert!(std::sync::Arc::ptr_eq(
            old_key,
            value.domain_revisions.keys().next().unwrap()
        ));
        check(&value);
    }
    assert_eq!(wire(&original), old_wire);
    value.domain_revisions.insert("attempt".into(), u64::MAX);
    assert_eq!(value.domain_revisions.advance_revision("attempt"), None);
    assert_eq!(value.domain_revisions.get("attempt"), Some(&u64::MAX));
    assert_eq!(original.domain_revisions.get("attempt"), Some(&1));
}
#[test]
fn read_cut_map_exact_size_keeps_original_large_key_and_encoded_budget_boundaries() {
    for length in [
        0,
        127,
        16_384,
        CHECKPOINT_TARGET_BYTES - 512,
        CHECKPOINT_TARGET_BYTES,
        CHECKPOINT_TARGET_BYTES + 1,
    ] {
        let mut value = cut();
        value.domain_revisions.insert("x".repeat(length).into(), 7);
        check(&value);
    }
    let json = serde_json::json!({"canonical_foreground":null,
        "conversation_id":"conv_36524fd8-f674-7fc2-8125-06d01fee0e18","activation_id":null,"live":null,"through":0,
        "source_cut":null,"domain_revisions":{},"collection_cuts":{},"unknown":true});
    assert!(serde_json::from_value::<ViewSources>(json).is_err());
    let source = r#"{"canonical_foreground":null,"conversation_id":"conv_36524fd8-f674-7fc2-8125-06d01fee0e18","activation_id":null,"live":null,"through":0,"source_cut":null,"domain_revisions":{"z":1,"a":2,"z":3},"collection_cuts":{}}"#;
    let decoded: ViewSources = serde_json::from_str(source).unwrap();
    assert_eq!(decoded.domain_revisions.get("z"), Some(&3));
    check(&decoded);
}

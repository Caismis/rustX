//! Image accounting owner regressions. Production media preparation lives in
//! `model::media` and `ContextEngine`, shared with actual request staging.
#[cfg(test)]
mod tests {
    use crate::context::{
        engine::{ContextConfig, ContextEngine},
        tokens::{DefaultTokenEstimator, ObservedAnchor},
    };
    use crate::durable::CanonicalStore;
    use crate::durable::SqliteConversationStore;
    use crate::message::types::{MessageBlock, UserContentBlock};
    use crate::message::{
        content::ImageReference,
        types::{InboundKind, UserMessageBlock, UserSource},
    };
    use crate::model::images::{ImageRequestBudget, image_count, resolve_and_project};
    use crate::model::input::canonical_input;
    use crate::runtime::identity::{ConversationId, MessageId};
    use crate::tools::artifacts::ArtifactStore;
    use std::sync::Arc;

    fn image_engine(
        artifacts: crate::tools::artifacts::ArtifactStore,
        enabled: bool,
    ) -> ContextEngine {
        let mut engine = ContextEngine::new(
            ContextConfig {
                context_window_tokens: 100_000,
                reserve_tokens: 0,
                keep_recent_tokens: 0,
            },
            Arc::new(DefaultTokenEstimator),
        )
        .unwrap();
        engine.set_image_projection(
            artifacts,
            if enabled {
                ImageRequestBudget::default()
            } else {
                ImageRequestBudget::TEXT_ONLY
            },
        );
        engine
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        png::Encoder::new(&mut bytes, width, height)
            .write_header()
            .unwrap()
            .write_image_data(&vec![0; (width * height) as usize])
            .unwrap();
        bytes
    }
    fn image(id: crate::runtime::ArtifactId, index: usize) -> MessageBlock {
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new(format!("image-{index}")),
            content: vec![UserContentBlock::Image(ImageReference {
                artifact_id: id,
                alt: None,
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })
    }
    #[test]
    fn image_dimensions_change_fit_cost_and_sqlite_replay_is_deterministic() {
        let roots = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let mut costs = Vec::new();
        for (root, size) in roots.iter().zip([1, 2048]) {
            let conversation = ConversationId::generate();
            let artifacts = ArtifactStore::new(conversation.clone(), root.path()).unwrap();
            let id = artifacts.put_bounded(&png(size, size)).unwrap();
            let canonical = vec![image(id, 0)];
            let estimator = image_engine(artifacts.clone(), true);
            let cost = estimator.estimate_model_input(&canonical_input(&canonical).into(), "", &[]);
            let plain = image_engine(artifacts.clone(), false);
            assert!(
                cost > plain.estimate_model_input(&canonical_input(&canonical).into(), "", &[])
                    + 1000
            );
            let database = root.path().join("conversation.sqlite");
            let store = SqliteConversationStore::open(conversation.clone(), &database).unwrap();
            store.append_canonical(&canonical[0]).unwrap();
            drop(store);
            let reopened = SqliteConversationStore::open(conversation, &database).unwrap();
            assert_eq!(
                cost,
                estimator.estimate_model_input(
                    &canonical_input(&reopened.load_canonical().unwrap()).into(),
                    "",
                    &[]
                )
            );
            let mut engine = ContextEngine::new(
                ContextConfig {
                    context_window_tokens: 4096,
                    reserve_tokens: 0,
                    keep_recent_tokens: 0,
                },
                Arc::new(DefaultTokenEstimator),
            )
            .unwrap();
            engine.set_image_projection(artifacts, ImageRequestBudget::default());
            assert_eq!(
                engine.estimate_model_input(&canonical_input(&canonical).into(), "", &[]),
                cost
            );
            let projection = engine.build_projection_input(
                crate::conversation::SurfaceRevision::new(canonical.len() as u64),
                canonical_input(&canonical).into(),
                &[],
                None,
                "",
            );
            assert_eq!(projection.estimated_input.input_tokens, cost);
            assert_eq!(engine.should_compact(&projection, 1).unwrap(), size == 2048);
            assert_eq!(
                engine.fits_under_soft_limit(&projection, 1).unwrap(),
                size == 1
            );
            costs.push(cost);
        }
        assert!(costs[1] > costs[0] + 16_000);
    }

    #[test]
    fn route_projection_is_replayable_and_invalidates_changed_observed_prefix() {
        let root = tempfile::tempdir().unwrap();
        let conversation = ConversationId::generate();
        let artifacts = ArtifactStore::new(conversation.clone(), root.path()).unwrap();
        let bytes = png(1, 1);
        let canonical: Vec<_> = (0..18)
            .map(|index| image(artifacts.put_bounded(&bytes).unwrap(), index))
            .collect();
        let original = canonical.clone();
        let budget = ImageRequestBudget {
            max_images: 17,
            ..Default::default()
        };
        let read =
            |id: &crate::runtime::ArtifactId| artifacts.read_bounded(id).map_err(|e| e.to_string());
        let mut first = canonical_input(&canonical[..17]);
        let first_images = resolve_and_project(&mut first, budget, read).unwrap();
        assert_eq!(first_images.len(), 17);
        let anchor = ObservedAnchor::of_selected(
            crate::conversation::SurfaceRevision::new(17),
            &first.clone().into(),
            "",
            &[],
        );
        let mut projected = canonical_input(&canonical);
        let resolved = resolve_and_project(&mut projected, budget, read).unwrap();
        assert_eq!(resolved.len(), 17);
        let oldest = crate::runtime::ArtifactId::new("artifact_1");
        assert!(!resolved.contains_key(&oldest));
        let placeholder = serde_json::to_string(&projected[0]).unwrap();
        assert!(placeholder.contains("[image omitted from this request: image count budget]"));
        assert!(!placeholder.contains(oldest.as_str()));
        assert!(
            anchor
                .covered_prefix_model_input(&projected.clone().into(), "", &[])
                .is_none()
        );
        let mut text = canonical_input(&canonical);
        assert!(
            resolve_and_project(&mut text, ImageRequestBudget::TEXT_ONLY, |_| panic!(
                "text requests never read images"
            ))
            .unwrap()
            .is_empty()
        );
        let text_only = serde_json::to_string(&text).unwrap();
        assert!(text_only.contains("route does not support image input"));
        assert!(!text_only.contains(oldest.as_str()));
        let database = root.path().join("conversation.sqlite");
        let store = SqliteConversationStore::open(conversation.clone(), &database).unwrap();
        for message in &canonical {
            store.append_canonical(message).unwrap();
        }
        drop(store);
        let reopened = SqliteConversationStore::open(conversation, &database).unwrap();
        let mut restored = canonical_input(&reopened.load_canonical().unwrap());
        assert_eq!(
            resolve_and_project(&mut restored, budget, read).unwrap(),
            resolved
        );
        assert_eq!(restored, projected);
        assert_eq!(canonical, original);
        let mut repeated = canonical_input(&vec![canonical[0].clone(); 18]);
        let mut reads = 0;
        let bindings = resolve_and_project(&mut repeated, budget, |_| {
            reads += 1;
            Ok(bytes.clone())
        })
        .unwrap();
        assert_eq!((image_count(&repeated), bindings.len(), reads), (17, 1, 1));
        assert_eq!(first_images[&oldest].as_bytes(), bytes);
    }
    #[test]
    fn frozen_image_price_requires_no_live_artifact_read() {
        let root = tempfile::tempdir().unwrap();
        let estimator = image_engine(
            ArtifactStore::new(ConversationId::generate(), root.path()).unwrap(),
            true,
        );
        let id = crate::runtime::identity::ArtifactId::new("missing-live-artifact");
        let mut request = crate::scripted_suites::common::simple_request(
            crate::model::ModelProtocol::OpenAiChatCompletions,
            "test",
            "",
        );
        request.messages = canonical_input(&[image(id.clone(), 0)]).into();
        request.images.insert(
            id,
            crate::model::images::FrozenImage::new(png(1, 1)).unwrap(),
        );
        assert_eq!(
            estimator.estimate_model_input(&request.messages, "", &[]),
            u64::MAX
        );
        crate::model::images::take_decodes();
        let frozen = estimator.estimate_frozen_request(&request);
        assert_eq!(crate::model::images::take_decodes(), 0);
        assert!(frozen > 1_000 && frozen < u64::MAX);
    }
}

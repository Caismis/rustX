mod image_reconnect {
    use super::*;
    use crate::message::content::ImageReference;
    use crate::model::images::{FrozenImage, ResolvedImages};
    use crate::runtime_client::host::RuntimeClientHost;
    use std::sync::Arc;

    fn page_image(mut seed: u32, edge: u32) -> FrozenImage {
        let pixels = (0..edge * edge)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed.to_le_bytes()[0]
            })
            .collect::<Vec<_>>();
        let mut bytes = Vec::new();
        png::Encoder::new(&mut bytes, edge, edge)
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        FrozenImage::new(bytes).unwrap()
    }

    fn commit_with_images(
        store: &dyn ConversationStore,
        mut snapshot: RequestSnapshot,
        context: &[MessageBlock],
        image: impl Fn(&ArtifactId) -> crate::model::images::FrozenImage,
    ) -> RequestSnapshot {
        let canonical = store.projected_history().unwrap();
        snapshot.history_cut = canonical.cut;
        let canonical = canonical.messages;
        let messages = crate::model::input::assemble_model_input(
            &canonical,
            context,
            snapshot.unresolved_output_carryover.as_ref(),
            snapshot.unresolved_output_carryover_anchor.as_ref(),
        )
        .unwrap();
        let mut images = crate::model::images::ResolvedImages::new();
        for id in messages.iter().flat_map(crate::model::images::image_ids) {
            snapshot
                .invocation
                .capabilities
                .input_modalities
                .insert(crate::model::Modality::Image);
            images.insert(id.clone(), image(id));
        }
        snapshot
            .freeze_input(
                store.conversation_id(),
                &crate::model::ModelRequest {
                    prompt_fallback_authorization:
                        crate::model::types::PromptFallbackAuthorization::default(),
                    response_schema: None,
                    response_byte_limit: None,
                    continuation_source: snapshot.continuation_source.clone(),
                    images,
                    invocation: snapshot.invocation.clone(),
                    messages: messages.into(),
                    tools: snapshot.tool_definitions.clone(),
                    effective_system_prompt: snapshot.effective_system_prompt.clone(),
                    continuation: snapshot.continuation.clone(),
                },
            )
            .unwrap();
        store
            .commit_model_turn_start(
                context,
                &snapshot,
                timestamp(2 + i64::from(snapshot.identity.retry_number) * 2),
            )
            .unwrap();
        snapshot
    }

    #[test]
    fn reconnect() {
        exercise(12, 50, 8);
        exercise(12, 50, 435);
    }

    fn exercise(requests: u32, count: u32, edge: u32) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("conversation.sqlite");
        let id = ConversationId::new("conv_b05f9cb7-dcec-7fa1-8fa9-2047ae76d95f");
        let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
        let images: ResolvedImages = (1..=count)
            .map(|i| {
                (
                    ArtifactId::new(format!("art_00000000-0000-7000-8000-{i:012}")),
                    page_image(757 + i, edge),
                )
            })
            .collect();
        let content = images
            .keys()
            .map(|id| {
                UserContentBlock::Image(ImageReference {
                    artifact_id: id.clone(),
                    alt: None,
                })
            })
            .collect();
        store
            .initialize(&[MessageBlock::User(UserMessageBlock {
                id: MessageId::new("pages"),
                content,
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            })])
            .unwrap();
        start(&store);
        let identity = |retry_number| RequestIdentity {
            attempt_id: AttemptId::new("attempt-a"),
            turn: TurnId::new("1"),
            retry_number,
        };
        for retry in 0..requests {
            let request = commit_with_images(
                &store,
                prepared_request(&store, retry, None, identity(retry)),
                &[],
                |id| images[id].clone(),
            );
            if retry + 1 == requests {
                completion(&store, &request, None, None, 3 + i64::from(retry) * 2);
            } else {
                failure(&store, &request, ModelErrorKind::ContextWindowExceeded);
            }
        }
        let end = 2 + i64::from(requests) * 2;
        append(&store, E::TurnCompleted, end);
        append(
            &store,
            E::AttemptCompleted {
                attempt_id: AttemptId::new("attempt-a"),
                finish_reason: ModelFinishReason::Stop,
            },
            end + 1,
        );
        drop(store);
        let store = Arc::new(SqliteConversationStore::open(id, &path).unwrap());
        let host = RuntimeClientHost::new_durable(store.clone(), None).unwrap();
        let expected = store.presentation_frontier().unwrap();
        let checkpoint = host.checkpoint().unwrap();
        assert_eq!(checkpoint.read_cut.through, expected);
        eprintln!("IMAGE edge={edge} checkpoint=current");
    }
}

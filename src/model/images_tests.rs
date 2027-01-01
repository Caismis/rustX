use std::sync::Arc;

use rustx_model::images::*;

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let encoder = png::Encoder::new(&mut bytes, width, height);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&vec![0; width as usize * height as usize])
            .unwrap();
    }
    bytes
}

#[test]
fn managed_jpeg_is_projected_to_a_single_frozen_png_for_every_adapter() {
    use rustx_identity::ArtifactId;
    use {
        rustx_declarations::model::protocol::ModelProtocol, rustx_model::capabilities::Modality,
        rustx_model::input::ModelInputMessage,
    };
    use {
        rustx_transcript::message::content::ImageReference,
        rustx_transcript::message::types::{MessageBlock, UserContentBlock},
    };

    let mut source = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut source)
        .encode(
            &[30, 60, 90, 120, 150, 180],
            2,
            1,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    let id = ArtifactId::new("photo");
    for protocol in [
        ModelProtocol::AnthropicMessages,
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
    ] {
        let mut request = crate::scripted_suites::common::simple_request(protocol, "test", "input");
        request
            .invocation
            .capabilities
            .input_modalities
            .insert(Modality::Image);
        let ModelInputMessage::Canonical(MessageBlock::User(user)) = &mut request.messages[0]
        else {
            panic!("fixture starts with user input");
        };
        let block = UserContentBlock::Image(ImageReference {
            artifact_id: id.clone(),
            alt: None,
        });
        user.content.extend([block.clone(), block]);
        let mut reads = 0;
        let mut messages = request.messages.to_vec();
        request.images = resolve_and_project(
            &mut messages,
            request.invocation.capabilities.request_image_budget(),
            |key| {
                assert_eq!(key, &id);
                reads += 1;
                Ok(source.clone())
            },
        )
        .unwrap();
        request.messages = messages.into();
        assert_eq!(reads, 1);
        let frozen = request.images[&id].clone();
        assert_eq!(
            measure_png(&frozen).unwrap(),
            ImageMeasurement {
                width: 2,
                height: 1
            }
        );
        let prepared = rustx_host::adapter::validation::prepare_request(request, protocol).unwrap();
        assert!(prepared.input().images[&id].shares_owner(&frozen));
    }
}

#[test]
fn image_occurrences_pay_each_route_dimension_and_only_selected_bindings_survive() {
    use rustx_identity::ArtifactId;
    use {
        rustx_declarations::model::protocol::ModelProtocol, rustx_model::input::ModelInputMessage,
    };
    use {
        rustx_transcript::message::content::ImageReference,
        rustx_transcript::message::types::{MessageBlock, UserContentBlock},
    };
    let mut request = crate::scripted_suites::common::simple_request(
        ModelProtocol::OpenAiResponses,
        "test",
        "input",
    );
    let ModelInputMessage::Canonical(MessageBlock::User(user)) = &mut request.messages[0] else {
        panic!("user input")
    };
    let block = |name| {
        UserContentBlock::Image(ImageReference {
            artifact_id: ArtifactId::new(name),
            alt: None,
        })
    };
    user.content
        .extend([block("old"), block("new"), block("new")]);
    let bytes = png(17, 19);
    let encoded = bytes.len().div_ceil(3) * 4;
    let pixels = 17 * 19;
    let tokens = measure_png(&bytes).unwrap().input_tokens();
    let exact = ImageRequestBudget {
        max_images: 3,
        max_base64_bytes: 3 * encoded,
        max_pixels: 3 * pixels,
        max_tokens: 3 * tokens,
    };
    let canonical = request.messages.to_vec();
    let mut full = canonical.clone();
    let all = resolve_and_project(&mut full, exact, |_| Ok(bytes.clone())).unwrap();
    assert_eq!(full, canonical);
    assert_eq!(all.len(), 2);
    exact.validate(&full, &all).unwrap();
    for (budget, reason) in [
        (
            ImageRequestBudget {
                max_images: 2,
                ..exact
            },
            "image count budget",
        ),
        (
            ImageRequestBudget {
                max_base64_bytes: 3 * encoded - 1,
                ..exact
            },
            "image base64 byte budget",
        ),
        (
            ImageRequestBudget {
                max_pixels: 3 * pixels - 1,
                ..exact
            },
            "image pixel budget",
        ),
        (
            ImageRequestBudget {
                max_tokens: 3 * tokens - 1,
                ..exact
            },
            "image token budget",
        ),
    ] {
        assert!(budget.validate(&full, &all).unwrap_err().contains(reason));
        let mut input = canonical.clone();
        let selected = resolve_and_project(&mut input, budget, |_| Ok(bytes.clone())).unwrap();
        assert_eq!(image_count(&input), 2);
        assert_eq!(selected.len(), 1);
        assert!(selected.contains_key(&ArtifactId::new("new")));
        let rendered = serde_json::to_string(&input).unwrap();
        assert!(
            !rendered.contains("old")
                && rendered.contains("image omitted from this request")
                && rendered.contains(reason)
        );
        budget.validate(&input, &selected).unwrap();
        assert!(budget.validate(&input, &all).is_err());
    }
}

#[test]
fn managed_snapshot_survives_source_deletion_and_text_projection_keeps_correlation() {
    use rustx_identity::*;
    use rustx_transcript::tools::types::*;
    use {rustx_transcript::message::content::ImageReference, rustx_transcript::message::types::*};
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let bytes = png(1, 1);
    std::fs::write(&source, &bytes).unwrap();
    let store = crate::tools::artifacts::ArtifactStore::new(
        ConversationId::new("conv_01900000-0000-7000-8000-000000000001"),
        dir.path().join("artifacts"),
    )
    .unwrap();
    let id = store.put_bounded(&bytes).unwrap();
    std::fs::remove_file(source).unwrap();
    let mut result = ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Success,
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    };
    result
        .content
        .push(ToolResultContent::Image(ImageReference {
            artifact_id: id.clone(),
            alt: None,
        }));
    let mut messages = vec![rustx_model::input::ModelInputMessage::canonical(
        MessageBlock::Tool(ToolMessageBlock {
            occurrence: ToolCallOccurrenceRef::new(
                MessageId::new("assistant"),
                ContentBlockIndex::new(0),
            ),
            id: MessageId::new("result"),
            tool_call_id: ToolCallId::new("call"),
            tool_id: ToolId::new("tool-read-image"),
            result: result.into(),
        }),
    )];
    let canonical = messages.clone();
    let summary = crate::context::summarizer::SummaryRequest {
        retired: canonical.clone(),
        ..Default::default()
    }
    .model_input();
    let rustx_model::projected::ModelMessageView::User(content) = summary.messages[0].view() else {
        panic!("summary input")
    };
    assert!(
        content
            .iter()
            .all(|block| matches!(block, UserContentBlock::Text(_)))
    );
    let text = serde_json::to_string(&summary.messages).unwrap();
    assert!(text.contains("[#1 Tool result call (success)]"));
    assert!(text.contains("[image]"));
    assert!(!text.contains(id.as_str()));
    let resolved = resolve_and_project(&mut messages, ImageRequestBudget::default(), |id| {
        store.read_bounded(id).map_err(|error| error.to_string())
    })
    .unwrap();
    assert_eq!(resolved[&id].as_bytes(), bytes);
    let [rustx_model::input::ModelInputMessage::Canonical(MessageBlock::Tool(kept))] =
        messages.as_slice()
    else {
        panic!("one canonical tool result");
    };
    let [rustx_model::input::ModelInputMessage::Canonical(MessageBlock::Tool(original))] =
        canonical.as_slice()
    else {
        panic!("one canonical tool result");
    };
    assert!(Arc::ptr_eq(&kept.result, &original.result));
    omit_images(&mut messages);
    let rustx_model::input::ModelInputMessage::Canonical(MessageBlock::Tool(projected)) =
        &messages[0]
    else {
        panic!()
    };
    assert_eq!(projected.tool_call_id.as_str(), "call");
    assert!(
        projected
            .result
            .model_facing_projection()
            .as_text()
            .contains("image omitted from this request")
    );
    assert!(
        matches!(&canonical[0], rustx_model::input::ModelInputMessage::Canonical(MessageBlock::Tool(tool)) if matches!(tool.result.content[0], ToolResultContent::Image(_)))
    );
}

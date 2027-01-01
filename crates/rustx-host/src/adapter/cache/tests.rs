mod measurement;

use std::sync::Arc;

use rustx_identity::{MessageId, ToolCallId, ToolId};
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, MessageBlock,
    ToolCallOccurrenceRef, ToolMessageBlock,
};
use rustx_transcript::tools::types::{ModelToolDefinition, ToolCall};
use {
    rustx_declarations::model::protocol::ModelProtocol, rustx_model::input::ModelInputMessage,
    rustx_model::types::ModelRequest,
};

pub(crate) fn request() -> ModelRequest {
    let mut request = rustx_session::sqlite::test_support::simple_request(
        ModelProtocol::OpenAiChatCompletions,
        "fixture",
        "turn growth",
    );
    request.messages.clear();
    request.tools.push(ModelToolDefinition {
        id: ToolId::new("read"),
        name: "read".into(),
        description: "description".repeat(32),
        input_schema: serde_json::json!({"type":"object","properties":{"path":{"type":"string"}}})
            .into(),
    });
    request
}

pub(crate) fn append(request: &mut ModelRequest, turn: usize, tool: bool, repeated: bool) {
    let user = rustx_session::sqlite::test_support::simple_request(
        ModelProtocol::OpenAiChatCompletions,
        "fixture",
        "turn growth",
    )
    .messages[0]
        .clone();
    request.messages.push(user);
    if tool {
        let assistant = MessageId::new(format!("call-{turn:08}"));
        let id = ToolCallId::new(if repeated {
            "repeat".into()
        } else {
            format!("read-{turn:08}")
        });
        request.messages.push(
            MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: assistant.clone(),
                content: vec![AssistantContentBlock::ToolCall(ToolCall {
                    id: id.clone(),
                    tool_id: ToolId::new("read"),
                    name: "read".into(),
                    arguments: serde_json::json!({"path":"fixture.txt"}),
                    arguments_error: None,
                })],
            })
            .into(),
        );
        request.messages.push(
            MessageBlock::Tool(ToolMessageBlock {
                id: MessageId::new(format!("result-{turn:08}")),
                tool_call_id: id,
                tool_id: ToolId::new("read"),
                occurrence: ToolCallOccurrenceRef::new(assistant, ContentBlockIndex::new(0)),
                result: rustx_session::sqlite::test_support::success_result("fixed tool result")
                    .into(),
            })
            .into(),
        );
    }
    request.messages.push(
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new(format!("reply-{turn:08}")),
            content: vec![AssistantContentBlock::Text(
                rustx_transcript::message::content::TextBlock { text: "ok".into() },
            )],
        })
        .into(),
    );
}

pub(crate) fn prepared(request: &ModelRequest) -> Vec<u8> {
    super::super::validation::prepare_request(request.clone(), request.protocol())
        .unwrap()
        .body
        .to_vec()
}
pub(crate) fn oracle(request: &ModelRequest) -> Vec<u8> {
    let tools = super::super::validation::validate_request(request, request.protocol()).unwrap();
    match request.protocol() {
        ModelProtocol::OpenAiChatCompletions => serde_json::to_vec(
            &super::super::openai::chat_completions::uncached_request(request).unwrap(),
        )
        .unwrap(),
        ModelProtocol::OpenAiResponses => serde_json::to_vec(
            &super::super::openai::responses::uncached_request(
                request,
                &tools,
                request.invocation.compat.responses_storage,
            )
            .unwrap(),
        )
        .unwrap(),
        ModelProtocol::AnthropicMessages => serde_json::to_vec(
            &super::super::anthropic::mapping::uncached_request(request, &tools).unwrap(),
        )
        .unwrap(),
    }
}

#[test]
fn provider_requests_separate_runtime_archive_from_identical_child_text() {
    use rustx_transcript::message::types::{
        InboundKind, UserContentBlock, UserMessageBlock, UserSource,
    };
    for protocol in [
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
        ModelProtocol::AnthropicMessages,
    ] {
        let mut request =
            rustx_session::sqlite::test_support::simple_request(protocol, "fixture", "test");
        let text = rustx_transcript::message::content::TextBlock {
            text: "same wording".into(),
        };
        request.messages.clear();
        request.messages.push(
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("child-report"),
                source: UserSource::Agent {
                    agent_id: rustx_identity::AgentId::new("child"),
                },
                content: vec![
                    UserContentBlock::Text(text.clone()),
                    UserContentBlock::RuntimeArchive(text),
                ],
                timestamp: None,
                kind: InboundKind::Message,
            })
            .into(),
        );
        let body = prepared(&request);
        assert_eq!(body, oracle(&request));
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let messages = payload.get("messages").unwrap_or(&payload["input"]);
        let parts = &messages.as_array().unwrap().last().unwrap()["content"];
        assert_eq!(parts[0]["text"], "same wording");
        assert_eq!(
            parts[1]["text"],
            "[Runtime archive instructions]\nsame wording"
        );
    }
}

#[test]
fn admission_counts_input_images_and_checks_assistant_modality() {
    use rustx_model::capabilities::Modality;
    use rustx_transcript::message::types::UserContentBlock;
    use rustx_transcript::tools::types::ToolResultContent;

    let mut cache = super::RequestCache::default();
    let mut request = request();
    append(&mut request, 0, false, false);
    let image = rustx_transcript::message::content::ImageReference {
        artifact_id: rustx_identity::ArtifactId::new("photo"),
        alt: None,
    };
    let ModelInputMessage::Canonical(MessageBlock::Assistant(assistant)) = &mut request.messages[1]
    else {
        unreachable!()
    };
    assistant
        .content
        .push(AssistantContentBlock::Image(image.clone()));
    let (modalities, images) = cache.admission(&request.messages);
    assert!(modalities.contains(&Modality::Image));
    assert_eq!(images, 0);

    let start = request.messages.len();
    append(&mut request, 1, true, false);
    let ModelInputMessage::Canonical(MessageBlock::User(user)) = &mut request.messages[start]
    else {
        unreachable!()
    };
    user.content.extend([
        UserContentBlock::Image(image.clone()),
        UserContentBlock::Image(image.clone()),
    ]);
    let ModelInputMessage::Canonical(MessageBlock::Tool(tool)) = &mut request.messages[start + 2]
    else {
        unreachable!()
    };
    Arc::make_mut(&mut tool.result)
        .content
        .push(ToolResultContent::Image(image));
    assert_eq!(rustx_model::images::image_count(request.messages.iter()), 3);
    for _ in 0..2 {
        assert_eq!(cache.admission(&request.messages), (modalities.clone(), 3));
    }
}

#[test]
fn chat_tool_media_cache_tracks_relabeling_and_wire_budget() {
    let mut request = request();
    append(&mut request, 0, true, true);
    let image = rustx_transcript::message::content::ImageReference {
        artifact_id: rustx_identity::ArtifactId::new("tool-image"),
        alt: None,
    };
    let mut bytes = Vec::new();
    png::Encoder::new(&mut bytes, 1, 1)
        .write_header()
        .unwrap()
        .write_image_data(&[128])
        .unwrap();
    request.images.insert(
        image.artifact_id.clone(),
        rustx_model::images::FrozenImage::new(bytes).unwrap(),
    );
    request
        .invocation
        .capabilities
        .input_modalities
        .insert(rustx_model::capabilities::Modality::Image);
    let ModelInputMessage::Canonical(MessageBlock::Tool(tool)) = &mut request.messages[2] else {
        unreachable!()
    };
    Arc::make_mut(&mut tool.result).content.push(
        rustx_transcript::tools::types::ToolResultContent::Image(image),
    );
    let first = prepared(&request);
    assert_eq!(first, oracle(&request));
    super::take_work();
    assert_eq!(prepared(&request), first);
    assert_eq!(super::take_work().encoded_items, 0);

    append(&mut request, 1, true, true);
    let body = prepared(&request);
    assert_eq!(body, oracle(&request));
    let wire: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let messages = wire["messages"].as_array().unwrap();
    let tool_index = messages.iter().position(|m| m["role"] == "tool").unwrap();
    let id = messages[tool_index]["tool_call_id"].as_str().unwrap();
    assert!(
        messages[tool_index + 1]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(id)
    );
    let error = super::super::validation::prepare_request_with_limit(
        request.clone(),
        request.protocol(),
        Some(body.len() - 1),
    )
    .err()
    .unwrap();
    assert_eq!(
        error.kind,
        rustx_model::error::ModelErrorKind::ContextWindowExceeded
    );
    assert_eq!(prepared(&request), body);
}

#[test]
fn incremental_preparation_encodes_only_delta_at_8_64_512_1024_turns() {
    for protocol in [
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
        ModelProtocol::AnthropicMessages,
    ] {
        for tool in [false, true] {
            for repeated in [false, true] {
                let mut sizes = Vec::new();
                for history in [8, 64, 512, 1024] {
                    let mut request = request();
                    request.invocation.protocol = protocol;
                    for turn in 0..history {
                        append(&mut request, turn, tool, repeated);
                    }
                    assert_eq!(prepared(&request), oracle(&request));
                    append(&mut request, history, tool, repeated);
                    super::take_work();
                    let body = prepared(&request);
                    let work = super::take_work();
                    assert_eq!(body, oracle(&request));
                    let delta = if tool { 4 } else { 2 };
                    assert_eq!(work.admission_items, delta);
                    assert_eq!(work.correlation_items, delta);
                    assert_eq!(
                        work.encoded_items,
                        delta + if tool && repeated { 2 } else { 0 }
                    );
                    assert_eq!(work.catalog_bytes, 0);
                    assert!(work.encoded_bytes < 2048, "{work:?}");
                    sizes.push(work.encoded_bytes);
                    println!(
                        "protocol={protocol:?} history={history} tool={tool} repeated={repeated} {work:?}"
                    );
                }
                if protocol != ModelProtocol::OpenAiResponses && (!tool || !repeated) {
                    assert!(sizes.windows(2).all(|pair| pair[0] == pair[1]));
                }
                assert!(sizes.iter().max().unwrap() - sizes.iter().min().unwrap() < 32);
            }
        }
    }
}

#[test]
fn old_cuts_edits_and_signed_zero_never_reuse_stale_wire() {
    let mut request = request();
    append(&mut request, 0, true, false);
    if let ModelInputMessage::Canonical(MessageBlock::Assistant(message)) = &mut request.messages[1]
        && let AssistantContentBlock::ToolCall(call) = &mut message.content[0]
    {
        call.arguments = serde_json::from_str("{\"x\":-0.0}").unwrap();
    }
    let old = request.clone();
    let old_body = prepared(&old);
    if let ModelInputMessage::Canonical(MessageBlock::Assistant(message)) = &mut request.messages[1]
        && let AssistantContentBlock::ToolCall(call) = &mut message.content[0]
    {
        call.arguments = serde_json::from_str("{\"x\":0.0}").unwrap();
    }
    let body = prepared(&request);
    assert_ne!(old_body, body);
    assert_eq!(body, oracle(&request));
    append(&mut request, 1, true, false);
    assert_eq!(prepared(&request), oracle(&request));
    assert_eq!(prepared(&old), old_body);
    assert_eq!(prepared(&request), oracle(&request));
    request.messages.insert(1, request.messages[0].clone());
    assert_eq!(prepared(&request), oracle(&request));
}

#[test]
fn tool_schema_owner_capabilities_and_cache_lifetime_are_checked() {
    let mut request = request();
    append(&mut request, 0, false, false);
    request.tools[0].input_schema = Arc::new(serde_json::from_str("{\"default\":-0.0}").unwrap());
    let old = prepared(&request);
    request.tools[0].input_schema = Arc::new(serde_json::from_str("{\"default\":0.0}").unwrap());
    assert_ne!(old, prepared(&request));
    assert_eq!(prepared(&request), oracle(&request));
    request.invocation.capabilities.input_modalities.clear();
    assert!(
        super::super::validation::prepare_request(request.clone(), request.protocol()).is_err()
    );
    let frozen = request
        .messages
        .freeze(&rustx_identity::ConversationId::generate());
    let cache = Arc::downgrade(request.messages.preparation());
    drop(request);
    assert!(
        cache.upgrade().is_none(),
        "prefix certificates must not form an ownership cycle"
    );
    assert!(
        !frozen.is_empty(),
        "frozen facts survive without a transport cache owner"
    );
}

#[test]
fn semantic_prefix_hashing_never_rehashes_old_owners() {
    for history in [8, 64, 512, 1024] {
        let mut request = request();
        for turn in 0..history {
            append(&mut request, turn, false, false);
        }
        let _ = request.messages.semantic_fingerprint();
        rustx_model::selected_input::take_hash_work();
        let _ = request.messages.semantic_fingerprint();
        let repeat = rustx_model::selected_input::take_hash_work();
        assert_eq!(repeat.1, 0, "history={history}, repeat={repeat:?}");
        append(&mut request, history, false, false);
        rustx_model::selected_input::take_hash_work();
        let actual = request.messages.semantic_fingerprint();
        let work = rustx_model::selected_input::take_hash_work();
        assert_eq!(
            actual,
            rustx_model::types::semantic_messages_fingerprint(&request.messages)
        );
        assert!(work.1 < 512, "history={history}, {work:?}");
        println!("semantic history={history} hashed_bytes={}", work.1);
        request.messages.insert(1, request.messages[0].clone());
        let changed = request.messages.semantic_fingerprint();
        assert_eq!(
            changed,
            rustx_model::types::semantic_messages_fingerprint(&request.messages)
        );
    }
}

#[test]
fn responses_new_native_ids_relabel_only_the_conflicting_old_message() {
    use rustx_transcript::message::types::ReasoningBlock;
    use rustx_transcript::runtime::continuation::{
        OpenAiResponsesContinuation, ProviderContinuationState,
    };
    let mut request = request();
    request.invocation.protocol = ModelProtocol::OpenAiResponses;
    append(&mut request, 0, false, false);
    prepared(&request);
    request.messages.push(MessageBlock::Assistant(AssistantMessageBlock {aborted: false,id:MessageId::new("native"),content:vec![AssistantContentBlock::Reasoning(ReasoningBlock {origin:request.invocation.replay_origin(),text:None,provider_state:Some(ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless {items:vec![serde_json::json!({"type":"reasoning","id":"msg_rustx_1","encrypted_content":"opaque"})].into()}))})]}).into());
    super::take_work();
    let body = prepared(&request);
    let work = super::take_work();
    assert_eq!(work.encoded_items, 2);
    assert_eq!(body, oracle(&request));
    assert!(String::from_utf8(body).unwrap().contains("msg_rustx_1_1"));
}

#[test]
fn anthropic_tool_groups_span_requests_and_empty_assistants_end_groups() {
    let mut request = request();
    request.invocation.protocol = ModelProtocol::AnthropicMessages;
    append(&mut request, 0, true, false);
    let result = request.messages[2].clone();
    request.messages = request.messages.range(0..3);
    prepared(&request);
    request.messages.push(result.clone());
    super::take_work();
    let body = prepared(&request);
    let work = super::take_work();
    assert_eq!(work.encoded_items, 1);
    assert_eq!(body, oracle(&request));
    request.messages.push(
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("empty"),
            content: vec![],
        })
        .into(),
    );
    request.messages.push(result);
    assert_eq!(prepared(&request), oracle(&request));
    let body: serde_json::Value = serde_json::from_slice(&prepared(&request)).unwrap();
    assert_eq!(body["messages"].as_array().unwrap().len(), 4);
}

#[test]
fn rejected_byte_budget_never_encodes_an_oversized_fragment() {
    for protocol in [
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
        ModelProtocol::AnthropicMessages,
    ] {
        let mut request = request();
        request.invocation.protocol = protocol;
        request.tools.clear();
        request.messages = rustx_session::sqlite::test_support::simple_request(
            protocol,
            "fixture",
            &"x".repeat(1024 * 1024),
        )
        .messages;
        super::take_work();
        let error = super::super::validation::prepare_request_with_limit(
            request.clone(),
            protocol,
            Some(1024),
        )
        .err()
        .unwrap();
        assert_eq!(
            error.kind,
            rustx_model::error::ModelErrorKind::ContextWindowExceeded
        );
        let work = super::take_work();
        assert!(work.encoded_bytes <= 1024);
        assert_eq!(prepared(&request), oracle(&request));
    }
}

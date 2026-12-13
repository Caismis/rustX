//! Deterministic capability-boundary tests: canonical content that a
//! protocol cannot represent is rejected before any provider request, and
//! full message histories translate without changing canonical roles.

use crate::common::{describe_events, simple_request, sse_fixture};
use rustx::message::content::{ImageReference, TextBlock};
use rustx::message::types::{
    AssistantContentBlock, AssistantMessageBlock, InboundKind, MessageBlock, ToolMessageBlock,
    UserContentBlock, UserMessageBlock, UserSource,
};
use rustx::model::{
    AnthropicAdapterConfig, AnthropicMessagesAdapter, ChatReasoningReplay, ModelAdapter,
    ModelErrorKind, ModelEvent, ModelInputMessage, ModelProtocol, ModelRequest,
    OpenAiAdapterConfig, OpenAiChatCompletionsAdapter, OpenAiResponsesAdapter,
};
use rustx::runtime::identity::MessageId;
use rustx::runtime::identity::{ArtifactId, ToolCallId, ToolId};
use rustx::tools::types::{ToolExecutionResult, ToolExecutionStatus, ToolResultContent};

async fn unsupported_rejected(
    adapter: &dyn ModelAdapter,
    request: ModelRequest,
    server: &crate::common::FixtureServer,
) {
    let events = crate::common::collect_events(adapter, request).await;
    assert_eq!(
        events.len(),
        1,
        "rejected before the network: {}",
        describe_events(&events)
    );
    let ModelEvent::Failed { error } = &events[0] else {
        panic!("expected Failed");
    };
    assert_eq!(error.kind, ModelErrorKind::Unsupported);
    assert_eq!(server.attempt_count(), 0, "no provider request was made");
}

fn image_user_request(protocol: ModelProtocol, model: &str) -> ModelRequest {
    let mut request = simple_request(protocol, model, "what is this?");
    request.messages[0] = ModelInputMessage::Canonical(MessageBlock::User(UserMessageBlock {
        id: rustx::runtime::identity::MessageId::new("msg-img"),
        content: vec![UserContentBlock::Image(ImageReference {
            artifact_id: ArtifactId::new("artifact-img-1"),
            alt: None,
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    }));
    request
}

fn history_request(protocol: ModelProtocol, model: &str) -> ModelRequest {
    let mut request = simple_request(protocol, model, "Now continue");
    request.messages = vec![
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new("msg-u1"),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "List the directory".to_owned(),
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        }),
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("msg-a1"),
            content: vec![
                AssistantContentBlock::Text(TextBlock {
                    text: "Sure.".to_owned(),
                }),
                AssistantContentBlock::ToolCall(rustx::tools::types::ToolCall {
                    id: ToolCallId::new("call_1"),
                    tool_id: ToolId::new("tool-list"),
                    name: "list_directory".to_owned(),
                    arguments: serde_json::json!({"path": "."}),
                    arguments_error: None,
                }),
            ],
        }),
        MessageBlock::Tool(ToolMessageBlock {
            occurrence: rustx::message::types::ToolCallOccurrenceRef::new(
                rustx::runtime::identity::MessageId::new("msg-a1"),
                rustx::message::types::ContentBlockIndex::new(1),
            ),
            id: MessageId::new("msg-t1"),
            tool_call_id: ToolCallId::new("call_1"),
            tool_id: ToolId::new("tool-list"),
            result: ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: vec![ToolResultContent::Text(TextBlock {
                    text: "[\"a.txt\"]".to_owned(),
                })],
                duration_ms: 1,
                exit_code: Some(0),
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        }),
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new("msg-u2"),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "Now continue".to_owned(),
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        }),
    ]
    .into_iter()
    .map(ModelInputMessage::Canonical)
    .collect();
    "Be concise.".clone_into(&mut request.effective_system_prompt);
    request.tools = vec![crate::common::model_tool("list_directory", "tool-list")];
    request
}

/// A user image reference cannot be represented without artifact resolution;
/// all three protocols reject it before the network.
#[tokio::test]
async fn image_references_are_unsupported() {
    let chat_server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let responses_server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let anthropic_server =
        crate::common::FixtureServer::start(|_attempt, _head| sse_fixture("anthropic", "text.sse"))
            .await;
    let cases: Vec<(
        &str,
        Box<dyn ModelAdapter>,
        ModelRequest,
        &crate::common::FixtureServer,
    )> = vec![
        (
            "openai_chat",
            Box::new(OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new(
                "k",
                chat_server.url("/v1"),
            ))),
            image_user_request(ModelProtocol::OpenAiChatCompletions, "gpt-test"),
            &chat_server,
        ),
        (
            "openai_responses",
            Box::new(OpenAiResponsesAdapter::new(OpenAiAdapterConfig::new(
                "k",
                responses_server.url("/v1"),
            ))),
            image_user_request(ModelProtocol::OpenAiResponses, "gpt-test"),
            &responses_server,
        ),
        (
            "anthropic",
            Box::new(AnthropicMessagesAdapter::new(AnthropicAdapterConfig::new(
                "k",
                anthropic_server.url(""),
            ))),
            image_user_request(ModelProtocol::AnthropicMessages, "claude-test"),
            &anthropic_server,
        ),
    ];
    for (name, adapter, request, server) in cases {
        unsupported_rejected(&*adapter, request, server).await;
        eprintln!("{name}: image references rejected as Unsupported");
    }
}

/// Chat Completions replays previous reasoning through vLLM's dedicated
/// assistant-message field instead of flattening it into visible text.
#[tokio::test]
async fn chat_replays_previous_reasoning() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let mut request = history_request(ModelProtocol::OpenAiChatCompletions, "gpt-test");
    request.invocation.compat.chat_reasoning_replay = Some(ChatReasoningReplay::Reasoning);
    request.messages.insert(
        2,
        ModelInputMessage::Canonical(MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("msg-r"),
            content: vec![AssistantContentBlock::Reasoning(
                rustx::message::types::ReasoningBlock {
                    origin: request.invocation.replay_origin(),
                    text: Some("Think.".to_owned()),
                    provider_state: None,
                },
            )],
        })),
    );
    let adapter =
        OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1")));
    let events = crate::common::collect_events(&adapter, request).await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let reasoning_message = body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["reasoning"] == "Think.")
        .expect("assistant reasoning is replayed");
    assert_eq!(reasoning_message["role"], "assistant");
    assert_eq!(
        reasoning_message["content"], "",
        "reasoning is not flattened into visible assistant content"
    );
}

/// Default replay uses `reasoning_content`; optional overrides still select
/// a different dialect or omission.
#[tokio::test]
async fn chat_reasoning_replay_defaults_and_overrides_reach_the_wire() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let adapter =
        OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1")));
    for (attempt, (dialect, field)) in [
        (None, Some("reasoning_content")),
        (Some(ChatReasoningReplay::Reasoning), Some("reasoning")),
        (
            Some(ChatReasoningReplay::ReasoningContent),
            Some("reasoning_content"),
        ),
        (Some(ChatReasoningReplay::Omit), None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut request = history_request(ModelProtocol::OpenAiChatCompletions, "gpt-test");
        request.invocation.compat.chat_reasoning_replay = dialect;
        let assistant_index = request
            .messages
            .iter()
            .position(|message| {
                matches!(
                    message,
                    ModelInputMessage::Canonical(MessageBlock::Assistant(_))
                )
            })
            .expect("assistant history");
        request.messages.insert(
            assistant_index,
            ModelInputMessage::Canonical(MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: MessageId::new(format!("msg-r-{attempt}")),
                content: vec![AssistantContentBlock::Reasoning(
                    rustx::message::types::ReasoningBlock {
                        origin: request.invocation.replay_origin(),
                        text: Some("Think.".to_owned()),
                        provider_state: None,
                    },
                )],
            })),
        );
        let events = crate::common::collect_events(&adapter, request).await;
        assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
        let body: serde_json::Value =
            serde_json::from_str(&server.request_body(attempt)).expect("request body is JSON");
        let reasoning_message = body["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .find(|message| message["role"] == "assistant")
            .expect("assistant message");
        if let Some(field) = field {
            assert_eq!(reasoning_message[field], "Think.");
        } else {
            assert!(reasoning_message.get("reasoning").is_none());
            assert!(reasoning_message.get("reasoning_content").is_none());
        }
    }
}

/// Omission is decided while translating canonical content, so an
/// unexposed reasoning block does not need a fabricated text value or
/// provider-state conversion.
#[tokio::test]
async fn chat_omit_ignores_unavailable_reasoning() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let mut request = history_request(ModelProtocol::OpenAiChatCompletions, "gpt-test");
    request.invocation.compat.chat_reasoning_replay = Some(ChatReasoningReplay::Omit);
    request.messages.insert(
        2,
        ModelInputMessage::Canonical(MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("msg-r-omit-unavailable"),
            content: vec![
                AssistantContentBlock::Reasoning(rustx::message::types::ReasoningBlock {
                    origin: request.invocation.replay_origin(),
                    text: None,
                    provider_state: Some(
                        rustx::runtime::continuation::ProviderContinuationState::Anthropic(
                            rustx::runtime::continuation::AnthropicContinuation {
                                opaque: serde_json::json!({"signature": "opaque"}).into(),
                            },
                        ),
                    ),
                }),
                AssistantContentBlock::Text(TextBlock {
                    text: "Visible answer.".to_owned(),
                }),
            ],
        })),
    );

    let events = crate::common::collect_events(
        &OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1"))),
        request,
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));

    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let message = body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["content"] == "Visible answer.")
        .expect("visible assistant content is preserved");
    assert!(message.get("reasoning").is_none());
    assert!(message.get("reasoning_content").is_none());
}

/// Omission ignores every historical reasoning block, even when one
/// assistant message contains more than the Chat dialect can represent.
#[tokio::test]
async fn chat_omit_ignores_multiple_reasoning_blocks() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let mut request = history_request(ModelProtocol::OpenAiChatCompletions, "gpt-test");
    request.invocation.compat.chat_reasoning_replay = Some(ChatReasoningReplay::Omit);
    request.messages.insert(
        2,
        ModelInputMessage::Canonical(MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("msg-r-omit-multiple"),
            content: vec![
                AssistantContentBlock::Reasoning(rustx::message::types::ReasoningBlock {
                    origin: request.invocation.replay_origin(),
                    text: Some("first".to_owned()),
                    provider_state: None,
                }),
                AssistantContentBlock::Reasoning(rustx::message::types::ReasoningBlock {
                    origin: request.invocation.replay_origin(),
                    text: None,
                    provider_state: None,
                }),
                AssistantContentBlock::Text(TextBlock {
                    text: "Keep this text.".to_owned(),
                }),
                AssistantContentBlock::ToolCall(rustx::tools::types::ToolCall {
                    id: ToolCallId::new("call-omit"),
                    tool_id: ToolId::new("tool-list"),
                    name: "list_directory".to_owned(),
                    arguments: serde_json::json!({"path": "."}),
                    arguments_error: None,
                }),
            ],
        })),
    );

    let events = crate::common::collect_events(
        &OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1"))),
        request,
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));

    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let message = body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["content"] == "Keep this text.")
        .expect("visible assistant content is preserved");
    assert!(message.get("reasoning").is_none());
    assert!(message.get("reasoning_content").is_none());
    assert_eq!(message["tool_calls"][0]["id"], "call-omit");
}

/// Plaintext thinking is concatenated in canonical order. Opaque/redacted
/// blocks from another protocol have no Chat extension text to replay.
#[tokio::test]
async fn chat_replay_concatenates_plaintext_and_skips_opaque_blocks() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let adapter =
        OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1")));
    for (attempt, (dialect, field)) in [
        (None, "reasoning_content"),
        (Some(ChatReasoningReplay::Reasoning), "reasoning"),
        (
            Some(ChatReasoningReplay::ReasoningContent),
            "reasoning_content",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut request = history_request(ModelProtocol::OpenAiChatCompletions, "gpt-test");
        request.invocation.compat.chat_reasoning_replay = dialect;
        request.messages.insert(
            2,
            ModelInputMessage::Canonical(MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: MessageId::new(format!("msg-r-multiple-{attempt}")),
                content: [Some("first"), None, Some(""), Some("second")]
                    .into_iter()
                    .map(|text| {
                        AssistantContentBlock::Reasoning(rustx::message::types::ReasoningBlock {
                            origin: request.invocation.replay_origin(),
                            text: text.map(str::to_owned),
                            provider_state: None,
                        })
                    })
                    .collect(),
            })),
        );
        let events = crate::common::collect_events(&adapter, request).await;
        assert!(
            matches!(events.last(), Some(ModelEvent::Completed { .. })),
            "{}",
            describe_events(&events)
        );
        let body: serde_json::Value = serde_json::from_str(&server.request_body(attempt)).unwrap();
        let messages = body["messages"].as_array().unwrap();
        let reasoning = messages
            .iter()
            .find(|message| message.get(field).is_some())
            .unwrap();
        assert_eq!(reasoning[field], "firstsecond");
        assert_eq!(reasoning["content"], "");
    }
}

/// Chat Completions prepends the effective System authority and translates a
/// full canonical history (User, Assistant with tool calls, Tool, User) into
/// provider messages without changing any conversational role.
#[tokio::test]
async fn chat_translates_full_history_roles() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let adapter =
        OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1")));
    let events = crate::common::collect_events(
        &adapter,
        history_request(ModelProtocol::OpenAiChatCompletions, "gpt-test"),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    assert!(!server.request_body(0).contains("assistant_message_id"));
    assert!(!server.request_body(0).contains("occurrence"));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let messages = body["messages"].as_array().expect("messages");
    let roles: Vec<&str> = messages
        .iter()
        .map(|message| message["role"].as_str().expect("role"))
        .collect();
    assert_eq!(
        roles,
        vec!["system", "user", "assistant", "tool", "user"],
        "effective System authority precedes the three canonical conversational roles"
    );
    let assistant = &messages[2];
    assert_eq!(
        assistant["tool_calls"][0]["function"]["name"],
        "list_directory"
    );
    assert_eq!(
        assistant["tool_calls"][0]["id"], "call_1",
        "provider call id remains the ToolCallId"
    );
    let tool_message = &messages[3];
    assert_eq!(tool_message["tool_call_id"], "call_1");
    assert_eq!(tool_message["content"], "[\"a.txt\"]");
}

/// Responses translates the same full history into input items.
#[tokio::test]
async fn responses_translates_full_history() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let adapter = OpenAiResponsesAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1")));
    let events = crate::common::collect_events(
        &adapter,
        history_request(ModelProtocol::OpenAiResponses, "gpt-test"),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    assert!(!server.request_body(0).contains("assistant_message_id"));
    assert!(!server.request_body(0).contains("occurrence"));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    assert!(
        body["instructions"].as_str().is_some(),
        "system becomes instructions"
    );
    let input = body["input"].as_array().expect("input items");
    let item_types: Vec<&str> = input
        .iter()
        .map(|item| item["type"].as_str().expect("type"))
        .collect();
    assert_eq!(
        item_types,
        vec![
            "message",
            "message",
            "function_call",
            "function_call_output",
            "message"
        ],
        "canonical roles map to Responses input item types"
    );
    assert_eq!(input[0]["role"], "user");
    assert_eq!(input[1]["role"], "assistant");
    assert_eq!(input[2]["name"], "list_directory");
    assert_eq!(input[2]["call_id"], "call_1");
    assert_eq!(input[3]["call_id"], "call_1");
}

/// Anthropic translates the full history into user/assistant messages, with
/// consecutive tool results merged into one user message.
#[tokio::test]
async fn anthropic_translates_full_history() {
    let server =
        crate::common::FixtureServer::start(|_attempt, _head| sse_fixture("anthropic", "text.sse"))
            .await;
    let adapter = AnthropicMessagesAdapter::new(AnthropicAdapterConfig::new("k", server.url("")));
    let events = crate::common::collect_events(
        &adapter,
        history_request(ModelProtocol::AnthropicMessages, "claude-test"),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    assert!(!server.request_body(0).contains("assistant_message_id"));
    assert!(!server.request_body(0).contains("occurrence"));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    assert_eq!(body["system"][0]["text"], "Be concise.");
    let messages = body["messages"].as_array().expect("messages");
    let roles: Vec<&str> = messages
        .iter()
        .map(|message| message["role"].as_str().expect("role"))
        .collect();
    assert_eq!(roles, vec!["user", "assistant", "user", "user"]);
    let assistant = &messages[1];
    assert_eq!(assistant["content"][0]["type"], "text");
    assert_eq!(assistant["content"][1]["type"], "tool_use");
    assert_eq!(assistant["content"][1]["id"], "call_1");
    assert_eq!(assistant["content"][1]["name"], "list_directory");
    let tool_result_user = &messages[2];
    assert_eq!(tool_result_user["content"][0]["type"], "tool_result");
    assert_eq!(tool_result_user["content"][0]["tool_use_id"], "call_1");
}

/// A tool result with a file reference cannot be represented; it is rejected
/// before the network.
#[tokio::test]
async fn file_tool_results_are_unsupported() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let mut request = history_request(ModelProtocol::OpenAiChatCompletions, "gpt-test");
    let tool_message = request
        .messages
        .iter_mut()
        .find_map(|message| match message {
            ModelInputMessage::Canonical(MessageBlock::Tool(tool_message)) => Some(tool_message),
            ModelInputMessage::Canonical(MessageBlock::User(_) | MessageBlock::Assistant(_))
            | ModelInputMessage::RequestOnly(_)
            | ModelInputMessage::Derived(_) => None,
        })
        .expect("tool message expected");
    std::sync::Arc::make_mut(&mut tool_message.result).content = vec![ToolResultContent::File(
        rustx::message::content::FileReference {
            artifact_id: ArtifactId::new("artifact-file-1"),
            name: Some("report.pdf".to_owned()),
            mime_type: Some("application/pdf".to_owned()),
            description: None,
        },
    )];
    unsupported_rejected(
        &OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("k", server.url("/v1"))),
        request,
        &server,
    )
    .await;
}

#[tokio::test]
async fn anthropic_resolved_user_image_and_unsupported_placements() {
    use base64::Engine;
    use rustx::model::catalog::Modality;
    let server =
        crate::common::FixtureServer::start(|_, _| sse_fixture("anthropic", "text.sse")).await;
    let adapter = AnthropicMessagesAdapter::new(AnthropicAdapterConfig::new("k", server.url("")));
    let mut bytes = Vec::new();
    {
        let encoder = png::Encoder::new(&mut bytes, 1, 1);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[128]).unwrap();
    }
    let mut request = image_user_request(ModelProtocol::AnthropicMessages, "claude-test");
    request
        .invocation
        .capabilities
        .input_modalities
        .insert(Modality::Image);
    request.images.insert(
        ArtifactId::new("artifact-img-1"),
        rustx::model::images::FrozenImage::new(bytes.clone()).unwrap(),
    );
    let events = crate::common::collect_events(&adapter, request.clone()).await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value = serde_json::from_str(&server.request_body(0)).unwrap();
    assert_eq!(
        body["messages"][0]["content"][0]["source"]["data"],
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    );
    assert!(
        !serde_json::to_string(&request)
            .unwrap()
            .contains(&base64::engine::general_purpose::STANDARD.encode(&bytes)),
        "ephemeral data never enters serialized canonical request evidence"
    );
    let before = server.attempt_count();
    let mut text = request.clone();
    text.invocation
        .capabilities
        .input_modalities
        .remove(&Modality::Image);
    let mut assistant = request.clone();
    assistant.messages[0] =
        ModelInputMessage::Canonical(MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("assistant-image"),
            content: vec![AssistantContentBlock::Image(ImageReference {
                artifact_id: ArtifactId::new("artifact-img-1"),
                alt: None,
            })],
        }));
    let mut corrupt = request.clone();
    corrupt.images.insert(
        ArtifactId::new("artifact-img-1"),
        serde_json::from_value(serde_json::json!(b"invalid")).unwrap(),
    );
    let mut unresolved = request;
    unresolved.images.clear();
    for invalid in [text, assistant, corrupt, unresolved] {
        let events = crate::common::collect_events(&adapter, invalid).await;
        assert!(matches!(events.first(), Some(ModelEvent::Failed { .. })));
        assert_eq!(
            server.attempt_count(),
            before,
            "invalid request fails before network I/O"
        );
    }
}

/// Every Image-capable protocol preserves canonical placement, part ordering,
/// exact bytes and parallel call correlation. Invalid inputs never reach HTTP.
#[tokio::test]
async fn all_protocols_transport_user_and_ordered_tool_images() {
    use base64::Engine;
    use rustx::model::catalog::Modality;
    for (protocol, fixture) in [
        (ModelProtocol::OpenAiChatCompletions, "openai_chat"),
        (ModelProtocol::OpenAiResponses, "openai_responses"),
        (ModelProtocol::AnthropicMessages, "anthropic"),
    ] {
        let server = crate::common::FixtureServer::start(move |_, _| {
            sse_fixture(
                fixture,
                if fixture == "anthropic" {
                    "text.sse"
                } else {
                    "plain_text.sse"
                },
            )
        })
        .await;
        let adapter: Box<dyn ModelAdapter> = match protocol {
            ModelProtocol::OpenAiChatCompletions => Box::new(OpenAiChatCompletionsAdapter::new(
                OpenAiAdapterConfig::new("k", server.url("/v1")),
            )),
            ModelProtocol::OpenAiResponses => Box::new(OpenAiResponsesAdapter::new(
                OpenAiAdapterConfig::new("k", server.url("/v1")),
            )),
            ModelProtocol::AnthropicMessages => Box::new(AnthropicMessagesAdapter::new(
                AnthropicAdapterConfig::new("k", server.url("")),
            )),
        };
        let mut bytes = Vec::new();
        png::Encoder::new(&mut bytes, 1, 1)
            .write_header()
            .unwrap()
            .write_image_data(&[128])
            .unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let image = ImageReference {
            artifact_id: ArtifactId::new("artifact-img-1"),
            alt: None,
        };
        let mut request = history_request(protocol, "explicit-image-model");
        request
            .invocation
            .capabilities
            .input_modalities
            .insert(Modality::Image);
        request.images.insert(
            image.artifact_id.clone(),
            rustx::model::images::FrozenImage::new(bytes).unwrap(),
        );
        if let ModelInputMessage::Canonical(MessageBlock::User(user)) = &mut request.messages[0] {
            user.content.push(UserContentBlock::Image(image.clone()));
        }
        if let ModelInputMessage::Canonical(MessageBlock::Assistant(assistant)) =
            &mut request.messages[1]
        {
            let AssistantContentBlock::ToolCall(mut call) = assistant.content[1].clone() else {
                panic!()
            };
            call.id = ToolCallId::new("call_2");
            assistant
                .content
                .push(AssistantContentBlock::ToolCall(call));
        }
        if let ModelInputMessage::Canonical(MessageBlock::Tool(tool)) = &mut request.messages[2] {
            std::sync::Arc::make_mut(&mut tool.result).content = vec![
                ToolResultContent::Text(TextBlock { text: "A".into() }),
                ToolResultContent::Image(image.clone()),
                ToolResultContent::Text(TextBlock { text: "B".into() }),
                ToolResultContent::Image(image),
            ];
        }
        let mut second = request.messages[2].clone();
        if let ModelInputMessage::Canonical(MessageBlock::Tool(tool)) = &mut second {
            tool.id = MessageId::new("msg-t2");
            tool.tool_call_id = ToolCallId::new("call_2");
            tool.occurrence = rustx::message::types::ToolCallOccurrenceRef::new(
                MessageId::new("msg-a1"),
                rustx::message::types::ContentBlockIndex::new(2),
            );
        }
        request.messages.insert(3, second);
        let canonical = request.messages.clone();
        for image_enabled in [true, false, true] {
            let mut projected = request.clone();
            if !image_enabled {
                projected
                    .invocation
                    .capabilities
                    .input_modalities
                    .remove(&Modality::Image);
                projected.images.clear();
            }
            let mut rendered = projected.messages.to_vec();
            if !image_enabled {
                rustx::model::images::omit_images(&mut rendered);
            }
            projected.messages = rendered.into();
            let before = server.attempt_count();
            let events = crate::common::collect_events(adapter.as_ref(), projected).await;
            assert!(
                matches!(events.last(), Some(ModelEvent::Completed { .. })),
                "{protocol:?}: {events:?}"
            );
            let body: serde_json::Value =
                serde_json::from_str(&server.request_body(usize::try_from(before).unwrap()))
                    .unwrap();
            let serialized = body.to_string();
            assert_eq!(
                serialized.matches(&encoded).count(),
                if image_enabled { 5 } else { 0 }
            );
            if !image_enabled {
                assert!(serialized.contains("image omitted from this request"));
                continue;
            }
            match protocol {
                ModelProtocol::OpenAiChatCompletions => {
                    let messages = body["messages"].as_array().unwrap();
                    assert_eq!(messages.iter().filter(|m| m["role"] == "user").count(), 4);
                    let tool_positions: Vec<_> = messages
                        .iter()
                        .enumerate()
                        .filter_map(|(i, m)| (m["role"] == "tool").then_some(i))
                        .collect();
                    assert_eq!(tool_positions.len(), 2);
                    assert_eq!(tool_positions[1], tool_positions[0] + 1);
                    for (offset, id) in ["call_1", "call_2"].into_iter().enumerate() {
                        let tool = &messages[tool_positions[offset]];
                        assert_eq!(tool["role"], "tool");
                        assert_eq!(tool["tool_call_id"], id);
                        assert_eq!(
                            tool["content"],
                            "Ordered text and images follow in the labelled user message."
                        );
                        let media = &messages[tool_positions[1] + offset + 1];
                        assert_eq!(media["role"], "user");
                        assert!(media["content"][0]["text"].as_str().unwrap().contains(id));
                        assert_eq!(media["content"][1]["text"], "A");
                        assert_eq!(
                            media["content"][2]["image_url"]["url"],
                            format!("data:image/png;base64,{encoded}")
                        );
                        assert_eq!(media["content"][3]["text"], "B");
                        assert_eq!(media["content"][4]["type"], "image_url");
                    }
                }
                ModelProtocol::OpenAiResponses => {
                    let items = body["input"].as_array().unwrap();
                    assert_eq!(items.iter().filter(|m| m["role"] == "user").count(), 2);
                    for id in ["call_1", "call_2"] {
                        let tool = items
                            .iter()
                            .find(|m| m["type"] == "function_call_output" && m["call_id"] == id)
                            .unwrap();
                        assert_eq!(tool["output"][0]["text"], "A");
                        assert_eq!(
                            tool["output"][1]["image_url"],
                            format!("data:image/png;base64,{encoded}")
                        );
                        assert_eq!(tool["output"][2]["text"], "B");
                        assert_eq!(tool["output"][3]["type"], "input_image");
                    }
                }
                ModelProtocol::AnthropicMessages => {
                    let tools: Vec<_> = body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .flat_map(|m| m["content"].as_array().unwrap())
                        .filter(|p| p["type"] == "tool_result")
                        .collect();
                    assert_eq!(tools.len(), 2);
                    for (tool, id) in tools.iter().zip(["call_1", "call_2"]) {
                        assert_eq!(tool["tool_use_id"], id);
                        assert_eq!(tool["content"][0]["text"], "A");
                        assert_eq!(tool["content"][1]["source"]["data"], encoded);
                        assert_eq!(tool["content"][2]["text"], "B");
                        assert_eq!(tool["content"][3]["type"], "image");
                    }
                }
            }
        }
        assert_eq!(request.messages, canonical);
        let before = server.attempt_count();
        let mut missing = request.clone();
        missing.images.clear();
        let mut corrupt = request.clone();
        corrupt.images.values_mut().for_each(|bytes| {
            *bytes = serde_json::from_value(serde_json::json!(b"bad PNG")).unwrap();
        });
        let mut oversized = request.clone();
        oversized.invocation.capabilities.image_budget =
            Some(rustx::model::images::ImageRequestBudget {
                max_images: 4,
                ..Default::default()
            });
        for invalid in [missing, corrupt, oversized] {
            let events = crate::common::collect_events(adapter.as_ref(), invalid).await;
            assert!(matches!(events.first(), Some(ModelEvent::Failed { .. })));
            assert_eq!(server.attempt_count(), before);
        }
    }
}

/// Explicit resource measurement, not a timing assertion. The fixture retains
/// captured HTTP bodies, so RSS includes both client and test-server copies.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "explicit maximum-media allocation measurement"]
async fn measure_auxiliary_maximum_media_concurrent_adapter_copies() {
    fn png_bytes(padding: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2048, 2048);
            encoder.set_color(png::ColorType::Rgba);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&vec![0; 16 * 1024 * 1024]).unwrap();
            if padding > 0 {
                writer
                    .write_chunk(png::chunk::ChunkType(*b"ruSt"), &vec![0; padding])
                    .unwrap();
            }
            writer.finish().unwrap();
        }
        bytes
    }
    let minimal = png_bytes(0);
    let bytes = png_bytes(256 * 1024 - minimal.len() - 12);
    assert_eq!(bytes.len(), 256 * 1024);
    rustx::model::images::validate_png(&bytes).unwrap();
    let gates: Vec<_> = (0..9).map(|_| crate::common::HeaderGate::new()).collect();
    let server_gates = gates.clone();
    let server = crate::common::FixtureServer::start(move |attempt, _| {
        sse_fixture("openai_chat", "plain_text.sse")
            .with_header_gate(server_gates[usize::try_from(attempt).unwrap()].clone())
    })
    .await;
    let adapter = std::sync::Arc::new(OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new(
        "k",
        server.url("/v1"),
    )));
    let mut request = simple_request(
        ModelProtocol::OpenAiChatCompletions,
        "media-measurement",
        "inspect these images",
    );
    request.response_byte_limit = Some(2 * 1024 * 1024);
    request
        .invocation
        .capabilities
        .input_modalities
        .insert(rustx::model::catalog::Modality::Image);
    let ModelInputMessage::Canonical(MessageBlock::User(user)) = &mut request.messages[0] else {
        panic!("user")
    };
    let budget = request.invocation.capabilities.request_image_budget();
    let count = usize::try_from(budget.max_pixels / (2048 * 2048)).unwrap();
    for index in 0..count {
        let id = ArtifactId::new(format!("artifact-measured-{index}"));
        user.content.push(UserContentBlock::Image(ImageReference {
            artifact_id: id.clone(),
            alt: None,
        }));
        request.images.insert(
            id,
            rustx::model::images::FrozenImage::new(bytes.clone()).unwrap(),
        );
    }
    let retained = request
        .images
        .values()
        .map(|image| image.len())
        .sum::<usize>();
    let mut held_rss = Vec::new();
    for phase in 0..3 {
        let mut calls = Vec::new();
        let mut cancellations = Vec::new();
        for _ in 0..3 {
            let frozen = request.clone();
            for (id, image) in &frozen.images {
                assert_eq!(image.as_ptr(), request.images[id].as_ptr());
            }
            let adapter = adapter.clone();
            let cancellation = rustx::runtime::CancellationSignal::new();
            cancellations.push(cancellation.clone());
            calls.push(tokio::spawn(async move {
                crate::common::collect_events_with_cancellation(
                    adapter.as_ref(),
                    frozen,
                    cancellation,
                )
                .await
            }));
        }
        for gate in &gates[phase * 3..phase * 3 + 3] {
            gate.wait_entered().await;
        }
        held_rss.push(
            std::fs::read_to_string("/proc/self/status")
                .unwrap_or_default()
                .lines()
                .filter(|line| line.starts_with("VmRSS:") || line.starts_with("VmHWM:"))
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        );
        // At maximum concurrent translated requests, one physical attempt is
        // cancelled and joined before the next phase may acquire its copies.
        if phase == 1 {
            cancellations[0].cancel();
        }
        for (index, call) in calls.into_iter().enumerate() {
            if phase != 1 || index != 0 {
                for gate in &gates[phase * 3..phase * 3 + 3] {
                    gate.release();
                }
            }
            let events = call.await.unwrap();
            if phase == 1 && index == 0 {
                assert!(
                    matches!(events.last(), Some(ModelEvent::Failed { error }) if error.kind == rustx::model::ModelErrorKind::Cancelled)
                );
            } else {
                assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
            }
        }
    }
    let request_bytes = server.request_body(0).len();
    assert_eq!(server.attempt_count(), 9);
    assert_eq!(retained, count * bytes.len());
    let process = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let rss: Vec<_> = process
        .lines()
        .filter(|line| line.starts_with("VmRSS:") || line.starts_with("VmHWM:"))
        .collect();
    println!(
        "media_bytes_per_frozen_request={retained} concurrent_unique_image_bytes={retained} encoded_http_request_bytes={request_bytes} cumulative_clone_bytes=0 held_phase_rss_including_fixture={held_rss:?} final_rss_including_fixture={rss:?}"
    );
}

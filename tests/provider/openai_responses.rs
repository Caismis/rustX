//! Deterministic `OpenAI` Responses adapter tests.
//!
//! Covers stream normalization, Stored and Stateless continuation, opaque
//! state preservation, finish-reason derivation, and rejection of
//! provider-hosted output items. All tests run against a local fixture server.

use crate::common::{
    collect_events, describe_events, error_fixture, model_tool, simple_request, sse_fixture,
};
use rustx::message::content::TextBlock;
use rustx::message::types::{AssistantContentBlock, ContentBlockIndex, MessageBlock};
use rustx::model::finish::ModelFinishReason;
use rustx::model::{
    ModelErrorKind, ModelEvent, ModelProtocol, ModelRequest, ModelUsage, OpenAiAdapterConfig,
    OpenAiResponsesAdapter, ResponsesStorageMode, UsageDetails,
};
use rustx::runtime::continuation::{OpenAiResponsesContinuation, ProviderContinuationState};
use rustx::runtime::identity::ToolCallId;
use rustx::tools::types::{ToolCall, UNDECLARED_TOOL_ID};

const ARGUMENTS_ERROR: &str =
    "EOF while parsing a value at line 1 column 9\n\nReceived arguments:\n{\"path\":";

const STATELESS_TRUNCATED_SSE: &str = r#"data: {"type":"response.created","sequence_number":0,"response":{"id":"resp_bad_stateless","object":"response","status":"in_progress","model":"gpt-test","store":false,"output":[],"usage":null}}

data: {"type":"response.output_item.added","sequence_number":1,"output_index":0,"item":{"id":"rs_bad","type":"reasoning","summary":[]}}

data: {"type":"response.output_item.done","sequence_number":2,"output_index":0,"item":{"id":"rs_bad","type":"reasoning","summary":[],"encrypted_content":"opaque-bad-reasoning"}}

data: {"type":"response.output_item.added","sequence_number":3,"output_index":1,"item":{"id":"fc_bad","type":"function_call","status":"in_progress","call_id":"call_bad_stateless","name":"list_directory","arguments":""}}

data: {"type":"response.function_call_arguments.delta","sequence_number":4,"output_index":1,"item_id":"fc_bad","delta":"{\"path\": "}

data: {"type":"response.function_call_arguments.done","sequence_number":5,"output_index":1,"item_id":"fc_bad","arguments":"{\"path\": "}

data: {"type":"response.output_item.done","sequence_number":6,"output_index":1,"item":{"id":"fc_bad","type":"function_call","status":"completed","call_id":"call_bad_stateless","name":"list_directory","arguments":"{\"path\": "}}

data: {"type":"response.completed","sequence_number":7,"response":{"id":"resp_bad_stateless","object":"response","status":"completed","model":"gpt-test","store":false,"output":[{"id":"rs_bad","type":"reasoning","summary":[],"encrypted_content":"opaque-bad-reasoning"},{"id":"fc_bad","type":"function_call","status":"completed","call_id":"call_bad_stateless","name":"list_directory","arguments":"{\"path\": "}],"usage":{"input_tokens":10,"output_tokens":8,"total_tokens":18}}}

data: [DONE]

"#;

fn adapter(server: &crate::common::FixtureServer) -> OpenAiResponsesAdapter {
    OpenAiResponsesAdapter::new(OpenAiAdapterConfig::new("test-key", server.url("/v1")))
}

/// Selects the provider storage/continuation mode of one request.
///
/// Storage mode is per-model structural compat metadata carried by the
/// request's invocation configuration, not adapter configuration: one
/// adapter serves every Responses model of its provider.
fn with_storage(mut request: ModelRequest, storage: ResponsesStorageMode) -> ModelRequest {
    request.invocation.compat.responses_storage = storage;
    request
}

fn request_with_tools(prompt: &str) -> ModelRequest {
    let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", prompt);
    request.tools = vec![
        model_tool("list_directory", "tool-list"),
        model_tool("bash", "tool-bash"),
    ];
    request
}

fn assert_terminal_failed(events: &[ModelEvent], kind: &ModelErrorKind) {
    let terminal = events
        .last()
        .unwrap_or_else(|| panic!("expected a terminal event, got none"));
    let ModelEvent::Failed { error } = terminal else {
        panic!("expected Failed terminal, got {terminal:?}");
    };
    assert_eq!(&error.kind, kind, "unexpected error: {}", error.message);
}

/// Plain output text normalizes with a state-only continuation reasoning
/// block placed after provider output, before Completed.
#[tokio::test]
async fn plain_text_normalizes() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Say hello"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert_eq!(events[0], ModelEvent::Started);
    assert_eq!(
        events[1],
        ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: "Hello".to_owned(),
        }
    );
    assert_eq!(
        events[2],
        ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: " world".to_owned(),
        }
    );
    assert!(matches!(
        events[3],
        ModelEvent::ContinuationState {
            block_index,
            state: ProviderContinuationState::OpenAiResponses(
                OpenAiResponsesContinuation::Stored {
                    previous_response_id: ref id,
                }
            ),
        } if block_index == ContentBlockIndex::new(1) && id == "resp_1"
    ));
    assert_eq!(
        events[4],
        ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: Some(ModelUsage {
                input_tokens: Some(10),
                output_tokens: Some(5),
                total_tokens: Some(15),
                details: Some(UsageDetails {
                    reasoning_tokens: Some(1),
                    cached_input_tokens: Some(4),
                    cache_write_input_tokens: None,
                }),
            }),
        }
    );
    assert_eq!(events.len(), 5, "{}", describe_events(&events));
}

/// Fresh requests replay canonical history after a turn or model switch.
/// Assistant text is `output_text` even though it is part of the next input;
/// only the new user prompt is `input_text`. Stored pointers are not replayed.
#[tokio::test]
async fn canonical_assistant_history_uses_output_text() {
    use rustx::message::types::{AssistantMessageBlock, ReasoningBlock};
    use rustx::runtime::identity::MessageId;

    let server = crate::common::FixtureServer::start(|_, _| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    for (attempt, stored_pointer) in [false, true].into_iter().enumerate() {
        let mut request =
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Next question");
        let mut content = vec![AssistantContentBlock::Text(TextBlock {
            text: "Previous answer".to_owned(),
        })];
        if stored_pointer {
            content.push(AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: None,
                text: None,
                provider_state: Some(ProviderContinuationState::OpenAiResponses(
                    OpenAiResponsesContinuation::Stored {
                        previous_response_id: "resp_previous_model".to_owned(),
                    },
                )),
            }));
        }
        request.messages.insert(
            0,
            rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
                AssistantMessageBlock {
                    aborted: false,
                    id: MessageId::new("previous"),
                    content,
                },
            )),
        );
        let events = collect_events(
            &adapter(&server),
            with_storage(request, ResponsesStorageMode::Stored),
        )
        .await;
        assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
        let body: serde_json::Value = serde_json::from_str(&server.request_body(attempt)).unwrap();
        assert_eq!(
            body["input"],
            serde_json::json!([
                {"type":"message", "role":"assistant", "id":"msg_rustx_0", "status":"completed", "content":[{"type":"output_text", "text":"Previous answer", "annotations":[]}]},
                {"type":"message", "role":"user", "content":[{"type":"input_text", "text":"Next question"}]},
            ])
        );
        assert!(body.get("previous_response_id").is_none());
    }
}

#[tokio::test]
async fn synthesized_assistant_messages_follow_the_schema_and_do_not_relabel_native_items() {
    use async_openai::types::responses::{InputItem, Item, MessageItem};
    use rustx::message::types::{AssistantMessageBlock, ReasoningBlock, RefusalBlock};
    use rustx::model::{ModelInputMessage, RequestOnlyModelContext};
    use rustx::runtime::identity::MessageId;

    let server = crate::common::FixtureServer::start(|_, _| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Continue");
    let native = serde_json::json!({
        "type": "message",
        "role": "assistant",
        "id": "msg_rustx_0",
        "status": "completed",
        "content": [{"type": "output_text", "text": "Native answer.", "annotations": []}],
        "future_field": "preserved",
    });
    request.messages.insert(
        0,
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("previous"),
            content: vec![
                AssistantContentBlock::Text(TextBlock {
                    text: "Previous answer.".into(),
                }),
                AssistantContentBlock::Refusal(RefusalBlock {
                    text: "Cannot help with that part.".into(),
                }),
            ],
        })
        .into(),
    );
    request.messages.insert(
        1,
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("native"),
            content: vec![
                AssistantContentBlock::Text(TextBlock {
                    text: "Native answer.".into(),
                }),
                AssistantContentBlock::Reasoning(ReasoningBlock {
                    origin: request.invocation.replay_origin(),
                    text: None,
                    provider_state: Some(ProviderContinuationState::OpenAiResponses(
                        OpenAiResponsesContinuation::Stateless {
                            items: vec![native.clone()].into(),
                        },
                    )),
                }),
            ],
        })
        .into(),
    );
    request.messages.insert(
        2,
        ModelInputMessage::RequestOnly(RequestOnlyModelContext::AuxiliaryAnswer {
            text: "Example answer.".into(),
        }),
    );

    let events = collect_events(&adapter(&server), request).await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let wire: serde_json::Value = serde_json::from_str(&server.request_body(0)).unwrap();
    let input = wire["input"].as_array().unwrap();
    assert_eq!(input[1], native);
    assert_eq!(input[0]["content"][1]["type"], "refusal");
    for (index, expected_id) in [(0, "msg_rustx_0_1"), (2, "msg_rustx_2")] {
        let item: InputItem = serde_json::from_value(input[index].clone()).unwrap();
        let InputItem::Item(Item::Message(MessageItem::Output(message))) = item else {
            panic!("expected a structured assistant output, got {item:?}");
        };
        assert_eq!(message.id, expected_id);
    }
}

/// Reasoning summary and reasoning text merge into one canonical reasoning
/// block per provider reasoning item.
#[tokio::test]
async fn reasoning_merges_into_one_block() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "reasoning.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Think"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    let reasoning_deltas: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ReasoningDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        reasoning_deltas,
        vec!["I need to", " think first.", "Detailed reasoning hidden."],
        "{}",
        describe_events(&events)
    );
    let blocks: std::collections::BTreeSet<u32> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ReasoningDelta { block_index, .. } => Some(block_index.get()),
            _ => None,
        })
        .collect();
    assert_eq!(blocks.len(), 1, "one canonical reasoning block per item");
}

/// Reasoning followed by text keeps separate canonical blocks.
#[tokio::test]
async fn reasoning_then_text_stays_separate() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "reasoning_then_text.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Think"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert!(matches!(events[1], ModelEvent::ReasoningDelta { .. }));
    assert!(matches!(events[2], ModelEvent::TextDelta { .. }));
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            ..
        })
    ));
}

/// Reasoning plus a function call: tool call identity from the provider
/// `call_id`, arguments parsed once at completion.
#[tokio::test]
async fn reasoning_then_function_call_normalizes() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "reasoning_then_function_call.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            request_with_tools("Use the tool"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    let starts: Vec<&rustx::tools::types::ToolCallStart> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ToolCallStarted { call, .. } => Some(call),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].id, ToolCallId::new("call_7"));
    assert_eq!(starts[0].name, "list_directory");
    assert_eq!(starts[0].tool_id.as_str(), "tool-list");
    let completed: Vec<&ToolCall> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ToolCallCompleted { call, .. } => Some(call),
            _ => None,
        })
        .collect();
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].arguments, serde_json::json!({"path": "."}));
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            ..
        })
    ));
}

/// Truncated arguments retain the call identity and record the received text.
#[tokio::test]
async fn truncated_tool_arguments_become_a_placeholder_with_an_error() {
    let server = crate::common::FixtureServer::start(|_, _| {
        crate::common::FixtureReply::body(
            200,
            "OK",
            "text/event-stream",
            r#"data: {"type":"response.created","sequence_number":0,"response":{"id":"resp_bad","object":"response","status":"in_progress","model":"gpt-test","output":[],"usage":null}}

data: {"type":"response.output_item.added","sequence_number":1,"output_index":0,"item":{"id":"fc_bad","type":"function_call","status":"in_progress","call_id":"call_bad_response","name":"list_directory","arguments":""}}

data: {"type":"response.function_call_arguments.delta","sequence_number":2,"output_index":0,"item_id":"fc_bad","delta":"{\"path\": "}

data: {"type":"response.function_call_arguments.done","sequence_number":3,"output_index":0,"item_id":"fc_bad","arguments":"{\"path\": "}

data: {"type":"response.output_item.done","sequence_number":4,"output_index":0,"item":{"id":"fc_bad","type":"function_call","status":"completed","call_id":"call_bad_response","name":"list_directory","arguments":"{\"path\": "}}

data: {"type":"response.completed","sequence_number":5,"response":{"id":"resp_bad","object":"response","status":"completed","model":"gpt-test","output":[{"id":"fc_bad","type":"function_call","status":"completed","call_id":"call_bad_response","name":"list_directory","arguments":"{\"path\": "}],"usage":{"input_tokens":10,"output_tokens":8,"total_tokens":18}}}

data: [DONE]

"#,
        )
    })
    .await;
    let events = collect_events(&adapter(&server), request_with_tools("Broken call")).await;
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::ToolCallStarted { call, .. }
            if call.id.as_str() == "call_bad_response"
                && call.name == "list_directory"
                && call.tool_id.as_str() == "tool-list"
    )));
    let call = events
        .iter()
        .find_map(|event| match event {
            ModelEvent::ToolCallCompleted { call, .. } => Some(call),
            _ => None,
        })
        .expect("completed call");
    assert_eq!(call.arguments, serde_json::json!({}));
    let error = call.arguments_error.as_deref().expect("argument error");
    assert!(error.contains("EOF while parsing"), "{error}");
    assert!(
        error.ends_with("Received arguments:\n{\"path\": "),
        "{error}"
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, ModelEvent::Failed { .. }))
    );
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            ..
        })
    ));
}

/// Unknown names retain the model's name under the reserved tool identity.
#[tokio::test]
async fn unknown_tool_name_becomes_an_undeclared_call() {
    let server = crate::common::FixtureServer::start(|_, _| {
        crate::common::FixtureReply::body(
            200,
            "OK",
            "text/event-stream",
            r#"data: {"type":"response.created","sequence_number":0,"response":{"id":"resp_unknown","object":"response","status":"in_progress","model":"gpt-test","output":[],"usage":null}}

data: {"type":"response.output_item.added","sequence_number":1,"output_index":0,"item":{"id":"fc_unknown","type":"function_call","status":"in_progress","call_id":"call_unknown_response","name":"no_such_tool","arguments":""}}

data: {"type":"response.function_call_arguments.delta","sequence_number":2,"output_index":0,"item_id":"fc_unknown","delta":"{}"}

data: {"type":"response.function_call_arguments.done","sequence_number":3,"output_index":0,"item_id":"fc_unknown","arguments":"{}"}

data: {"type":"response.output_item.done","sequence_number":4,"output_index":0,"item":{"id":"fc_unknown","type":"function_call","status":"completed","call_id":"call_unknown_response","name":"no_such_tool","arguments":"{}"}}

data: {"type":"response.completed","sequence_number":5,"response":{"id":"resp_unknown","object":"response","status":"completed","model":"gpt-test","output":[{"id":"fc_unknown","type":"function_call","status":"completed","call_id":"call_unknown_response","name":"no_such_tool","arguments":"{}"}],"usage":{"input_tokens":10,"output_tokens":8,"total_tokens":18}}}

data: [DONE]

"#,
        )
    })
    .await;
    let events = collect_events(&adapter(&server), request_with_tools("Call")).await;
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::ToolCallStarted { call, .. }
            if call.name == "no_such_tool" && call.tool_id.as_str() == UNDECLARED_TOOL_ID
    )));
    let call = events
        .iter()
        .find_map(|event| match event {
            ModelEvent::ToolCallCompleted { call, .. } => Some(call),
            _ => None,
        })
        .expect("completed call");
    assert_eq!(call.name, "no_such_tool");
    assert_eq!(call.tool_id.as_str(), UNDECLARED_TOOL_ID);
    assert_eq!(call.arguments, serde_json::json!({}));
    assert_eq!(call.arguments_error, None);
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            ..
        })
    ));
}

/// Argument diagnostics stay local while the failed result remains in history.
#[tokio::test]
async fn failed_argument_call_replays_only_the_placeholder() {
    use rustx::message::types::{AssistantMessageBlock, ToolCallOccurrenceRef, ToolMessageBlock};
    use rustx::runtime::identity::{MessageId, ToolId};
    use rustx::tools::types::{ToolExecutionResult, ToolExecutionStatus};

    let server = crate::common::FixtureServer::start(|_, _| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let mut request = request_with_tools("Continue");
    request.messages.insert(
        0,
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("bad-arguments-assistant"),
            content: vec![AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("call_bad_arguments"),
                tool_id: ToolId::new("tool-list"),
                name: "list_directory".to_owned(),
                arguments: serde_json::json!({}),
                arguments_error: Some(ARGUMENTS_ERROR.to_owned()),
            })],
        })
        .into(),
    );
    request.messages.insert(
        1,
        MessageBlock::Tool(ToolMessageBlock {
            id: MessageId::new("bad-arguments-result"),
            occurrence: ToolCallOccurrenceRef::new(
                MessageId::new("bad-arguments-assistant"),
                ContentBlockIndex::new(0),
            ),
            tool_call_id: ToolCallId::new("call_bad_arguments"),
            tool_id: ToolId::new("tool-list"),
            result: ToolExecutionResult {
                status: ToolExecutionStatus::Failed {
                    error: "tool arguments were malformed".to_owned(),
                },
                content: Vec::new(),
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        })
        .into(),
    );
    let events = collect_events(&adapter(&server), request).await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value = serde_json::from_str(&server.request_body(0)).unwrap();
    let input = body["input"].as_array().expect("input items");
    let call = input
        .iter()
        .find(|item| item["type"] == "function_call")
        .expect("function call");
    assert_eq!(call["call_id"], "call_bad_arguments");
    assert_eq!(call["arguments"], "{}");
    assert!(
        input
            .iter()
            .any(|item| item["type"] == "function_call_output"
                && item["call_id"] == "call_bad_arguments")
    );
    let wire = serde_json::to_string(&body).unwrap();
    assert!(!wire.contains("EOF while parsing"));
    assert!(!wire.contains("Received arguments"));
}

/// Multiple output blocks (text, refusal, function call) allocate stable
/// independent canonical indexes.
#[tokio::test]
async fn multiple_output_blocks_keep_stable_indexes() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "multiple_output_blocks.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(request_with_tools("Mixed"), ResponsesStorageMode::Stored),
    )
    .await;
    assert!(matches!(events[1], ModelEvent::TextDelta { .. }));
    assert!(matches!(events[2], ModelEvent::RefusalDelta { .. }));
    assert!(matches!(events[3], ModelEvent::RefusalDelta { .. }));
    assert!(matches!(events[4], ModelEvent::ToolCallStarted { .. }));
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            ..
        })
    ));
}

/// A refusal-only response derives Refusal from the completed response.
#[tokio::test]
async fn refusal_derives_refusal_finish() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "refusal.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "No"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert!(matches!(events[1], ModelEvent::RefusalDelta { .. }));
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Refusal,
            ..
        })
    ));
}

/// Output-text done values must equal the accumulated deltas; a longer
/// prefix is still a contradiction rather than an opportunity for repair.
#[tokio::test]
async fn responses_conflicting_text_done_values_fail() {
    for fixture in [
        "output_text_done_conflict.sse",
        "output_text_done_prefix_conflict.sse",
    ] {
        let fixture = fixture.to_owned();
        let response_fixture = fixture.clone();
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            sse_fixture("openai_responses", &response_fixture)
        })
        .await;
        let events = collect_events(
            &adapter(&server),
            with_storage(
                simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
                ResponsesStorageMode::Stored,
            ),
        )
        .await;
        assert_terminal_failed(&events, &ModelErrorKind::ProviderError);
        assert!(matches!(
            events.last(),
            Some(ModelEvent::Failed { error })
                if error.message.contains("cumulative text value")
        ));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, ModelEvent::Completed { .. })),
            "fixture {fixture} must not complete after a cumulative contradiction"
        );
    }
}

#[tokio::test]
async fn responses_refusal_done_values_are_consistent() {
    let matching_server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "refusal_done_matching.sse")
    })
    .await;
    let matching_events = collect_events(
        &adapter(&matching_server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    let refusals: Vec<&str> = matching_events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::RefusalDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(refusals, vec!["I cannot"]);
    assert!(matches!(
        matching_events.last(),
        Some(ModelEvent::Completed { .. })
    ));

    let conflict_server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "refusal_done_conflict.sse")
    })
    .await;
    let conflict_events = collect_events(
        &adapter(&conflict_server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert_terminal_failed(&conflict_events, &ModelErrorKind::ProviderError);
    assert!(matches!(
        conflict_events.last(),
        Some(ModelEvent::Failed { error })
            if error.message.contains("cumulative refusal value")
    ));
}

#[tokio::test]
async fn responses_conflicting_reasoning_done_fails_explicitly() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "reasoning_done_conflict.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert_terminal_failed(&events, &ModelErrorKind::ProviderError);
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Failed { error })
            if error.message.contains("cumulative reasoning value")
    ));
}

/// A terminal response snapshot is checked even after its output item was
/// already completed, so a contradiction cannot settle as Completed.
#[tokio::test]
async fn responses_terminal_cumulative_conflict_prevents_completion() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "terminal_output_text_conflict.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert_terminal_failed(&events, &ModelErrorKind::ProviderError);
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Failed { error })
            if error.message.contains("cumulative text value")
    ));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Completed { .. }))
    );
}

/// Incomplete responses map their incomplete reason to Length or
/// `ContentFilter` and still emit continuation state before `Completed`.
#[tokio::test]
async fn incomplete_responses_map_reasons() {
    for (fixture, expected) in [
        ("incomplete_max_output.sse", ModelFinishReason::Length),
        (
            "incomplete_content_filter.sse",
            ModelFinishReason::ContentFilter,
        ),
    ] {
        let fixture = fixture.to_owned();
        let fixture_for_server = fixture.clone();
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            sse_fixture("openai_responses", &fixture_for_server)
        })
        .await;
        let events = collect_events(
            &adapter(&server),
            with_storage(
                simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
                ResponsesStorageMode::Stored,
            ),
        )
        .await;
        assert!(
            matches!(
                events.last(),
                Some(ModelEvent::Completed { finish_reason, .. })
                    if *finish_reason == expected
            ),
            "fixture {fixture}: {}",
            describe_events(&events)
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ModelEvent::ContinuationState { .. }))
        );
    }
}

/// A failed response is a normalized Failed, never a fake finish reason.
#[tokio::test]
async fn failed_response_is_a_failure() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "failed.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert_terminal_failed(&events, &ModelErrorKind::ProviderError);
}

/// A mid-stream error event fails the invocation.
#[tokio::test]
async fn stream_error_event_fails() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "stream_error.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert_terminal_failed(&events, &ModelErrorKind::ProviderError);
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Failed { error }) if error.provider_code.as_deref() == Some("server_error")
    ));
}

/// `OpenRouter`'s Responses dialect exposes compact reasoning events and a
/// nested `response.error` event; both are normalized without silent loss.
#[tokio::test]
async fn openrouter_responses_dialect_is_normalized() {
    let reasoning_server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "openrouter_reasoning.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&reasoning_server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "router/model", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, ModelEvent::ReasoningDelta { .. }))
            .count(),
        1,
        "done snapshot must not duplicate the reasoning delta"
    );

    let error_server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "openrouter_response_error.sse")
    })
    .await;
    let error_events = collect_events(
        &adapter(&error_server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "router/model", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert_terminal_failed(&error_events, &ModelErrorKind::RateLimit);
}

/// A stream ending without a terminal response event is a normalized failure.
#[tokio::test]
async fn interrupted_stream_fails() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "interrupted.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert_terminal_failed(&events, &ModelErrorKind::ProviderError);
}

/// Provider-hosted output items are never reinterpreted as rustX tools.
#[tokio::test]
async fn provider_hosted_output_item_is_unsupported() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "unsupported_item.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Search"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert_terminal_failed(&events, &ModelErrorKind::Unsupported);
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, ModelEvent::ToolCallStarted { .. }))
    );
}

/// A reasoning item whose text appears only in the done event is emitted once
/// (finalize without replay).
#[tokio::test]
async fn reasoning_done_only_is_emitted_once() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "reasoning_done_only.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Think"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    let reasoning: Vec<&String> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ReasoningDelta { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning, vec!["Only in done."]);
}

/// Done events are authoritative fallbacks when a provider emits no deltas;
/// output-item and terminal snapshots do not duplicate the recovered text.
#[tokio::test]
async fn done_only_parts_are_recovered_once() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "done_only_parts.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    let visible: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ReasoningDelta { text, .. } => Some(("reasoning", text.as_str())),
            ModelEvent::TextDelta { text, .. } => Some(("text", text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        visible,
        vec![
            ("reasoning", "Summary only in done."),
            ("reasoning", "Detail only in done."),
            ("text", "Answer only in done."),
        ]
    );
}

/// The terminal response object recovers output when intermediate item/done
/// events were omitted, preserving provider output order.
#[tokio::test]
async fn terminal_response_recovers_missing_output_events() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "terminal_only_output.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    assert!(matches!(
        &events[1],
        ModelEvent::ReasoningDelta { block_index, text }
            if block_index.get() == 0 && text == "Recovered reasoning."
    ));
    assert!(matches!(
        &events[2],
        ModelEvent::TextDelta { block_index, text }
            if block_index.get() == 1 && text == "Recovered answer."
    ));
}

/// Known stream families whose semantics do not fit the canonical model fail
/// explicitly; they are not treated as harmless future metadata.
#[tokio::test]
async fn known_unsupported_response_events_fail_explicitly() {
    for fixture in ["audio_delta.sse", "annotation_added.sse"] {
        let fixture = fixture.to_owned();
        let response_fixture = fixture.clone();
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            sse_fixture("openai_responses", &response_fixture)
        })
        .await;
        let events = collect_events(
            &adapter(&server),
            with_storage(
                simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
                ResponsesStorageMode::Stored,
            ),
        )
        .await;
        assert_terminal_failed(&events, &ModelErrorKind::Unsupported);
        assert_eq!(server.attempt_count(), 1, "fixture {fixture}");
    }
}

/// Stateless mode: the fresh request sets store=false, requests encrypted
/// reasoning, and the completed response preserves the exact provider output
/// items, including opaque encrypted reasoning content and unknown fields.
#[tokio::test]
async fn stateless_fresh_request_preserves_opaque_items() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "stateless_encrypted.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stateless,
        ),
    )
    .await;
    let ModelEvent::ContinuationState { state, .. } = &events[events.len() - 2] else {
        panic!("expected continuation state before Completed");
    };
    let ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless {
        items,
    }) = state
    else {
        panic!("expected stateless continuation");
    };
    assert_eq!(items.len(), 2, "both output items preserved");
    let reasoning = &items[0];
    assert_eq!(reasoning["type"], "reasoning");
    assert_eq!(
        reasoning["encrypted_content"],
        "opaque-encrypted-reasoning-blob"
    );
    // Unknown provider fields survive losslessly.
    assert_eq!(reasoning["extra_future_field"]["nested"][0], 1);
    assert_eq!(items[1]["type"], "message");
    // Semantic JSON round-trip of the canonical state loses nothing.
    let json = serde_json::to_string(state).expect("serialize state");
    let decoded: ProviderContinuationState =
        serde_json::from_str(&json).expect("deserialize state");
    assert_eq!(
        decoded, *state,
        "stateless opaque JSON round-trips losslessly"
    );
    // The request itself used store=false and requested encrypted reasoning.
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    assert_eq!(body["store"], false);
    assert_eq!(
        body["include"],
        serde_json::json!(["reasoning.encrypted_content"])
    );
}

/// A stateless service's plaintext output is complete replay state, even when
/// the caller requested server retention. No stored-response id is invented.
#[tokio::test]
async fn stateless_plaintext_reasoning_is_preserved() {
    let server = crate::common::FixtureServer::start(|_, _| {
        sse_fixture("openai_responses", "stateless_plaintext.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiResponses, "deepseek-flash", "Think");
    let events = collect_events(&adapter(&server), request.clone()).await;
    assert!(
        matches!(events.last(), Some(ModelEvent::Completed { .. })),
        "{events:?}"
    );
    let reasoning: String = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ReasoningDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning, "Original reasoning.");
    let Some(ModelEvent::ContinuationState {
        state:
            ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless { items }),
        ..
    }) = events.get(events.len() - 2)
    else {
        panic!("expected original stateless output");
    };
    assert_eq!(items[0]["content"][0]["text"], reasoning);
    assert!(items[0].get("encrypted_content").is_none());
    let state =
        ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless {
            items: items.clone(),
        });
    request.messages.push(
        MessageBlock::Assistant(rustx::message::types::AssistantMessageBlock {
            aborted: false,
            id: rustx::runtime::identity::MessageId::new("plaintext-output"),
            content: vec![
                AssistantContentBlock::Reasoning(rustx::message::types::ReasoningBlock {
                    origin: request.invocation.replay_origin(),
                    text: Some(reasoning),
                    provider_state: None,
                }),
                AssistantContentBlock::Text(TextBlock {
                    text: "Answer.".into(),
                }),
                AssistantContentBlock::Reasoning(rustx::message::types::ReasoningBlock {
                    origin: request.invocation.replay_origin(),
                    text: None,
                    provider_state: Some(state.clone()),
                }),
            ],
        })
        .into(),
    );
    request.continuation = Some(state);
    crate::common::bind_accepted_continuation_source(&mut request, 1);
    let events = collect_events(&adapter(&server), request).await;
    assert!(
        matches!(events.last(), Some(ModelEvent::Completed { .. })),
        "{events:?}"
    );
    let body: serde_json::Value = serde_json::from_str(&server.request_body(1)).unwrap();
    assert!(body.get("previous_response_id").is_none());
    let input = body["input"].as_array().unwrap();
    assert_eq!(input[0]["content"][0]["text"], "Think");
    assert_eq!(&input[1..], items.as_ref());
}

/// Stateless continuation preserves earlier inputs and tool results, substituting
/// the exact native output once at its original chronological position.
#[tokio::test]
async fn stateless_continuation_replays_items_without_duplication() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Continue");
    // The canonical history ends with the previous Assistant generation followed
    // by the new user prompt.
    request.messages.insert(
        0,
        rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
            rustx::message::types::AssistantMessageBlock {
                aborted: false,
                id: rustx::runtime::identity::MessageId::new("msg-prev"),
                content: vec![AssistantContentBlock::Text(TextBlock {
                    text: "Previous answer.".to_owned(),
                })],
            },
        )),
    );
    request.continuation = Some(ProviderContinuationState::OpenAiResponses(
        OpenAiResponsesContinuation::Stateless {
            items: vec![
                serde_json::json!({
                    "type": "reasoning",
                    "id": "rs_prev",
                    "summary": [{"type": "summary_text", "text": "Prior reasoning."}],
                    "encrypted_content": "opaque-blob",
                }),
                serde_json::json!({
                    "type": "message",
                    "role": "assistant",
                    "id": "msg_prev",
                    "status": "completed",
                    "content": [{"type": "output_text", "text": "Previous answer.", "annotations": []}],
                }),
            ].into(),
        },
    ));
    let prefix = simple_request(
        ModelProtocol::OpenAiResponses,
        "gpt-test",
        "Original user context",
    )
    .messages[0]
        .clone();
    request.messages.insert(0, prefix);
    for (index, message) in crate::model_switching::tool_history("prefix", "prefix-call", None)
        .into_iter()
        .enumerate()
    {
        request.messages.insert(index + 1, message.into());
    }
    crate::common::bind_accepted_continuation_source(&mut request, 3);
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stateless),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let input = body["input"].as_array().expect("input array");
    assert_eq!(
        input.len(),
        6,
        "original input + tool pair + native output + tail, exactly once"
    );
    assert_eq!(input[0]["content"][0]["text"], "Original user context");
    assert_eq!(input[1]["type"], "function_call");
    assert_eq!(input[2]["type"], "function_call_output");
    assert_eq!(input[1]["call_id"], input[2]["call_id"]);
    assert!(
        input[2]["output"]
            .as_str()
            .unwrap()
            .contains("prefix tool result")
    );
    assert_eq!(input[3]["type"], "reasoning");
    assert_eq!(input[3]["encrypted_content"], "opaque-blob");
    assert_eq!(input[4]["type"], "message");
    assert_eq!(input[4]["content"][0]["text"], "Previous answer.");
    assert_eq!(input[5]["role"], "user");
    assert_eq!(input[5]["content"][0]["text"], "Continue");
    assert!(body.get("previous_response_id").is_none());
}

/// Truncated stateless arguments are replaced by `{}` in the continuation.
#[tokio::test]
async fn stateless_truncated_arguments_use_replay_placeholder() {
    let server = crate::common::FixtureServer::start(|_, _| {
        crate::common::FixtureReply::body(200, "OK", "text/event-stream", STATELESS_TRUNCATED_SSE)
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            request_with_tools("Broken call"),
            ResponsesStorageMode::Stateless,
        ),
    )
    .await;
    let body: serde_json::Value = serde_json::from_str(&server.request_body(0)).unwrap();
    assert_eq!(body["store"], false);
    let call = events
        .iter()
        .find_map(|event| match event {
            ModelEvent::ToolCallCompleted { call, .. } => Some(call),
            _ => None,
        })
        .expect("completed call");
    assert_eq!(call.arguments, serde_json::json!({}));
    let error = call.arguments_error.as_deref().expect("argument error");
    assert!(error.contains("EOF while parsing"), "{error}");
    let ModelEvent::ContinuationState { state, .. } = &events[events.len() - 2] else {
        panic!("expected continuation state before Completed");
    };
    let ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless {
        items,
    }) = state
    else {
        panic!("expected stateless continuation");
    };
    let reasoning = items
        .iter()
        .find(|item| item["type"] == "reasoning")
        .expect("reasoning item");
    assert_eq!(reasoning["encrypted_content"], "opaque-bad-reasoning");
    let function_call = items
        .iter()
        .find(|item| item["type"] == "function_call")
        .expect("function call item");
    assert_eq!(function_call["arguments"], "{}");
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, ModelEvent::Failed { .. }))
    );
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            ..
        })
    ));
}

/// Valid argument text is replayed byte-for-byte, not canonicalized.
#[tokio::test]
async fn stateless_valid_arguments_keep_original_text() {
    let server = crate::common::FixtureServer::start(|_, _| {
        crate::common::FixtureReply::body(
            200,
            "OK",
            "text/event-stream",
            r#"data: {"type":"response.created","sequence_number":0,"response":{"id":"resp_valid_stateless","object":"response","status":"in_progress","model":"gpt-test","store":false,"output":[],"usage":null}}

data: {"type":"response.output_item.added","sequence_number":1,"output_index":0,"item":{"id":"fc_valid","type":"function_call","status":"in_progress","call_id":"call_valid_stateless","name":"list_directory","arguments":""}}

data: {"type":"response.function_call_arguments.delta","sequence_number":2,"output_index":0,"item_id":"fc_valid","delta":"{ \"path\" : \".\" }"}

data: {"type":"response.function_call_arguments.done","sequence_number":3,"output_index":0,"item_id":"fc_valid","arguments":"{ \"path\" : \".\" }"}

data: {"type":"response.output_item.done","sequence_number":4,"output_index":0,"item":{"id":"fc_valid","type":"function_call","status":"completed","call_id":"call_valid_stateless","name":"list_directory","arguments":"{ \"path\" : \".\" }"}}

data: {"type":"response.completed","sequence_number":5,"response":{"id":"resp_valid_stateless","object":"response","status":"completed","model":"gpt-test","store":false,"output":[{"id":"fc_valid","type":"function_call","status":"completed","call_id":"call_valid_stateless","name":"list_directory","arguments":"{ \"path\" : \".\" }"}],"usage":{"input_tokens":10,"output_tokens":8,"total_tokens":18}}}

data: [DONE]

"#,
        )
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            request_with_tools("Valid call"),
            ResponsesStorageMode::Stateless,
        ),
    )
    .await;
    let call = events
        .iter()
        .find_map(|event| match event {
            ModelEvent::ToolCallCompleted { call, .. } => Some(call),
            _ => None,
        })
        .expect("completed call");
    assert_eq!(call.arguments, serde_json::json!({"path": "."}));
    assert_eq!(call.arguments_error, None);
    let ModelEvent::ContinuationState { state, .. } = &events[events.len() - 2] else {
        panic!("expected continuation state before Completed");
    };
    let ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless {
        items,
    }) = state
    else {
        panic!("expected stateless continuation");
    };
    let function_call = items
        .iter()
        .find(|item| item["type"] == "function_call")
        .expect("function call item");
    assert_eq!(function_call["arguments"], "{ \"path\" : \".\" }");
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            ..
        })
    ));
}

/// A stateless malformed call replays with the placeholder after its failed
/// tool result instead of failing the preserved-bundle check.
#[tokio::test]
async fn stateless_malformed_call_replays_after_failed_result() {
    use rustx::message::types::{
        AssistantMessageBlock, ReasoningBlock, ToolCallOccurrenceRef, ToolMessageBlock,
    };
    use rustx::runtime::identity::{MessageId, ToolId};
    use rustx::tools::types::{ToolExecutionResult, ToolExecutionStatus};

    let first_server = crate::common::FixtureServer::start(|_, _| {
        crate::common::FixtureReply::body(200, "OK", "text/event-stream", STATELESS_TRUNCATED_SSE)
    })
    .await;
    let first_events = collect_events(
        &adapter(&first_server),
        with_storage(
            request_with_tools("Broken call"),
            ResponsesStorageMode::Stateless,
        ),
    )
    .await;
    let call = first_events
        .iter()
        .find_map(|event| match event {
            ModelEvent::ToolCallCompleted { call, .. } => Some(call.clone()),
            _ => None,
        })
        .expect("completed call");
    let state = first_events
        .iter()
        .find_map(|event| match event {
            ModelEvent::ContinuationState {
                state:
                    state @ ProviderContinuationState::OpenAiResponses(
                        OpenAiResponsesContinuation::Stateless { .. },
                    ),
                ..
            } => Some(state.clone()),
            _ => None,
        })
        .expect("stateless continuation state");

    let server = crate::common::FixtureServer::start(|_, _| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let mut request = request_with_tools("Continue after the malformed call");
    request.messages.insert(
        0,
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("bad-arguments-assistant"),
            content: vec![
                AssistantContentBlock::Reasoning(ReasoningBlock {
                    origin: request.invocation.replay_origin(),
                    text: None,
                    provider_state: Some(state.clone()),
                }),
                AssistantContentBlock::ToolCall(call.clone()),
            ],
        })
        .into(),
    );
    request.messages.insert(
        1,
        MessageBlock::Tool(ToolMessageBlock {
            id: MessageId::new("bad-arguments-result"),
            occurrence: ToolCallOccurrenceRef::new(
                MessageId::new("bad-arguments-assistant"),
                ContentBlockIndex::new(1),
            ),
            tool_call_id: call.id.clone(),
            tool_id: ToolId::new("tool-list"),
            result: ToolExecutionResult {
                status: ToolExecutionStatus::Failed {
                    error: "tool arguments were malformed".to_owned(),
                },
                content: Vec::new(),
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        })
        .into(),
    );
    request.continuation = Some(state);
    crate::common::bind_accepted_continuation_source(&mut request, 0);
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stateless),
    )
    .await;
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, ModelEvent::Failed { .. })),
        "{}",
        describe_events(&events)
    );
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value = serde_json::from_str(&server.request_body(0)).unwrap();
    let input = body["input"].as_array().expect("input items");
    let function_call = input
        .iter()
        .find(|item| item["type"] == "function_call" && item["call_id"] == "call_bad_stateless")
        .expect("function call");
    assert_eq!(function_call["arguments"], "{}");
    assert!(
        input
            .iter()
            .any(|item| item["type"] == "function_call_output"
                && item["call_id"] == "call_bad_stateless")
    );
    assert!(body.get("previous_response_id").is_none());
}

/// Stored mode: a fresh request enables provider storage and preserves the
/// response id for later continuation.
#[tokio::test]
async fn stored_mode_preserves_response_id() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "stored_completed.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        with_storage(
            simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
            ResponsesStorageMode::Stored,
        ),
    )
    .await;
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    assert_eq!(body["store"], true);
    let ModelEvent::ContinuationState { state, .. } = &events[events.len() - 2] else {
        panic!("expected continuation state before Completed");
    };
    assert!(matches!(
        state,
        ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stored {
            previous_response_id,
        }) if previous_response_id == "resp_stored"
    ));
}

/// Stored continuation sets `previous_response_id` and sends only the canonical
/// context after the continued response boundary.
#[tokio::test]
async fn stored_continuation_sends_only_tail_context() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "stored_completed.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Continue");
    request.messages.insert(
        0,
        rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
            rustx::message::types::AssistantMessageBlock {
                aborted: false,
                id: rustx::runtime::identity::MessageId::new("msg-prev"),
                content: vec![AssistantContentBlock::Text(TextBlock {
                    text: "Old generation.".to_owned(),
                })],
            },
        )),
    );
    request.continuation = Some(ProviderContinuationState::OpenAiResponses(
        OpenAiResponsesContinuation::Stored {
            previous_response_id: "resp_prev".to_owned(),
        },
    ));
    crate::common::bind_accepted_continuation_source(&mut request, 0);
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stored),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    assert_eq!(body["previous_response_id"], "resp_prev");
    let input = body["input"].as_array().expect("input array");
    assert_eq!(
        input.len(),
        1,
        "only the tail user prompt after the boundary"
    );
    assert_eq!(input[0]["content"][0]["text"], "Continue");
}

#[tokio::test]
async fn continuation_maps_actual_accepted_output_even_when_another_assistant_follows() {
    use rustx::message::types::AssistantMessageBlock;
    use rustx::runtime::identity::MessageId;
    let server = crate::common::FixtureServer::start(|_, _| {
        sse_fixture("openai_responses", "stored_completed.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Continue");
    request.messages.insert(
        0,
        rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
            AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("actual-output"),
                content: vec![AssistantContentBlock::Text(TextBlock {
                    text: "accepted actual output".into(),
                })],
            },
        )),
    );
    request.continuation = Some(ProviderContinuationState::OpenAiResponses(
        OpenAiResponsesContinuation::Stored {
            previous_response_id: "resp_accepted".into(),
        },
    ));
    crate::common::bind_accepted_continuation_source(&mut request, 0);
    request.messages.insert(
        1,
        rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
            AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("later-history"),
                content: vec![AssistantContentBlock::Text(TextBlock {
                    text: "independently committed later history".into(),
                })],
            },
        )),
    );
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stored),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let wire: serde_json::Value = serde_json::from_str(&server.request_body(0)).unwrap();
    assert_eq!(wire["input"].as_array().unwrap().len(), 2);
    assert!(
        wire["input"][0]
            .to_string()
            .contains("independently committed later history")
    );
    assert_eq!(wire["previous_response_id"], "resp_accepted");
}

#[tokio::test]
async fn stored_continuation_rejects_omitted_remote_coverage_and_changed_output() {
    use rustx::message::types::AssistantMessageBlock;
    use rustx::runtime::identity::MessageId;
    let server = crate::common::FixtureServer::start(|_, _| {
        sse_fixture("openai_responses", "stored_completed.sse")
    })
    .await;
    let mut request = simple_request(
        ModelProtocol::OpenAiResponses,
        "gpt-test",
        "covered prior input",
    );
    request
        .messages
        .push(rustx::model::ModelInputMessage::Canonical(
            MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("actual-output"),
                content: vec![AssistantContentBlock::Text(TextBlock {
                    text: "accepted output".into(),
                })],
            }),
        ));
    request.continuation = Some(ProviderContinuationState::OpenAiResponses(
        OpenAiResponsesContinuation::Stored {
            previous_response_id: "resp_accepted".into(),
        },
    ));
    crate::common::bind_accepted_continuation_source(&mut request, 1);
    let mut omitted = request.clone();
    omitted.messages = omitted.messages.range(1..omitted.messages.len());
    let events = collect_events(
        &adapter(&server),
        with_storage(omitted, ResponsesStorageMode::Stored),
    )
    .await;
    assert_terminal_failed(&events, &ModelErrorKind::InvalidRequest);
    let rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(assistant)) =
        &mut request.messages[1]
    else {
        unreachable!()
    };
    let AssistantContentBlock::Text(text) = &mut assistant.content[0] else {
        unreachable!()
    };
    text.text = "changed after acceptance".into();
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stored),
    )
    .await;
    assert_terminal_failed(&events, &ModelErrorKind::InvalidRequest);
    assert_eq!(server.attempt_count(), 0);
}

/// Native continuation without accepted coverage is rejected before dispatch.
#[tokio::test]
async fn continuation_without_accepted_native_coverage_is_rejected() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    for (mode, continuation) in [
        (
            ResponsesStorageMode::Stored,
            ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless {
                items: Vec::new().into(),
            }),
        ),
        (
            ResponsesStorageMode::Stateless,
            ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stored {
                previous_response_id: "resp_1".to_owned(),
            }),
        ),
    ] {
        let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi");
        request.messages.insert(
            0,
            rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
                rustx::message::types::AssistantMessageBlock {
                    aborted: false,
                    id: rustx::runtime::identity::MessageId::new("msg-prev"),
                    content: vec![AssistantContentBlock::Text(TextBlock {
                        text: "Old.".to_owned(),
                    })],
                },
            )),
        );
        request.continuation = Some(continuation);
        let events = collect_events(&adapter(&server), with_storage(request, mode)).await;
        assert_eq!(events.len(), 1, "terminal Failed without Started");
        assert_terminal_failed(&events, &ModelErrorKind::InvalidRequest);
        assert_eq!(server.attempt_count(), 0, "no provider request");
    }
}

/// A continuation request without a preceding Assistant boundary fails
/// explicitly instead of guessing.
#[tokio::test]
async fn continuation_without_boundary_fails() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi");
    request.continuation = Some(ProviderContinuationState::OpenAiResponses(
        OpenAiResponsesContinuation::Stored {
            previous_response_id: "resp_1".to_owned(),
        },
    ));
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stored),
    )
    .await;
    assert_eq!(events.len(), 1);
    assert_terminal_failed(&events, &ModelErrorKind::InvalidRequest);
    assert_eq!(server.attempt_count(), 0);
}

/// HTTP errors normalize for the Responses protocol as well.
#[tokio::test]
async fn http_errors_normalize() {
    let cases: Vec<(&str, u16, &str, ModelErrorKind)> = vec![
        (
            "openai_429.json",
            429,
            "Too Many Requests",
            ModelErrorKind::RateLimit,
        ),
        (
            "openai_401.json",
            401,
            "Unauthorized",
            ModelErrorKind::Authentication,
        ),
        (
            "openai_400_invalid.json",
            400,
            "Bad Request",
            ModelErrorKind::InvalidRequest,
        ),
        (
            "openai_400_context.json",
            400,
            "Bad Request",
            ModelErrorKind::ContextWindowExceeded,
        ),
        (
            "openai_400_compatible_context.json",
            400,
            "Bad Request",
            ModelErrorKind::ContextWindowExceeded,
        ),
        (
            "openai_500.json",
            500,
            "Internal Server Error",
            ModelErrorKind::ProviderError,
        ),
    ];
    for (fixture, status, reason, expected_kind) in cases {
        let fixture = fixture.to_owned();
        let fixture_for_server = fixture.clone();
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            let mut reply = error_fixture(&fixture_for_server);
            reply.status = status;
            reply.reason = reason;
            reply
        })
        .await;
        let events = collect_events(
            &adapter(&server),
            with_storage(
                simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi"),
                ResponsesStorageMode::Stored,
            ),
        )
        .await;
        assert_eq!(events.len(), 2, "fixture {fixture}");
        assert_terminal_failed(&events, &expected_kind);
    }
}

/// Readable history without a native Responses replay unit is assistant text,
/// as in pi's cross-model conversion. Opaque foreign state and stored response
/// pointers are not input items, and no reasoning item is fabricated.
#[tokio::test]
async fn reasoning_without_responses_replay_state_is_readable_history() {
    use rustx::message::types::{AssistantMessageBlock, ReasoningBlock};
    use rustx::runtime::continuation::AnthropicContinuation;
    use rustx::runtime::identity::MessageId;

    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    for (attempt, (text, provider_state)) in [
        (Some("Visible reasoning text."), None),
        (
            Some("Visible reasoning text."),
            Some(ProviderContinuationState::Anthropic(AnthropicContinuation {
                opaque: serde_json::json!({"type":"thinking", "thinking":"Visible reasoning text.", "signature":"foreign-signature"}).into(),
            })),
        ),
        (
            Some("Visible reasoning text."),
            Some(ProviderContinuationState::OpenAiResponses(
                OpenAiResponsesContinuation::Stored {
                    previous_response_id: "resp_old".into(),
                },
            )),
        ),
        (
            None,
            Some(ProviderContinuationState::Anthropic(AnthropicContinuation {
                opaque: serde_json::json!({"type":"redacted_thinking", "data":"foreign-encrypted-state"}).into(),
            })),
        ),
        (Some(" \n\t"), None),
        (None, None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi");
        request.messages.insert(
            0,
            MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("msg-reasoning"),
                content: vec![
                    AssistantContentBlock::Reasoning(ReasoningBlock {
                        origin: None,
                        text: text.map(str::to_owned),
                        provider_state,
                    }),
                    AssistantContentBlock::Text(TextBlock { text: "Previous answer".into() }),
                ],
            }).into(),
        );
        let events = collect_events(&adapter(&server), request).await;
        assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })), "{events:?}");
        let body: serde_json::Value = serde_json::from_str(&server.request_body(attempt)).unwrap();
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 2, "one assistant and one user item");
        assert!(input.iter().all(|item| item["type"] == "message"));
        let mut expected = Vec::new();
        if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
            expected.push(serde_json::json!({"type":"output_text", "text":text, "annotations":[]}));
        }
        expected.push(serde_json::json!({"type":"output_text", "text":"Previous answer", "annotations":[]}));
        assert_eq!(input[0]["role"], "assistant");
        assert_eq!(input[0]["content"], serde_json::json!(expected));
        assert_eq!(input[1]["content"][0]["type"], "input_text");
        assert!(body.get("previous_response_id").is_none());
    }
    assert_eq!(server.attempt_count(), 6);
}

/// Reasoning with preserved provider-native stateless items replays those
/// items verbatim instead of fabricating a summary item.
#[tokio::test]
async fn reasoning_with_provider_state_replays_items_verbatim() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi");
    let preserved = vec![serde_json::json!({
        "type": "reasoning",
        "id": "rs_preserved",
        "summary": [{"type": "summary_text", "text": "Preserved."}],
        "encrypted_content": "opaque-blob",
        "extra": {"kept": true},
    })];
    request.messages.insert(
        0,
        rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
            rustx::message::types::AssistantMessageBlock {
                aborted: false,
                id: rustx::runtime::identity::MessageId::new("msg-reasoning"),
                content: vec![AssistantContentBlock::Reasoning(
                    rustx::message::types::ReasoningBlock {
                        origin: request.invocation.replay_origin(),
                        text: None,
                        provider_state: Some(ProviderContinuationState::OpenAiResponses(
                            OpenAiResponsesContinuation::Stateless {
                                items: preserved.clone().into(),
                            },
                        )),
                    },
                )],
            },
        )),
    );
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stored),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let input = body["input"].as_array().expect("input items");
    let reasoning = input
        .iter()
        .find(|item| item["type"] == "reasoning")
        .expect("reasoning item present");
    assert_eq!(
        reasoning, &preserved[0],
        "the preserved provider-native item replays verbatim"
    );
    let reasoning_items: Vec<&serde_json::Value> = input
        .iter()
        .filter(|item| item["type"] == "reasoning")
        .collect();
    assert_eq!(
        reasoning_items.len(),
        1,
        "exactly the preserved item, no fabricated duplicate"
    );
}

#[tokio::test]
async fn complete_stateless_output_replays_text_and_calls_once_and_rejects_edits() {
    use rustx::message::types::{AssistantMessageBlock, ToolCallOccurrenceRef, ToolMessageBlock};
    use rustx::runtime::identity::{MessageId, ToolCallId, ToolId};
    for plaintext in [false, true] {
        let server = crate::common::FixtureServer::start(|_, _| {
            sse_fixture("openai_responses", "plain_text.sse")
        })
        .await;
        let native = vec![
            if plaintext {
                serde_json::json!({"type":"reasoning", "id":"reasoning-original", "summary":[], "content":[{"type":"reasoning_text", "text":"Original reasoning."}], "future_field":"retained"})
            } else {
                serde_json::json!({"type":"reasoning", "id":"reasoning-original", "summary":[], "encrypted_content":"opaque-original", "future_field":"retained"})
            },
            serde_json::json!({"type":"message", "role":"assistant", "id":"native-original", "content":[{"type":"output_text", "text":"accepted text", "annotations":[]}]}),
            serde_json::json!({"type":"function_call", "id":"native-call", "call_id":"call-original", "name":"read", "arguments":"{}"}),
        ];
        let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Continue");
        request.messages.insert(
            0,
            rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
                AssistantMessageBlock {
                    aborted: false,
                    id: MessageId::new("accepted-output"),
                    content: vec![
                        AssistantContentBlock::Reasoning(rustx::message::types::ReasoningBlock {
                            origin: request.invocation.replay_origin(),
                            text: plaintext.then(|| "Original reasoning.".into()),
                            provider_state: Some(ProviderContinuationState::OpenAiResponses(
                                OpenAiResponsesContinuation::Stateless {
                                    items: native.clone().into(),
                                },
                            )),
                        }),
                        AssistantContentBlock::Text(TextBlock {
                            text: "accepted text".into(),
                        }),
                        AssistantContentBlock::ToolCall(rustx::tools::types::ToolCall {
                            id: ToolCallId::new("call-original"),
                            tool_id: ToolId::new("tool-read"),
                            name: "read".into(),
                            arguments: serde_json::json!({}),
                            arguments_error: None,
                        }),
                    ],
                },
            )),
        );
        request.messages.insert(
            1,
            rustx::model::ModelInputMessage::Canonical(MessageBlock::Tool(ToolMessageBlock {
                id: MessageId::new("actual-result"),
                occurrence: ToolCallOccurrenceRef::new(
                    MessageId::new("accepted-output"),
                    ContentBlockIndex::new(2),
                ),
                tool_call_id: ToolCallId::new("call-original"),
                tool_id: ToolId::new("tool-read"),
                result: rustx::tools::types::ToolExecutionResult {
                    workflow: None,
                    status: rustx::tools::types::ToolExecutionStatus::Success,
                    content: Vec::new(),
                    duration_ms: 0,
                    exit_code: None,
                    artifacts: Vec::new(),
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    truncation: None,
                    managed_output: None,
                }
                .into(),
            })),
        );
        let events = collect_events(&adapter(&server), request.clone()).await;
        assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
        let wire: serde_json::Value = serde_json::from_str(&server.request_body(0)).unwrap();
        let items = wire["input"].as_array().unwrap();
        assert_eq!(
            items.len(),
            5,
            "complete native bundle, result and fresh user"
        );
        assert_eq!(&items[..3], native.as_slice());
        assert_eq!(
            items
                .iter()
                .filter(|item| item["type"] == "function_call")
                .count(),
            1
        );
        if plaintext {
            let mut edited = request.clone();
            let rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(assistant)) =
                &mut edited.messages[0]
            else {
                unreachable!()
            };
            let AssistantContentBlock::Reasoning(reasoning) = &mut assistant.content[0] else {
                unreachable!()
            };
            reasoning.text = Some("changed reasoning after capture".into());
            let events = collect_events(&adapter(&server), edited).await;
            assert_terminal_failed(&events, &ModelErrorKind::Unsupported);
            assert_eq!(server.attempt_count(), 1);
        }
        let rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(assistant)) =
            &mut request.messages[0]
        else {
            unreachable!()
        };
        let AssistantContentBlock::Text(text) = &mut assistant.content[1] else {
            unreachable!()
        };
        text.text = "edited after native output capture".into();
        let events = collect_events(&adapter(&server), request).await;
        assert_terminal_failed(&events, &ModelErrorKind::Unsupported);
        assert_eq!(server.attempt_count(), 1, "edited replay never dispatches");
    }
}

/// The serialized fresh request carries only model-facing tool fields, and no
/// reasoning field is synthesized when none is configured.
#[tokio::test]
async fn request_serialization_is_model_facing_only() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let request = request_with_tools("List");
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stored),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    assert!(
        body.get("reasoning").is_none(),
        "the retired universal reasoning mapping never injects a field: {body}"
    );
    assert_eq!(body["stream"], true);
    let tool = &body["tools"][0];
    assert_eq!(tool["type"], "function");
    assert_eq!(tool["name"], "list_directory");
    for runtime_field in ["execution_policy", "replay_policy", "origin", "id"] {
        assert!(
            tool.get(runtime_field).is_none(),
            "runtime-only field {runtime_field} must not reach the provider"
        );
    }
}

/// The canonical tail with continuation preserves the provider-tail ordering
/// `Tool result → User A → User B`: the continuation is retained, the tool
/// result translates to `function_call_output`, and the two inbound
/// messages stay separate ordered `message` items.
#[tokio::test]
async fn continuation_tail_preserves_tool_then_users_order() {
    use rustx::message::types::{
        AssistantMessageBlock, ToolMessageBlock, UserContentBlock, UserMessageBlock,
    };
    use rustx::runtime::identity::MessageId;
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "stored_completed.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Continue");
    let user = |text: &str| {
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new("msg-inbound"),
            content: vec![UserContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
            source: rustx::message::types::UserSource::Human,
            kind: rustx::message::types::InboundKind::Message,
            timestamp: None,
        })
    };
    request.messages = vec![
        rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
            AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("msg-boundary"),
                content: vec![AssistantContentBlock::Text(TextBlock {
                    text: "Old generation.".to_owned(),
                })],
            },
        )),
        rustx::model::ModelInputMessage::Canonical(MessageBlock::Tool(ToolMessageBlock {
            occurrence: rustx::message::types::ToolCallOccurrenceRef::new(
                rustx::runtime::identity::MessageId::new("assistant"),
                rustx::message::types::ContentBlockIndex::new(0),
            ),
            id: MessageId::new("msg-tool-1"),
            tool_call_id: ToolCallId::new("call_1"),
            tool_id: rustx::runtime::identity::ToolId::new("tool-list"),
            result: rustx::tools::types::ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: rustx::tools::types::ToolExecutionStatus::Success,
                content: vec![rustx::tools::types::ToolResultContent::Text(TextBlock {
                    text: "listed".to_owned(),
                })],
                duration_ms: 1,
                exit_code: Some(0),
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        })),
        rustx::model::ModelInputMessage::Canonical(user("A")),
        rustx::model::ModelInputMessage::Canonical(user("B")),
    ]
    .into();
    request.continuation = Some(ProviderContinuationState::OpenAiResponses(
        OpenAiResponsesContinuation::Stored {
            previous_response_id: "resp_prev".to_owned(),
        },
    ));
    crate::common::bind_accepted_continuation_source(&mut request, 0);
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stored),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    assert_eq!(
        body["previous_response_id"], "resp_prev",
        "the ordinary inbound tail does not clear the continuation"
    );
    let input = body["input"].as_array().expect("input array");
    assert_eq!(
        input.len(),
        3,
        "tool result then user A then user B, all in one tail"
    );
    assert_eq!(input[0]["type"], "function_call_output");
    assert_eq!(input[0]["call_id"], "call_1");
    assert_eq!(input[1]["type"], "message");
    assert_eq!(input[1]["content"][0]["text"], "A");
    assert_eq!(input[2]["type"], "message");
    assert_eq!(input[2]["content"][0]["text"], "B");
    assert_ne!(
        input[1], input[2],
        "user A and user B remain distinct provider items"
    );
    assert_eq!(
        input[1]["content"][0]["text"], "A",
        "A translated at index 1"
    );
    assert_eq!(
        input[2]["content"][0]["text"], "B",
        "B translated at index 2"
    );
}
/// The no-tool tail form `Assistant boundary → User A → User B` with a
/// continuation keeps both inbound messages as distinct ordered items.
#[tokio::test]
async fn continuation_no_tool_tail_preserves_both_users() {
    use rustx::message::types::{AssistantMessageBlock, UserContentBlock, UserMessageBlock};
    use rustx::runtime::identity::MessageId;
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "stored_completed.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "Continue");
    let user = |id: &str, text: &str| {
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new(id),
            content: vec![UserContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
            source: rustx::message::types::UserSource::Runtime,
            kind: rustx::message::types::InboundKind::Message,
            timestamp: None,
        })
    };
    request.messages = vec![
        rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
            AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("msg-boundary"),
                content: vec![AssistantContentBlock::Text(TextBlock {
                    text: "Old generation.".to_owned(),
                })],
            },
        )),
        rustx::model::ModelInputMessage::Canonical(user("msg-a", "A")),
        rustx::model::ModelInputMessage::Canonical(user("msg-b", "B")),
    ]
    .into();
    request.continuation = Some(ProviderContinuationState::OpenAiResponses(
        OpenAiResponsesContinuation::Stored {
            previous_response_id: "resp_prev".to_owned(),
        },
    ));
    crate::common::bind_accepted_continuation_source(&mut request, 0);
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stored),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let input = body["input"].as_array().expect("input array");
    assert_eq!(input.len(), 2, "user A and user B as distinct items");
    assert_eq!(input[0]["type"], "message");
    assert_eq!(input[0]["content"][0]["text"], "A");
    assert_eq!(input[1]["type"], "message");
    assert_eq!(input[1]["content"][0]["text"], "B");
}

/// Provider adapters preserve the compiled Bash parameter schema.
#[tokio::test]
async fn bash_background_flag_schema_reaches_the_provider_verbatim() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let mut request = request_with_tools("List");
    request.tools = vec![crate::common::compiled_bash()];
    let expected_schema = request.tools[0].input_schema.clone();
    let events = collect_events(
        &adapter(&server),
        with_storage(request, ResponsesStorageMode::Stored),
    )
    .await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let tool = &body["tools"][0];
    assert_eq!(tool["name"], "bash");
    assert_eq!(
        tool["strict"], false,
        "authored optional parameters must keep their meaning"
    );
    assert_eq!(
        &tool["parameters"],
        expected_schema.as_ref(),
        "the adapter preserves the entire compiled schema"
    );
    crate::common::assert_compiled_bash_schema(&tool["parameters"]);
}

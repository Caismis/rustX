//! Deterministic `OpenAI` Chat Completions adapter tests.
//!
//! Every test drives the real adapter over a local fixture HTTP server with
//! provider-shaped SSE fixtures; no credentials or network are involved.

use crate::common::{
    assert_compiled_bash_schema, collect_events, compiled_bash, describe_events, error_fixture,
    model_tool, simple_request, sse_fixture,
};
use rustx::message::types::{ContentBlockIndex, MessageBlock};
use rustx::model::finish::ModelFinishReason;
use rustx::model::{
    ChatToolProtocol, MalformedToolProposalSource, ModelErrorKind, ModelEvent, ModelProtocol,
    ModelRequest, ModelRetryDisposition, ModelUsage, OpenAiAdapterConfig,
    OpenAiChatCompletionsAdapter, UsageDetails,
};
use rustx::runtime::identity::{ToolCallId, ToolId};
use rustx::tools::types::{ToolCall, UNDECLARED_TOOL_ID};

const ARGUMENTS_ERROR: &str =
    "EOF while parsing a value at line 1 column 9\n\nReceived arguments:\n{\"path\":";

fn adapter(server: &crate::common::FixtureServer) -> OpenAiChatCompletionsAdapter {
    OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("test-key", server.url("/v1")))
}

fn request_with_tools(prompt: &str) -> ModelRequest {
    let mut request = simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", prompt);
    request.tools = vec![
        model_tool("list_directory", "tool-list"),
        model_tool("read_file", "tool-read"),
    ];
    request
}

#[tokio::test]
async fn compiled_kimi_tools_expose_flat_business_fields() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let mut request = simple_request(
        ModelProtocol::OpenAiChatCompletions,
        "kimi-k3",
        "Update the task list",
    );
    let tool = rustx::tools::native::todo_tool_definition();
    request.tools = vec![
        rustx::tools::schema::compile_model_definition(
            &tool,
            rustx::runtime::permission::supports_elevation(&tool),
        )
        .unwrap(),
    ];
    let events = collect_events(&adapter(&server), request).await;
    assert_normal_completion(&events);
    let bodies = server.request_bodies();
    assert_eq!(bodies.len(), 1);
    let body: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let parameters = &body["tools"][0]["function"]["parameters"];
    assert_eq!(parameters["type"], "object");
    assert!(parameters["properties"].get("arguments").is_none());
    let todos = &parameters["properties"]["todos"];
    assert_eq!(todos["type"], "array");
    assert_eq!(todos["items"]["additionalProperties"], false);
    assert_eq!(
        todos["items"]["required"],
        serde_json::json!(["content", "status"])
    );
    assert!(parameters.get("$defs").is_none());
    assert!(parameters.get("definitions").is_none());
    assert!(!parameters.to_string().contains("json-schema:///"));
    assert_eq!(parameters["required"], serde_json::json!(["todos"]));
}

/// A request for a model that declares the Qwen in-band tool dialect.
fn qwen_request(prompt: &str, expose_tools: bool) -> ModelRequest {
    let mut request = simple_request(ModelProtocol::OpenAiChatCompletions, "Qwen/Qwen3", prompt);
    request.invocation.compat.chat_tool_protocol = ChatToolProtocol::QwenXml;
    if expose_tools {
        request.tools = vec![
            model_tool("list_directory", "tool-list"),
            model_tool("write_file", "tool-write"),
        ];
    }
    request
}

trait BlockIndexed {
    fn block_index(&self) -> u32;
}

impl BlockIndexed for ModelEvent {
    fn block_index(&self) -> u32 {
        match self {
            ModelEvent::TextDelta { block_index, .. }
            | ModelEvent::ReasoningDelta { block_index, .. }
            | ModelEvent::RefusalDelta { block_index, .. }
            | ModelEvent::ToolCallStarted { block_index, .. }
            | ModelEvent::ToolCallArgumentsDelta { block_index, .. }
            | ModelEvent::ToolCallCompleted { block_index, .. }
            | ModelEvent::ContinuationState { block_index, .. } => block_index.get(),
            _ => panic!("event without a block index"),
        }
    }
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

/// Asserts the stream terminated as a refused tool proposal with the
/// expected provider-independent provenance, that it did not complete
/// normally, and that no canonical tool call crossed acceptance.
fn assert_malformed_tool_proposal(events: &[ModelEvent], source: MalformedToolProposalSource) {
    let terminal = events
        .last()
        .unwrap_or_else(|| panic!("expected a terminal event, got none"));
    let ModelEvent::Failed { error } = terminal else {
        panic!("expected Failed terminal, got {terminal:?}");
    };
    assert_eq!(
        error.kind,
        ModelErrorKind::MalformedToolProposal,
        "unexpected error: {}",
        error.message
    );
    assert_eq!(error.malformed_tool_proposal, Some(source));
    assert_eq!(
        error.retry_disposition,
        ModelRetryDisposition::Never,
        "a malformed proposal never joins the generic transient budget"
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, ModelEvent::Completed { .. })),
        "a malformed generation cannot also complete normally"
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, ModelEvent::ToolCallCompleted { .. })),
        "a refused proposal never produces a canonical tool call"
    );
}

/// Asserts the stream settled as an ordinary assistant completion: no
/// refusal, and a normal `Stop` terminal.
fn assert_normal_completion(events: &[ModelEvent]) {
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, ModelEvent::Failed { .. })),
        "expected an ordinary completion, got a failure: {events:?}"
    );
    assert!(
        matches!(
            events.last(),
            Some(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                ..
            })
        ),
        "unexpected terminal: {:?}",
        events.last()
    );
}

/// Plain text streams into one text block with exact fragments, usage, and a
/// Stop completion.
#[tokio::test]
async fn plain_text_stream_normalizes() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(
            ModelProtocol::OpenAiChatCompletions,
            "gpt-test",
            "Say hello",
        ),
    )
    .await;
    let expected = vec![
        ModelEvent::Started,
        ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: "Hello".to_owned(),
        },
        ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: " world".to_owned(),
        },
        ModelEvent::UsageUpdate {
            usage: ModelUsage {
                input_tokens: Some(12),
                output_tokens: Some(3),
                total_tokens: Some(15),
                details: Some(UsageDetails {
                    reasoning_tokens: Some(1),
                    cached_input_tokens: Some(5),
                    cache_write_input_tokens: None,
                }),
            },
        },
        ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: Some(ModelUsage {
                input_tokens: Some(12),
                output_tokens: Some(3),
                total_tokens: Some(15),
                details: Some(UsageDetails {
                    reasoning_tokens: Some(1),
                    cached_input_tokens: Some(5),
                    cache_write_input_tokens: None,
                }),
            }),
        },
    ];
    assert_eq!(
        events,
        expected,
        "event stream mismatch:\n{}",
        describe_events(&events)
    );
    assert_eq!(server.attempt_count(), 1, "exactly one provider attempt");
}

/// Qwen/vLLM reasoning deltas remain a distinct canonical block before the
/// visible answer instead of being silently discarded as an unknown field.
#[tokio::test]
async fn reasoning_deltas_normalize_as_reasoning() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "reasoning_then_text.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "Answer"),
    )
    .await;
    let expected = vec![
        ModelEvent::Started,
        ModelEvent::ReasoningDelta {
            block_index: ContentBlockIndex::new(0),
            text: "Plan".to_owned(),
        },
        ModelEvent::ReasoningDelta {
            block_index: ContentBlockIndex::new(0),
            text: " first.".to_owned(),
        },
        ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(1),
            text: "Answer".to_owned(),
        },
        ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        },
    ];
    assert_eq!(
        events,
        expected,
        "event stream mismatch:\n{}",
        describe_events(&events)
    );
}

/// `DeepSeek`'s `reasoning_content` spelling maps to the same canonical
/// reasoning block and remains distinct from the visible answer.
#[tokio::test]
async fn deepseek_reasoning_content_normalizes_as_reasoning() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "deepseek_reasoning_then_text.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(
            ModelProtocol::OpenAiChatCompletions,
            "deepseek-v4-flash",
            "Answer",
        ),
    )
    .await;
    let expected = vec![
        ModelEvent::Started,
        ModelEvent::ReasoningDelta {
            block_index: ContentBlockIndex::new(0),
            text: "Plan".to_owned(),
        },
        ModelEvent::ReasoningDelta {
            block_index: ContentBlockIndex::new(0),
            text: " first.".to_owned(),
        },
        ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(1),
            text: "Answer".to_owned(),
        },
        ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        },
    ];
    assert_eq!(
        events,
        expected,
        "event stream mismatch:\n{}",
        describe_events(&events)
    );
}

/// Qwen emits explicit JSON nulls for optional delta fields and a final
/// choices-empty usage chunk; both are valid protocol values.
#[tokio::test]
async fn qwen_null_fields_and_usage_chunk_are_supported() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "qwen_null_fields.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "qwen-plus", "hi"),
    )
    .await;
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::TextDelta { text, .. } if text == "Hello"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::UsageUpdate { usage }
            if usage.input_tokens == Some(2) && usage.output_tokens == Some(1) && usage.total_tokens == Some(3)
    )));
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
}

/// Refusal deltas stream as refusal content, never as plain text.
#[tokio::test]
async fn refusal_deltas_normalize_as_refusal() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "refusal.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(
            ModelProtocol::OpenAiChatCompletions,
            "gpt-test",
            "Do the bad thing",
        ),
    )
    .await;
    assert_eq!(events[0], ModelEvent::Started);
    assert!(
        events[1..]
            .iter()
            .all(|event| !matches!(event, ModelEvent::TextDelta { .. }))
    );
    assert_eq!(
        events[1],
        ModelEvent::RefusalDelta {
            block_index: ContentBlockIndex::new(0),
            text: "I cannot".to_owned(),
        }
    );
    assert_eq!(
        events[2],
        ModelEvent::RefusalDelta {
            block_index: ContentBlockIndex::new(0),
            text: " comply with that request.".to_owned(),
        }
    );
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            ..
        })
    ));
}

/// A single tool call streams start, raw argument fragments, and a completed
/// call with parsed arguments.
#[tokio::test]
async fn single_tool_call_normalizes() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "single_tool_call.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), request_with_tools("List the directory")).await;
    let expected = vec![
        ModelEvent::Started,
        ModelEvent::ToolCallStarted {
            block_index: ContentBlockIndex::new(0),
            call: rustx::tools::types::ToolCallStart {
                id: ToolCallId::new("call_abc"),
                tool_id: ToolId::new("tool-list"),
                name: "list_directory".to_owned(),
            },
        },
        ModelEvent::ToolCallArgumentsDelta {
            block_index: ContentBlockIndex::new(0),
            call_id: ToolCallId::new("call_abc"),
            arguments_delta: r#"{"path":".""#.to_owned(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            block_index: ContentBlockIndex::new(0),
            call_id: ToolCallId::new("call_abc"),
            arguments_delta: "}".to_owned(),
        },
        ModelEvent::ToolCallCompleted {
            block_index: ContentBlockIndex::new(0),
            call: ToolCall {
                id: ToolCallId::new("call_abc"),
                tool_id: ToolId::new("tool-list"),
                name: "list_directory".to_owned(),
                arguments: serde_json::json!({"path": "."}),
                arguments_error: None,
            },
        },
        ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
        },
    ];
    assert_eq!(
        events,
        expected,
        "event stream mismatch:\n{}",
        describe_events(&events)
    );
}

/// Multiple tool calls keep stable independent canonical indexes while their
/// argument fragments interleave.
#[tokio::test]
async fn multiple_interleaved_tool_calls_normalize() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "multiple_tool_calls.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), request_with_tools("Read and list")).await;
    assert_eq!(events[0], ModelEvent::Started);
    assert_eq!(events[1].block_index(), 0);
    assert_eq!(events[2].block_index(), 1);
    let completed: Vec<&ToolCall> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ToolCallCompleted { call, .. } => Some(call),
            _ => None,
        })
        .collect();
    assert_eq!(completed.len(), 2);
    assert_eq!(completed[0].id, ToolCallId::new("call_1"));
    assert_eq!(completed[0].tool_id, ToolId::new("tool-read"));
    assert_eq!(completed[0].name, "read_file");
    assert_eq!(
        completed[0].arguments,
        serde_json::json!({"path": "/tmp/opencode/a.txt"})
    );
    assert_eq!(completed[1].id, ToolCallId::new("call_2"));
    assert_eq!(completed[1].tool_id, ToolId::new("tool-list"));
    assert_eq!(completed[1].arguments, serde_json::json!({"path": "/home"}));
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            ..
        })
    ));
}

/// Argument fragments that precede the provider call id/name are buffered,
/// then emitted exactly once when the call becomes attributable.
#[tokio::test]
async fn tool_arguments_before_identity_are_not_lost() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "tool_arguments_before_identity.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), request_with_tools("List")).await;
    assert!(matches!(
        &events[1],
        ModelEvent::ToolCallStarted { call, .. }
            if call.id == ToolCallId::new("call-late") && call.name == "list_directory"
    ));
    assert!(matches!(
        &events[2],
        ModelEvent::ToolCallArgumentsDelta { arguments_delta, .. }
            if arguments_delta == "{\"path\":\".\"}"
    ));
    assert!(matches!(
        &events[3],
        ModelEvent::ToolCallCompleted { call, .. }
            if call.arguments == serde_json::json!({"path": "."})
    ));
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
}

/// `MiniMax` may terminate with `delta: null` and a cumulative `message`
/// snapshot. Streamed text is not duplicated, while snapshot-only tool calls
/// are recovered into the ordinary canonical tool lifecycle.
#[tokio::test]
async fn minimax_terminal_message_snapshots_are_normalized() {
    let text_server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "minimax_snapshot_text.sse")
    })
    .await;
    let text_events = collect_events(
        &adapter(&text_server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "MiniMax-M2", "hi"),
    )
    .await;
    let text_deltas: Vec<&str> = text_events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text_deltas, vec!["Hello"]);
    assert!(matches!(
        text_events.last(),
        Some(ModelEvent::Completed { .. })
    ));

    let tool_server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "minimax_snapshot_tool.sse")
    })
    .await;
    let tool_events = collect_events(&adapter(&tool_server), request_with_tools("List")).await;
    assert!(tool_events.iter().any(|event| matches!(
        event,
        ModelEvent::ToolCallStarted { call, .. }
            if call.id == ToolCallId::new("call_minimax")
    )));
    assert!(tool_events.iter().any(|event| matches!(
        event,
        ModelEvent::ToolCallCompleted { call, .. }
            if call.arguments == serde_json::json!({"path": "."})
    )));
}

/// A cumulative Chat snapshot corroborates every streamed text fragment; it
/// is not a suffix-repair opportunity and never creates a duplicate delta.
#[tokio::test]
async fn chat_text_snapshot_must_match_all_streamed_deltas() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "minimax_snapshot_text_multi_delta.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "MiniMax-M2", "hi"),
    )
    .await;
    let text_deltas: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text_deltas, vec!["Hel", "lo"]);
    assert_eq!(text_deltas.concat(), "Hello");
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
}

/// A cumulative Chat text snapshot that conflicts with streamed content,
/// including a longer prefix, fails instead of guessing a missing suffix.
#[tokio::test]
async fn chat_conflicting_text_snapshots_fail_explicitly() {
    for fixture in [
        "minimax_snapshot_text_conflict.sse",
        "minimax_snapshot_text_prefix_conflict.sse",
    ] {
        let fixture = fixture.to_owned();
        let response_fixture = fixture.clone();
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            sse_fixture("openai_chat", &response_fixture)
        })
        .await;
        let events = collect_events(
            &adapter(&server),
            simple_request(ModelProtocol::OpenAiChatCompletions, "MiniMax-M2", "hi"),
        )
        .await;
        assert_terminal_failed(&events, &ModelErrorKind::ProviderError);
        assert!(matches!(
            events.last(),
            Some(ModelEvent::Failed { error })
                if error.message.contains("cumulative text snapshot")
        ));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, ModelEvent::Completed { .. })),
            "fixture {fixture} must not complete after a snapshot contradiction"
        );
    }
}

/// A Chat response that contains only a cumulative message snapshot is
/// recovered as one canonical delta and then completes normally.
#[tokio::test]
async fn chat_snapshot_only_text_is_recovered_once() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "snapshot_only_text.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi"),
    )
    .await;
    let text_deltas: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text_deltas, vec!["Hello"]);
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
}

/// Reasoning aliases normalize before cumulative comparison, and a snapshot
/// can recover reasoning when no delta was streamed.
#[tokio::test]
async fn chat_reasoning_snapshots_are_consistent() {
    for (fixture, expected) in [
        ("reasoning_snapshot_matching.sse", "Plan"),
        ("reasoning_snapshot_only.sse", "Only in snapshot."),
    ] {
        let fixture = fixture.to_owned();
        let response_fixture = fixture.clone();
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            sse_fixture("openai_chat", &response_fixture)
        })
        .await;
        let events = collect_events(
            &adapter(&server),
            simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi"),
        )
        .await;
        let reasoning: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                ModelEvent::ReasoningDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(reasoning, vec![expected], "fixture {fixture}");
        assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    }
}

#[tokio::test]
async fn chat_conflicting_reasoning_snapshot_fails_explicitly() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "reasoning_snapshot_conflict.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi"),
    )
    .await;
    assert_terminal_failed(&events, &ModelErrorKind::ProviderError);
    assert!(matches!(
        events.last(),
        Some(ModelEvent::Failed { error })
            if error.message.contains("cumulative reasoning snapshot")
    ));
}

#[tokio::test]
async fn chat_refusal_snapshots_are_consistent() {
    let matching_server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "refusal_snapshot_matching.sse")
    })
    .await;
    let matching_events = collect_events(
        &adapter(&matching_server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi"),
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
        sse_fixture("openai_chat", "refusal_snapshot_conflict.sse")
    })
    .await;
    let conflict_events = collect_events(
        &adapter(&conflict_server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi"),
    )
    .await;
    assert_terminal_failed(&conflict_events, &ModelErrorKind::ProviderError);
    assert!(matches!(
        conflict_events.last(),
        Some(ModelEvent::Failed { error })
            if error.message.contains("cumulative refusal snapshot")
    ));
}

/// Stream shapes with output semantics that cannot fit one canonical Assistant
/// turn fail explicitly instead of being partially consumed.
#[tokio::test]
async fn unsupported_chat_stream_shapes_fail_explicitly() {
    for fixture in [
        "multiple_choices.sse",
        "legacy_function_call.sse",
        "custom_tool_call.sse",
        "moderation.sse",
        "reasoning_details.sse",
        "qwen_audio.sse",
        "glm_web_search.sse",
    ] {
        let fixture = fixture.to_owned();
        let response_fixture = fixture.clone();
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            sse_fixture("openai_chat", &response_fixture)
        })
        .await;
        let events = collect_events(&adapter(&server), request_with_tools("hi")).await;
        assert_terminal_failed(&events, &ModelErrorKind::Unsupported);
        assert_eq!(server.attempt_count(), 1, "fixture {fixture}");
    }
}

/// Text and tool calls order by canonical block index.
#[tokio::test]
async fn text_then_tool_call_orders_by_block() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "text_then_tool.sse")
    })
    .await;
    let mut request = request_with_tools("Check and list");
    request.tools.push(model_tool("bash", "tool-bash"));
    let events = collect_events(&adapter(&server), request).await;
    assert_eq!(events[1].block_index(), 0);
    assert_eq!(events[2].block_index(), 1);
}

/// Finish reason mapping for `length` and `content_filter`.
#[tokio::test]
async fn finish_reasons_map_explicitly() {
    for (fixture, expected) in [
        ("length.sse", ModelFinishReason::Length),
        ("content_filter.sse", ModelFinishReason::ContentFilter),
        (
            "unknown_finish_reason.sse",
            ModelFinishReason::Other {
                reason: "future_reason".to_owned(),
            },
        ),
    ] {
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            sse_fixture("openai_chat", fixture)
        })
        .await;
        let events = collect_events(
            &adapter(&server),
            simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi"),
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
    }
}

/// A provider stream error terminates with Failed(ProviderError), not a fake
/// completion.
#[tokio::test]
async fn stream_error_fails() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "stream_error.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi"),
    )
    .await;
    assert_eq!(events[0], ModelEvent::Started);
    assert_terminal_failed(&events, &ModelErrorKind::ProviderError);
}

/// `OpenRouter`'s typed in-band errors retain their stable classification and
/// upstream provider code instead of collapsing to a generic stream failure.
#[tokio::test]
async fn openrouter_stream_errors_map_semantically() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "openrouter_rate_limit.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "router/model", "hi"),
    )
    .await;
    let ModelEvent::Failed { error } = events.last().expect("terminal") else {
        panic!("expected Failed");
    };
    assert_eq!(error.kind, ModelErrorKind::RateLimit);
    assert_eq!(
        error.provider_code.as_deref(),
        Some("upstream_rate_limited")
    );
}

/// Provider-specific failure finish reasons are failures, not successful
/// completions carrying an opaque `Other` reason.
#[tokio::test]
async fn provider_failure_finish_reasons_fail() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "deepseek_resource_failure.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "deepseek-v4", "hi"),
    )
    .await;
    let ModelEvent::Failed { error } = events.last().expect("terminal") else {
        panic!("expected Failed");
    };
    assert_eq!(error.kind, ModelErrorKind::ProviderError);
    assert_eq!(
        error.provider_code.as_deref(),
        Some("insufficient_system_resource")
    );
}

/// A stream ending without a finish reason is a normalized failure.
#[tokio::test]
async fn interrupted_stream_fails() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "interrupted.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi"),
    )
    .await;
    assert_terminal_failed(&events, &ModelErrorKind::ProviderError);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ModelEvent::TextDelta { .. }))
    );
}

/// Truncated arguments retain the call identity and record the received text.
#[tokio::test]
async fn truncated_tool_arguments_become_a_placeholder_with_an_error() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "malformed_tool_arguments.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), request_with_tools("Broken call")).await;
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::ToolCallStarted { call, .. }
            if call.id.as_str() == "call_bad"
                && call.name == "read_file"
                && call.tool_id.as_str() == "tool-read"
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

/// A stream that ends without ever delivering a correlation identity is a
/// stream-assembly refusal; no invocation id is fabricated.
#[tokio::test]
async fn tool_call_without_id_is_a_malformed_proposal() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "tool_call_without_id.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), request_with_tools("Call")).await;
    assert_malformed_tool_proposal(&events, MalformedToolProposalSource::StreamAssembly);
}

/// A stream that ends without ever delivering a tool identity is likewise a
/// stream-assembly refusal; no function name is invented.
#[tokio::test]
async fn tool_call_without_name_is_a_malformed_proposal() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "tool_call_without_name.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), request_with_tools("Call")).await;
    assert_malformed_tool_proposal(&events, MalformedToolProposalSource::StreamAssembly);
}

/// Unknown names retain the model's name under the reserved tool identity.
#[tokio::test]
async fn unknown_tool_name_becomes_an_undeclared_call() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "unknown_tool_name.sse")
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
    use rustx::message::types::{
        AssistantContentBlock, AssistantMessageBlock, ToolCallOccurrenceRef, ToolMessageBlock,
    };
    use rustx::runtime::identity::MessageId;
    use rustx::tools::types::{ToolExecutionResult, ToolExecutionStatus};

    let server =
        crate::common::FixtureServer::start(|_, _| sse_fixture("openai_chat", "plain_text.sse"))
            .await;
    let mut request = request_with_tools("Continue");
    request.messages.insert(
        0,
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("bad-arguments-assistant"),
            content: vec![AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("call_bad_arguments"),
                tool_id: ToolId::new("tool-read"),
                name: "read_file".to_owned(),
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
            tool_id: ToolId::new("tool-read"),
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
    assert_eq!(
        body["messages"][0]["tool_calls"][0]["function"]["arguments"],
        "{}"
    );
    assert_eq!(body["messages"][1]["role"], "tool");
    assert_eq!(body["messages"][1]["tool_call_id"], "call_bad_arguments");
    let wire = serde_json::to_string(&body).unwrap();
    assert!(!wire.contains("EOF while parsing"));
    assert!(!wire.contains("Received arguments"));
}

/// A provider that declares the model's function call malformed as its own
/// termination reason never settles as an ordinary completion.
#[tokio::test]
async fn provider_declared_malformed_call_is_a_malformed_proposal() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "malformed_function_call_finish.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), request_with_tools("Write")).await;
    assert_malformed_tool_proposal(&events, MalformedToolProposalSource::ProviderDeclared);
}

/// The observed vLLM/Qwen class: tools are exposed, reserved Qwen tool
/// markup leaks into content, no structured call is produced, and the
/// provider stops normally. That cannot be an ordinary assistant completion.
#[tokio::test]
async fn qwen_reserved_protocol_leak_is_a_malformed_proposal() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "qwen_tool_protocol_leak.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), qwen_request("Write the note", true)).await;
    assert_malformed_tool_proposal(&events, MalformedToolProposalSource::ReservedProtocolLeak);
}

/// The complete real vLLM/Qwen emission contract — the nested
/// `<tool_call>` / `<function=…>` / `<parameter=…>` region — surviving into
/// `content` is likewise a refused proposal, not an assistant answer.
#[tokio::test]
async fn a_complete_qwen_emission_is_a_malformed_proposal() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "qwen_tool_protocol_full_leak.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), qwen_request("Write the note", true)).await;
    assert_malformed_tool_proposal(&events, MalformedToolProposalSource::ReservedProtocolLeak);
}

/// Layout is not protocol. The upstream Qwen3 grammar matches parameter
/// regions with a `re.DOTALL` value group and trims at most one wrapping
/// newline, so `<parameter=path>notes.txt</parameter>` on a single line is
/// the same residual region as the pretty-printed one — and upstream's own
/// parser fixtures use exactly this inline shape. The fixture splits the
/// region across provider chunks *inside* a reserved tag, so recognition can
/// only come from the assembled output.
#[tokio::test]
async fn an_inline_qwen_residual_region_is_a_malformed_proposal() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "qwen_tool_protocol_inline_leak.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), qwen_request("Write the note", true)).await;
    assert_malformed_tool_proposal(&events, MalformedToolProposalSource::ReservedProtocolLeak);
}

/// The whole envelope emitted compactly — `<tool_call>`, `<function=…>` and
/// `<parameter=…>` nested on one line — is the same leak as the
/// pretty-printed emission, and likewise arrives split mid-tag across
/// provider chunks.
#[tokio::test]
async fn a_compact_qwen_emission_is_a_malformed_proposal() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "qwen_tool_protocol_compact_leak.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), qwen_request("Write the note", true)).await;
    assert_malformed_tool_proposal(&events, MalformedToolProposalSource::ReservedProtocolLeak);
}

/// A parameterless call leaks a bare `<function=…></function>` region with
/// no wrapping `<tool_call>` at all — upstream enters a tool call on the
/// bare opener, so the residue is an emission and not decorative text.
#[tokio::test]
async fn a_bare_qwen_function_region_is_a_malformed_proposal() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "qwen_tool_protocol_function_residue.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), qwen_request("List the directory", true)).await;
    assert_malformed_tool_proposal(&events, MalformedToolProposalSource::ReservedProtocolLeak);
}

/// The detector is not a substring rule: identical reserved *bytes* are an
/// ordinary completion for a model that declares no in-band tool protocol.
#[tokio::test]
async fn reserved_bytes_under_the_native_profile_complete_normally() {
    for fixture in [
        "qwen_tool_protocol_leak.sse",
        "qwen_tool_protocol_compact_leak.sse",
        "qwen_tool_protocol_full_leak.sse",
        "qwen_tool_protocol_function_residue.sse",
    ] {
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            sse_fixture("openai_chat", fixture)
        })
        .await;
        let events = collect_events(&adapter(&server), request_with_tools("Write the note")).await;
        assert_normal_completion(&events);
    }
}

/// The false-positive boundary this suite exists to hold.
///
/// Every precondition of the detector is satisfied — the Qwen dialect is
/// declared, tools are exposed, the provider stops normally, and no
/// structured call is produced — and the assistant writes the **exact**
/// reserved syntax, not a softened variant: `<tool_call>…</tool_call>` as a
/// standalone illustration, `<parameter=path>…</parameter>` and
/// `<function=write_file>…</function>` inline in a sentence, an inline
/// `<parameter=path>notes.txt</parameter>` carrying a *real* value rather
/// than an ellipsis, and complete fenced examples of the whole envelope in
/// both the pretty-printed and the compact layout.
///
/// The inline forms are the ones that matter now that recognition follows
/// the reserved grammar rather than a line layout: the identical bytes are a
/// leak when the generation's own output is that region, and the document's
/// material once the generation has begun writing one.
///
/// A `contains(open) && contains(close)` rule classifies all three as
/// malformed tool intent. They are a correct answer to a question about the
/// dialect, and must stay an ordinary completion.
#[tokio::test]
async fn exact_reserved_syntax_discussed_in_prose_completes_normally() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "qwen_tool_protocol_discussion.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        qwen_request("Explain the Qwen tool syntax", true),
    )
    .await;
    assert_normal_completion(&events);
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    // The fixture really does carry the reserved tokens a naive rule keys
    // on, so this test cannot pass by accident.
    assert!(text.contains("<tool_call>") && text.contains("</tool_call>"));
    assert!(text.contains("<parameter=path>") && text.contains("</parameter>"));
    assert!(text.contains("<function=write_file>") && text.contains("</function>"));
    // The exact inline and compact shapes a layout-based recognizer would
    // have called prose for the wrong reason, and a grammar-based one must
    // still exclude because words or a fence surround them.
    assert!(text.contains("<parameter=path>notes.txt</parameter>"));
    assert!(text.contains(
        "<tool_call><function=write_file><parameter=path>notes.txt</parameter></function>\
         </tool_call>"
    ));
}

/// The same answer with the examples on their own lines rather than inside
/// the sentence, and with no code fence anywhere.
///
/// This is the layout-independence invariant at the adapter boundary:
/// classification must not change because ordinary explanatory prose and the
/// exact same quoted syntax are separated by a newline rather than a space.
/// The fixture carries every shape that separation can take — an inline
/// residual on the next line, an opener whose closer only arrives inside a
/// later sentence, a function form, and the whole compact envelope — and
/// splits provider chunks inside reserved tags so nothing can be decided
/// from chunk framing either.
#[tokio::test]
async fn reserved_syntax_introduced_across_a_line_break_completes_normally() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "qwen_tool_protocol_unfenced_examples.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        qwen_request("Explain the Qwen tool syntax", true),
    )
    .await;
    assert_normal_completion(&events);
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    // No fence anywhere: the exclusion cannot be coming from quotation.
    assert!(!text.contains("```"));
    // Each required shape really is present, on its own line, introduced by
    // the line above it.
    for example in [
        "is:\n<parameter=path>notes.txt</parameter>",
        "is:\n<parameter=path>\nThe closing tag is </parameter>.",
        "is:\n<function=write_file>...</function>",
        "is:\n<tool_call><function=write_file><parameter=path>notes.txt</parameter>\
         </function></tool_call>",
    ] {
        assert!(text.contains(example), "fixture lost {example:?}");
    }
}

/// Reserved markup is only meaningful when tools were actually exposed. A
/// tool-free request keeps its ordinary completion even under the Qwen
/// profile.
#[tokio::test]
async fn reserved_markup_without_exposed_tools_completes_normally() {
    for fixture in [
        "qwen_tool_protocol_leak.sse",
        "qwen_tool_protocol_compact_leak.sse",
        "qwen_tool_protocol_full_leak.sse",
        "qwen_tool_protocol_function_residue.sse",
    ] {
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            sse_fixture("openai_chat", fixture)
        })
        .await;
        let events = collect_events(&adapter(&server), qwen_request("Write the note", false)).await;
        assert_normal_completion(&events);
    }
}

/// HTTP error mapping: authentication, rate limit with Retry-After, invalid
/// request, context overflow, 5xx, timeout.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one table-driven error matrix per test file
async fn http_errors_normalize() {
    type ErrorCase = (
        &'static str,
        u16,
        &'static str,
        Option<Vec<(&'static str, &'static str)>>,
        ModelErrorKind,
    );
    let cases: Vec<ErrorCase> = vec![
        (
            "openai_401.json",
            401,
            "Unauthorized",
            None,
            ModelErrorKind::Authentication,
        ),
        (
            "openai_403.json",
            403,
            "Forbidden",
            None,
            ModelErrorKind::Authentication,
        ),
        (
            "openai_429.json",
            429,
            "Too Many Requests",
            Some(vec![("Retry-After", "3")]),
            ModelErrorKind::RateLimit,
        ),
        (
            "openai_400_invalid.json",
            400,
            "Bad Request",
            None,
            ModelErrorKind::InvalidRequest,
        ),
        (
            "openai_400_context.json",
            400,
            "Bad Request",
            None,
            ModelErrorKind::ContextWindowExceeded,
        ),
        (
            "openai_400_compatible_context.json",
            400,
            "Bad Request",
            None,
            ModelErrorKind::ContextWindowExceeded,
        ),
        (
            "openai_500.json",
            500,
            "Internal Server Error",
            None,
            ModelErrorKind::ProviderError,
        ),
        (
            "openai_529_raw.txt",
            529,
            "Overloaded",
            None,
            ModelErrorKind::ProviderError,
        ),
        (
            "openai_408.json",
            408,
            "Request Timeout",
            None,
            ModelErrorKind::Timeout,
        ),
    ];
    for (fixture, status, reason, headers, expected_kind) in cases {
        let fixture = fixture.to_owned();
        let fixture_for_server = fixture.clone();
        let headers: Vec<(String, String)> = headers.map_or_default(|headers| {
            headers
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect()
        });
        let server = crate::common::FixtureServer::start(move |_attempt, _head| {
            let mut reply = error_fixture(&fixture_for_server);
            reply.status = status;
            reply.reason = reason;
            reply.headers.extend(headers.clone());
            reply
        })
        .await;
        let events = collect_events(
            &adapter(&server),
            simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi"),
        )
        .await;
        assert_eq!(
            events.len(),
            2,
            "fixture {fixture}: expected [Started, Failed]: {}",
            describe_events(&events)
        );
        assert_eq!(events[0], ModelEvent::Started);
        let ModelEvent::Failed { error } = &events[1] else {
            panic!("fixture {fixture}: expected Failed");
        };
        assert_eq!(error.kind, expected_kind, "fixture {fixture}");
        if fixture == "openai_429.json" {
            assert_eq!(error.retry_after_ms, Some(3000), "Retry-After extraction");
            assert_eq!(error.provider_code.as_deref(), Some("rate_limit_exceeded"));
        }
    }
}

/// A pre-flight validation failure produces a terminal Failed without any
/// provider request and without Started.
#[tokio::test]
async fn continuation_state_is_rejected_before_network() {
    use rustx::runtime::continuation::{OpenAiResponsesContinuation, ProviderContinuationState};
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi");
    request.continuation = Some(ProviderContinuationState::OpenAiResponses(
        OpenAiResponsesContinuation::Stored {
            previous_response_id: "resp_1".to_owned(),
        },
    ));
    let events = collect_events(&adapter(&server), request).await;
    assert_eq!(events.len(), 1, "terminal Failed without Started");
    assert_terminal_failed(&events, &ModelErrorKind::InvalidRequest);
    assert_eq!(server.attempt_count(), 0, "no provider request was made");
}

/// Duplicate tool names are rejected before the request is sent.
#[tokio::test]
async fn duplicate_tool_names_rejected_before_network() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let mut request = request_with_tools("hi");
    request
        .tools
        .push(model_tool("list_directory", "tool-other"));
    let events = collect_events(&adapter(&server), request).await;
    assert_eq!(events.len(), 1);
    assert_terminal_failed(&events, &ModelErrorKind::InvalidRequest);
    assert_eq!(server.attempt_count(), 0);
}

/// The serialized request carries only model-facing tool fields: runtime-only
/// semantics (`execution_policy`, `replay_policy`, `origin`, `ToolId`) never reach the
/// provider.
#[tokio::test]
async fn request_serialization_is_model_facing_only() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let events = collect_events(&adapter(&server), request_with_tools("List")).await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    assert_eq!(body["model"], "gpt-test");
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"][0]["text"], "List");
    assert_eq!(body["stream_options"]["include_usage"], true);
    let tool = &body["tools"][0];
    assert_eq!(tool["type"], "function");
    assert_eq!(tool["function"]["name"], "list_directory");
    assert_eq!(tool["function"]["description"], "Tool list_directory");
    assert!(tool["function"]["parameters"].is_object());
    for runtime_field in ["execution_policy", "replay_policy", "origin", "id"] {
        assert!(
            tool["function"].get(runtime_field).is_none(),
            "runtime-only field {runtime_field} must not reach the provider"
        );
        assert!(
            tool.get(runtime_field).is_none(),
            "runtime-only field {runtime_field} must not reach the provider"
        );
    }
    assert_eq!(server.attempt_count(), 1);
}

/// The stream lifecycle is deterministic: one terminal event, nothing after.
#[tokio::test]
async fn lifecycle_has_one_terminal_event() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let events = collect_events(
        &adapter(&server),
        simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi"),
    )
    .await;
    let terminals: Vec<&ModelEvent> = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                ModelEvent::Completed { .. } | ModelEvent::Failed { .. }
            )
        })
        .collect();
    assert_eq!(terminals.len(), 1);
}

/// `Assistant tool call → Tool result → User A → User B` stays representable as
/// ordered Chat Completions messages: assistant(tool call), tool, user A,
/// user B — no provider-side merging.
#[tokio::test]
async fn tool_then_consecutive_inbound_users_translate_in_order() {
    use rustx::message::types::{
        AssistantMessageBlock, ToolMessageBlock, UserContentBlock, UserMessageBlock,
    };
    use rustx::runtime::identity::MessageId;
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let mut request = simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi");
    let user = |id: &str, text: &str| {
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new(id),
            content: vec![UserContentBlock::Text(rustx::message::content::TextBlock {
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
                id: MessageId::new("msg-a1"),
                content: vec![rustx::message::types::AssistantContentBlock::ToolCall(
                    rustx::tools::types::ToolCall {
                        id: rustx::runtime::identity::ToolCallId::new("call_1"),
                        tool_id: rustx::runtime::identity::ToolId::new("tool-list"),
                        name: "list_directory".to_owned(),
                        arguments: serde_json::json!({"path": "."}),
                        arguments_error: None,
                    },
                )],
            },
        )),
        rustx::model::ModelInputMessage::Canonical(MessageBlock::Tool(ToolMessageBlock {
            occurrence: rustx::message::types::ToolCallOccurrenceRef::new(
                rustx::runtime::identity::MessageId::new("msg-a1"),
                rustx::message::types::ContentBlockIndex::new(0),
            ),
            id: MessageId::new("msg-t1"),
            tool_call_id: rustx::runtime::identity::ToolCallId::new("call_1"),
            tool_id: rustx::runtime::identity::ToolId::new("tool-list"),
            result: rustx::tools::types::ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: rustx::tools::types::ToolExecutionStatus::Success,
                content: vec![rustx::tools::types::ToolResultContent::Text(
                    rustx::message::content::TextBlock {
                        text: "listed".to_owned(),
                    },
                )],
                duration_ms: 1,
                exit_code: Some(0),
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        })),
        rustx::model::ModelInputMessage::Canonical(user("msg-a", "A")),
        rustx::model::ModelInputMessage::Canonical(user("msg-b", "B")),
    ]
    .into();
    let events = collect_events(&adapter(&server), request).await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 4, "assistant, tool, user A, user B");
    assert_eq!(messages[0]["role"], "assistant");
    assert_eq!(
        messages[0]["tool_calls"][0]["function"]["name"],
        "list_directory"
    );
    assert_eq!(messages[1]["role"], "tool");
    assert_eq!(messages[0]["content"], "");
    assert_eq!(messages[1]["content"], "listed");
    assert_eq!(messages[2]["role"], "user");
    assert_eq!(messages[2]["content"][0]["text"], "A");
    assert_eq!(messages[3]["role"], "user");
    assert_eq!(messages[3]["content"][0]["text"], "B");
}

/// Provider adapters preserve the compiled Bash parameter schema.
#[tokio::test]
async fn bash_background_flag_schema_reaches_the_provider_verbatim() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let mut request = request_with_tools("List");
    request.tools = vec![compiled_bash()];
    let expected_schema = request.tools[0].input_schema.clone();
    let events = collect_events(&adapter(&server), request).await;
    assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let function = &body["tools"][0]["function"];
    assert_eq!(function["name"], "bash");
    assert_eq!(
        &function["parameters"],
        expected_schema.as_ref(),
        "the adapter preserves the entire compiled schema"
    );
    assert_compiled_bash_schema(&function["parameters"]);
}

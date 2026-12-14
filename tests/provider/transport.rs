//! Transport-level deterministic tests: the one-attempt invariant and
//! cancellation propagation through the common adapter interface.
//!
//! No test web framework is used; a raw local HTTP server counts attempts.

use std::time::Duration;

use crate::common::{error_fixture, simple_request, sse_fixture};
use futures_util::StreamExt as _;
use rustx::model::adapter::ModelStreamProgress;
use rustx::model::{
    AnthropicAdapterConfig, AnthropicMessagesAdapter, ModelAdapter, ModelErrorKind, ModelEvent,
    ModelProtocol, ModelRequest, ModelStreamItem, OpenAiAdapterConfig,
    OpenAiChatCompletionsAdapter, OpenAiResponsesAdapter,
};
use rustx::model::{
    CarryoverBlockKind, CarryoverOmissionCounts, ModelInputMessage, RenderedCarryoverRecord,
    RenderedCarryoverText, RenderedUnresolvedOutputCarryover, RequestOnlyModelContext,
    UnresolvedOutputSettlement,
};
use rustx::model::{GenerationSafetyPolicy, ModelTimeoutPhase, ModelTimeoutPolicy};
use rustx::runtime::auxiliary::stream::{AuxiliaryStreamExit, AuxiliaryStreamFold, poll_stream};
use rustx::runtime::identity::PublicationStreamId;
use rustx::runtime::identity::RequestId;
use rustx::runtime::{CancellationSignal, ManualMonotonicClock, MonotonicClock as _};

fn openai_chat(server: &crate::common::FixtureServer) -> OpenAiChatCompletionsAdapter {
    OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new("test-key", server.url("/v1")))
}

fn openai_responses(server: &crate::common::FixtureServer) -> OpenAiResponsesAdapter {
    OpenAiResponsesAdapter::new(OpenAiAdapterConfig::new("test-key", server.url("/v1")))
}

fn anthropic(server: &crate::common::FixtureServer) -> AnthropicMessagesAdapter {
    AnthropicMessagesAdapter::new(AnthropicAdapterConfig::new("test-key", server.url("")))
}

fn chat_request() -> ModelRequest {
    simple_request(ModelProtocol::OpenAiChatCompletions, "gpt-test", "hi")
}

fn responses_request() -> ModelRequest {
    simple_request(ModelProtocol::OpenAiResponses, "gpt-test", "hi")
}

fn anthropic_request() -> ModelRequest {
    simple_request(ModelProtocol::AnthropicMessages, "claude-test", "hi")
}

const HEARTBEAT_FIXTURES: [(ModelProtocol, &str, &str); 3] = [
    (
        ModelProtocol::OpenAiChatCompletions,
        "openai_chat",
        "plain_text.sse",
    ),
    (
        ModelProtocol::OpenAiResponses,
        "openai_responses",
        "plain_text.sse",
    ),
    (ModelProtocol::AnthropicMessages, "anthropic", "text.sse"),
];

fn heartbeat_stream(
    server: &crate::common::FixtureServer,
    protocol: ModelProtocol,
    cancellation: CancellationSignal,
) -> rustx::model::ModelStream {
    match protocol {
        ModelProtocol::OpenAiChatCompletions => {
            openai_chat(server).stream(chat_request(), cancellation)
        }
        ModelProtocol::OpenAiResponses => {
            openai_responses(server).stream(responses_request(), cancellation)
        }
        ModelProtocol::AnthropicMessages => {
            anthropic(server).stream(anthropic_request(), cancellation)
        }
    }
}

fn heartbeat_fold() -> AuxiliaryStreamFold {
    AuxiliaryStreamFold::new(
        RequestId::new("heartbeat-test"),
        0,
        0,
        100,
        ModelTimeoutPolicy::new(Duration::from_millis(20), Duration::from_millis(10)),
        GenerationSafetyPolicy {
            max_generated_bytes: 1024,
            max_reasoning_bytes: None,
        },
    )
}

const HEARTBEAT_INTERVAL_MS: u64 = 6;

fn heartbeat_chunks(protocol: ModelProtocol) -> impl Iterator<Item = (u64, Vec<u8>)> {
    let frames = if protocol == ModelProtocol::AnthropicMessages {
        [
            ": keep-alive\r\n",
            ": OPENROUTER PROCESSING\n",
            ": keep-alive\n",
        ]
    } else {
        [
            "event: keepalive\ndata: {}\n\n",
            ": keep-alive\r\n",
            "event: keepalive\n\n",
        ]
    };
    frames
        .into_iter()
        .map(|frame| (HEARTBEAT_INTERVAL_MS, frame.as_bytes().to_vec()))
}

#[tokio::test]
async fn sse_heartbeats_keep_streaming_alive_without_changing_output_timing() {
    for (protocol, dir, name) in HEARTBEAT_FIXTURES {
        let server = crate::common::FixtureServer::start(move |_, _| {
            let fixture = sse_fixture(dir, name).chunks.remove(0).bytes;
            let body = String::from_utf8(fixture).unwrap().replace("\r\n", "\n");
            let last_delta = body.find("\" world\"").unwrap();
            let event_end = last_delta + body[last_delta..].find("\n\n").unwrap() + 2;
            let (before, after) = body.split_at(event_end);
            let mut chunks = vec![(0, before.as_bytes().to_vec())];
            chunks.extend(heartbeat_chunks(protocol));
            chunks.push((HEARTBEAT_INTERVAL_MS, after.as_bytes().to_vec()));
            crate::common::FixtureReply::chunked(200, "OK", "text/event-stream", chunks)
        })
        .await;
        let cancellation = CancellationSignal::new();
        let clock = std::sync::Arc::new(ManualMonotonicClock::new());
        // Use the fixture's scheduled intervals, independent of socket scheduling.
        let stream_clock = clock.clone();
        let mut deltas = 0;
        let mut in_silence = false;
        let stream = heartbeat_stream(&server, protocol, cancellation.clone()).inspect(
            move |item| match item {
                ModelStreamItem::Event(ModelEvent::TextDelta { .. }) => {
                    stream_clock.advance(2);
                    deltas += 1;
                    in_silence = deltas == 2;
                }
                ModelStreamItem::Progress(ModelStreamProgress::Liveness) if in_silence => {
                    stream_clock.advance(HEARTBEAT_INTERVAL_MS);
                }
                _ if in_silence => {
                    stream_clock.advance(HEARTBEAT_INTERVAL_MS);
                    in_silence = false;
                }
                _ => {}
            },
        );
        let result = poll_stream(
            Box::pin(stream),
            heartbeat_fold(),
            &cancellation,
            clock.as_ref(),
        )
        .await;
        let AuxiliaryStreamExit::Eof(fold) = result else {
            panic!("{protocol:?} timed out during the 24ms output gap");
        };
        assert_eq!(clock.now_millis(), 28, "{protocol:?}");
        let sealed = fold.finish(clock.now_millis());
        assert_eq!(sealed.output.unwrap().text, "Hello world", "{protocol:?}");
        assert_eq!(sealed.generation.first_output_ms, Some(2));
        assert_eq!(sealed.generation.last_output_ms, Some(4));
    }
}

#[tokio::test]
async fn sse_heartbeats_cannot_extend_response_start() {
    for (protocol, ..) in HEARTBEAT_FIXTURES {
        let server = crate::common::FixtureServer::start(move |_, _| {
            let mut chunks: Vec<_> = heartbeat_chunks(protocol).collect();
            chunks.push((60_000, b"\n".to_vec()));
            crate::common::FixtureReply::chunked(200, "OK", "text/event-stream", chunks)
        })
        .await;
        let cancellation = CancellationSignal::new();
        let clock = ManualMonotonicClock::new();
        let mut stream = heartbeat_stream(&server, protocol, cancellation.clone());
        let mut fold = heartbeat_fold();
        let started = stream.next().await.unwrap();
        assert_eq!(started, ModelStreamItem::Event(ModelEvent::Started));
        fold.accept(&started, clock.now_millis()).unwrap();
        for _ in 0..3 {
            let item = tokio::time::timeout(Duration::from_secs(5), stream.next())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                item,
                ModelStreamItem::Progress(ModelStreamProgress::Liveness)
            );
            clock.advance(HEARTBEAT_INTERVAL_MS);
            fold.accept(&item, clock.now_millis()).unwrap();
            assert_eq!(fold.deadline_millis(), 20);
        }
        clock.advance(2);
        let AuxiliaryStreamExit::Failed(sealed) =
            poll_stream(stream, fold, &cancellation, &clock).await
        else {
            panic!("{protocol:?} did not time out before generation");
        };
        assert_eq!(
            sealed.output.unwrap_err().timeout_phase,
            Some(ModelTimeoutPhase::ResponseStart)
        );
        assert_eq!(sealed.generation.first_output_ms, None);
        assert_eq!(sealed.generation.last_output_ms, None);
    }
}

fn request_with_carryover(mut request: ModelRequest) -> ModelRequest {
    request.messages.push(ModelInputMessage::RequestOnly(
        RequestOnlyModelContext::UnresolvedOutputCarryover(RenderedUnresolvedOutputCarryover {
            source_stream_id: PublicationStreamId::new("audit-stream"),
            source_settlement: UnresolvedOutputSettlement::Incomplete,
            records: vec![RenderedCarryoverRecord::Text(RenderedCarryoverText {
                kind: CarryoverBlockKind::Text,
                text: Some("unresolved tail".to_owned()),
                omitted_prefix_bytes: 0,
                omitted_detail_bytes: 0,
            })],
            omitted_blocks: CarryoverOmissionCounts::default(),
        }),
    ));
    request
}

async fn collect(adapter: &dyn ModelAdapter, request: ModelRequest) -> Vec<ModelEvent> {
    crate::common::collect_events(adapter, request).await
}

fn last_error_kind(events: &[ModelEvent]) -> ModelErrorKind {
    let ModelEvent::Failed { error } = events.last().expect("terminal event") else {
        panic!("expected Failed terminal");
    };
    error.kind.clone()
}

#[tokio::test]
async fn broad_permanent_http_types_preserve_context_codes_in_every_adapter() {
    for protocol in [
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
        ModelProtocol::AnthropicMessages,
    ] {
        let server = crate::common::FixtureServer::start(|_attempt, _head| {
            crate::common::FixtureReply::json_error(
                400,
                "Bad Request",
                &serde_json::json!({
                    "error": {
                        "type": "invalid_request_error",
                        "code": "context_length_exceeded",
                        "message": "请求被拒绝"
                    }
                }),
            )
        })
        .await;
        let (adapter, request): (Box<dyn ModelAdapter>, _) = match protocol {
            ModelProtocol::OpenAiChatCompletions => {
                (Box::new(openai_chat(&server)), chat_request())
            }
            ModelProtocol::OpenAiResponses => {
                (Box::new(openai_responses(&server)), responses_request())
            }
            ModelProtocol::AnthropicMessages => (Box::new(anthropic(&server)), anthropic_request()),
        };
        let events = collect(adapter.as_ref(), request).await;
        let ModelEvent::Failed { error } = events.last().expect("terminal error") else {
            panic!("expected Failed terminal");
        };
        assert_eq!(error.kind, ModelErrorKind::ContextWindowExceeded);
        assert_eq!(
            error.provider_code.as_deref(),
            Some("context_length_exceeded")
        );
        assert_eq!(
            error.retry_disposition,
            rustx::model::error::ModelRetryDisposition::Never
        );
        assert_eq!(server.attempt_count(), 1);
    }
}

/// Every provider adapter receives the already ordered provider-neutral
/// request-only item and translates it as runtime-authored user context. The
/// adapters do not select, order, load, or consume the Publication Audit.
#[tokio::test]
async fn every_adapter_translates_request_only_carryover_without_canonical_identity() {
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

    let chat_events = collect(
        &openai_chat(&chat_server),
        request_with_carryover(chat_request()),
    )
    .await;
    assert!(matches!(
        chat_events.last(),
        Some(ModelEvent::Completed { .. })
    ));
    let chat_body: serde_json::Value =
        serde_json::from_str(&chat_server.request_body(0)).expect("Chat request JSON");
    let chat_messages = chat_body["messages"].as_array().expect("Chat messages");
    assert_eq!(chat_messages.len(), 2);
    assert_eq!(chat_messages[1]["role"], "user");
    assert!(
        chat_messages[1]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| {
                text.contains("unresolved tail") && text.contains("source_settlement=incomplete")
            })
    );

    let responses_events = collect(
        &openai_responses(&responses_server),
        request_with_carryover(responses_request()),
    )
    .await;
    assert!(matches!(
        responses_events.last(),
        Some(ModelEvent::Completed { .. })
    ));
    let responses_body: serde_json::Value =
        serde_json::from_str(&responses_server.request_body(0)).expect("Responses request JSON");
    let responses_input = responses_body["input"].as_array().expect("Responses input");
    assert_eq!(responses_input.len(), 2);
    assert_eq!(responses_input[1]["role"], "user");
    assert!(
        responses_input[1]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| {
                text.contains("unresolved tail") && text.contains("source_settlement=incomplete")
            })
    );

    let anthropic_events = collect(
        &anthropic(&anthropic_server),
        request_with_carryover(anthropic_request()),
    )
    .await;
    assert!(matches!(
        anthropic_events.last(),
        Some(ModelEvent::Completed { .. })
    ));
    let anthropic_body: serde_json::Value =
        serde_json::from_str(&anthropic_server.request_body(0)).expect("Anthropic request JSON");
    let anthropic_messages = anthropic_body["messages"]
        .as_array()
        .expect("Anthropic messages");
    assert_eq!(anthropic_messages.len(), 2);
    assert_eq!(anthropic_messages[1]["role"], "user");
    assert!(
        anthropic_messages[1]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| {
                text.contains("unresolved tail") && text.contains("source_settlement=incomplete")
            })
    );

    let request = request_with_carryover(chat_request());
    assert!(request.messages.iter().any(|message| {
        matches!(message, ModelInputMessage::RequestOnly(_)) && message.canonical_id().is_none()
    }));
}

/// One `OpenAI` Chat invocation against a simulated retryable 429 performs
/// exactly one HTTP attempt and one normalized Failed terminal event.
#[tokio::test]
async fn openai_chat_one_attempt_on_429() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        let mut reply = error_fixture("openai_429.json");
        reply.status = 429;
        reply.reason = "Too Many Requests";
        reply
    })
    .await;
    let events = collect(&openai_chat(&server), chat_request()).await;
    assert_eq!(
        server.attempt_count(),
        1,
        "exactly one HTTP attempt, no retry"
    );
    assert_eq!(events.len(), 2, "[Started, Failed]");
    assert_eq!(events[0], ModelEvent::Started);
    assert_eq!(last_error_kind(&events), ModelErrorKind::RateLimit);
}

/// The same one-attempt invariant holds for a simulated 5xx.
#[tokio::test]
async fn openai_chat_one_attempt_on_500() {
    let server =
        crate::common::FixtureServer::start(|_attempt, _head| error_fixture("openai_500.json"))
            .await;
    let events = collect(&openai_chat(&server), chat_request()).await;
    assert_eq!(
        server.attempt_count(),
        1,
        "exactly one HTTP attempt, no retry"
    );
    assert_eq!(last_error_kind(&events), ModelErrorKind::ProviderError);
}

/// One `OpenAI` Responses invocation performs exactly one HTTP attempt.
#[tokio::test]
async fn openai_responses_one_attempt_on_429() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        let mut reply = error_fixture("openai_429.json");
        reply.status = 429;
        reply.reason = "Too Many Requests";
        reply
    })
    .await;
    let events = collect(&openai_responses(&server), responses_request()).await;
    assert_eq!(
        server.attempt_count(),
        1,
        "exactly one HTTP attempt, no retry"
    );
    assert_eq!(last_error_kind(&events), ModelErrorKind::RateLimit);
}

/// One Anthropic invocation performs exactly one HTTP attempt.
#[tokio::test]
async fn anthropic_one_attempt_on_429() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        let mut reply = error_fixture("anthropic_429.json");
        reply.status = 429;
        reply.reason = "Too Many Requests";
        reply
    })
    .await;
    let events = collect(&anthropic(&server), anthropic_request()).await;
    assert_eq!(
        server.attempt_count(),
        1,
        "exactly one HTTP attempt, no retry"
    );
    assert_eq!(last_error_kind(&events), ModelErrorKind::RateLimit);
}

/// One Anthropic invocation against a simulated 5xx performs exactly one
/// attempt.
#[tokio::test]
async fn anthropic_one_attempt_on_500() {
    let server =
        crate::common::FixtureServer::start(|_attempt, _head| error_fixture("anthropic_500.json"))
            .await;
    let events = collect(&anthropic(&server), anthropic_request()).await;
    assert_eq!(
        server.attempt_count(),
        1,
        "exactly one HTTP attempt, no retry"
    );
    assert_eq!(last_error_kind(&events), ModelErrorKind::ProviderError);
}

/// Cancelling before any network request must not create a provider request:
/// the terminal event is Failed(Cancelled) without Started.
#[tokio::test]
async fn cancellation_before_network_creates_no_request() {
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
            "openai-chat",
            Box::new(openai_chat(&chat_server)),
            chat_request(),
            &chat_server,
        ),
        (
            "openai-responses",
            Box::new(openai_responses(&responses_server)),
            responses_request(),
            &responses_server,
        ),
        (
            "anthropic",
            Box::new(anthropic(&anthropic_server)),
            anthropic_request(),
            &anthropic_server,
        ),
    ];
    for (name, adapter, request, server) in cases {
        let cancellation = CancellationSignal::new();
        cancellation.cancel();
        let mut stream = adapter.stream(request, cancellation);
        let events: Vec<ModelEvent> = {
            use futures_util::StreamExt;
            let mut collected = Vec::new();
            while let Some(item) = stream.next().await {
                if let ModelStreamItem::Event(event) = item {
                    collected.push(event);
                }
            }
            collected
        };
        assert_eq!(events.len(), 1, "{name}: single Failed(Cancelled)");
        assert_eq!(
            last_error_kind(&events),
            ModelErrorKind::Cancelled,
            "{name}"
        );
        assert_eq!(
            server.attempt_count(),
            0,
            "{name}: no provider request on pre-network cancellation"
        );
    }
}

/// An in-flight `OpenAI` Chat stream is cancelled through the common adapter
/// interface: the underlying stream stops, no further deltas are emitted, and
/// the terminal event is Failed(Cancelled).
///
/// `Started` is emitted as the provider request attempt begins, before the
/// connection is made; cancellation therefore happens only after a provider
/// delta proves the stream is actually in flight.
#[tokio::test]
async fn cancellation_in_flight_openai_chat() {
    use futures_util::StreamExt;
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        crate::common::FixtureReply::chunked(
            200,
            "OK",
            "text/event-stream",
            vec![
                (0, b"data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello\"},\"finish_reason\":null}]}\n\n".to_vec()),
                (60_000, b"data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\" world\"},\"finish_reason\":null}]}\n\n".to_vec()),
            ],
        )
    })
    .await;
    let cancellation = CancellationSignal::new();
    let mut stream = openai_chat(&server).stream(chat_request(), cancellation.clone());
    let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("first event within timeout");
    assert_eq!(first, Some(ModelStreamItem::Event(ModelEvent::Started)));
    let second = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("text delta within timeout");
    assert!(matches!(
        second,
        Some(ModelStreamItem::Event(ModelEvent::TextDelta { .. }))
    ));
    // Cancel while the provider stream is actually in flight.
    cancellation.cancel();
    let usage_or_terminal = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("terminal within timeout");
    let terminal = match usage_or_terminal {
        Some(ModelStreamItem::Event(ModelEvent::UsageUpdate { usage })) => {
            assert_eq!(usage.input_tokens, Some(5));
            tokio::time::timeout(Duration::from_secs(5), stream.next())
                .await
                .expect("terminal after usage update")
        }
        other => other,
    };
    assert!(matches!(
        terminal,
        Some(ModelStreamItem::Event(ModelEvent::Failed { error }))
            if error.kind == ModelErrorKind::Cancelled
    ));
    // The stream terminates; nothing is emitted after the terminal event.
    let after = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("stream ends promptly");
    assert_eq!(after, None);
    assert_eq!(server.attempt_count(), 1, "one attempt, no retry on cancel");
}

/// An in-flight `Anthropic` stream is cancelled the same way; the cancel
/// happens only after a provider text delta proves the stream is in flight.
#[tokio::test]
async fn cancellation_in_flight_anthropic() {
    use futures_util::StreamExt;
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        crate::common::FixtureReply::chunked(
            200,
            "OK",
            "text/event-stream",
            vec![
                (0, b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"m\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n".to_vec()),
                (0, b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n".to_vec()),
                (0, b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n".to_vec()),
                (60_000, b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" world\"}}\n\n".to_vec()),
            ],
        )
    })
    .await;
    let cancellation = CancellationSignal::new();
    let mut stream = anthropic(&server).stream(anthropic_request(), cancellation.clone());
    let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("first event within timeout");
    assert_eq!(first, Some(ModelStreamItem::Event(ModelEvent::Started)));
    let delta = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("text delta within timeout");
    assert!(matches!(
        delta,
        Some(ModelStreamItem::Event(ModelEvent::TextDelta { .. }))
    ));
    cancellation.cancel();
    let usage_or_terminal = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("terminal within timeout");
    let terminal = match usage_or_terminal {
        Some(ModelStreamItem::Event(ModelEvent::UsageUpdate { usage })) => {
            assert_eq!(usage.input_tokens, Some(5));
            tokio::time::timeout(Duration::from_secs(5), stream.next())
                .await
                .expect("terminal after usage update")
        }
        other => other,
    };
    assert!(matches!(
        terminal,
        Some(ModelStreamItem::Event(ModelEvent::Failed { error }))
            if error.kind == ModelErrorKind::Cancelled
    ));
    let after = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("stream ends promptly");
    assert_eq!(after, None);
    assert_eq!(server.attempt_count(), 1);
}

/// An in-flight `OpenAI` Responses stream is cancelled the same way; the
/// cancel happens only after a provider text delta proves the stream is in
/// flight.
#[tokio::test]
async fn cancellation_in_flight_openai_responses() {
    use futures_util::StreamExt;
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        crate::common::FixtureReply::chunked(
            200,
            "OK",
            "text/event-stream",
            vec![
                (0, b"data: {\"type\":\"response.output_item.added\",\"sequence_number\":1,\"output_index\":0,\"item\":{\"id\":\"msg_1\",\"type\":\"message\",\"status\":\"in_progress\",\"role\":\"assistant\",\"content\":[]}}\n\n".to_vec()),
                (0, b"data: {\"type\":\"response.output_text.delta\",\"sequence_number\":2,\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"Hello\"}\n\n".to_vec()),
                (60_000, b"data: {\"type\":\"response.output_text.delta\",\"sequence_number\":3,\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\" world\"}\n\n".to_vec()),
            ],
        )
    })
    .await;
    let cancellation = CancellationSignal::new();
    let mut stream = openai_responses(&server).stream(responses_request(), cancellation.clone());
    let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("first event within timeout");
    assert_eq!(first, Some(ModelStreamItem::Event(ModelEvent::Started)));
    let delta = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("text delta within timeout");
    assert!(matches!(
        delta,
        Some(ModelStreamItem::Event(ModelEvent::TextDelta { .. }))
    ));
    cancellation.cancel();
    let terminal = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("terminal within timeout");
    assert!(matches!(
        terminal,
        Some(ModelStreamItem::Event(ModelEvent::Failed { error }))
            if error.kind == ModelErrorKind::Cancelled
    ));
    let after = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("stream ends promptly");
    assert_eq!(after, None);
    assert_eq!(server.attempt_count(), 1);
}

struct GateReleaseGuard(std::sync::Arc<crate::common::HeaderGate>);

impl Drop for GateReleaseGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}

async fn assert_cancelled_while_headers_gated(
    protocol: &'static str,
    fixture_name: &'static str,
    make_stream: impl FnOnce(
        &crate::common::FixtureServer,
        CancellationSignal,
    ) -> rustx::model::ModelStream,
) {
    use futures_util::StreamExt;
    let gate = crate::common::HeaderGate::new();
    let _release_guard = GateReleaseGuard(gate.clone());
    let server_gate = gate.clone();
    let server = crate::common::FixtureServer::start(move |_attempt, _head| {
        sse_fixture(protocol, fixture_name).with_header_gate(server_gate.clone())
    })
    .await;
    let cancellation = CancellationSignal::new();
    let mut stream = make_stream(&server, cancellation.clone());
    assert_eq!(
        stream.next().await,
        Some(ModelStreamItem::Event(ModelEvent::Started))
    );
    // Drive the stream in the background so the connection reaches the gated
    // response-header boundary.
    let collector = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            if let ModelStreamItem::Event(event) = item {
                events.push(event);
            }
        }
        events
    });
    // Wait until the provider has reached the withheld-header response
    // boundary, then cancel while the gate remains held.
    tokio::time::timeout(Duration::from_secs(5), gate.wait_entered())
        .await
        .expect("provider reached gated response headers");
    cancellation.cancel();
    let events = tokio::time::timeout(Duration::from_secs(5), collector)
        .await
        .expect("collection finished promptly")
        .expect("collector did not panic");
    // The test itself consumed Started; the collector sees exactly the
    // terminal Failed(Cancelled) and nothing after it, all while the
    // response-header gate remains held.
    assert_eq!(
        events,
        vec![ModelEvent::Failed {
            error: rustx::model::ModelError {
                kind: ModelErrorKind::Cancelled,
                message: "model invocation cancelled".to_owned(),
                retry_disposition: rustx::model::error::ModelRetryDisposition::Never,
                retry_after_ms: None,
                provider_code: None,
                context_overflow: None,
                malformed_tool_proposal: None,
                timeout_phase: None,
                generation: None,
            },
        }],
        "lifecycle is Started then Failed(Cancelled), nothing after"
    );
    assert_eq!(
        server.attempt_count(),
        1,
        "exactly one provider attempt, no retry"
    );
}

/// Cancellation while the provider has reached the withheld-header response
/// boundary terminates the invocation promptly with exactly one provider
/// attempt, no retry, and no later events.
#[tokio::test]
async fn cancellation_while_headers_delayed_anthropic() {
    assert_cancelled_while_headers_gated("anthropic", "text.sse", |server, cancellation| {
        anthropic(server).stream(anthropic_request(), cancellation)
    })
    .await;
}

/// The same before-headers cancellation for `OpenAI` Chat.
#[tokio::test]
async fn cancellation_while_headers_delayed_openai_chat() {
    assert_cancelled_while_headers_gated(
        "openai_chat",
        "plain_text.sse",
        |server, cancellation| openai_chat(server).stream(chat_request(), cancellation),
    )
    .await;
}

/// The same before-headers cancellation for `OpenAI` Responses.
#[tokio::test]
async fn cancellation_while_headers_delayed_openai_responses() {
    assert_cancelled_while_headers_gated(
        "openai_responses",
        "plain_text.sse",
        |server, cancellation| openai_responses(server).stream(responses_request(), cancellation),
    )
    .await;
}

fn budget_adapter(
    server: &crate::common::FixtureServer,
    protocol: ModelProtocol,
) -> (Box<dyn ModelAdapter>, ModelRequest) {
    match protocol {
        ModelProtocol::OpenAiChatCompletions => (Box::new(openai_chat(server)), chat_request()),
        ModelProtocol::OpenAiResponses => (Box::new(openai_responses(server)), responses_request()),
        ModelProtocol::AnthropicMessages => (Box::new(anthropic(server)), anthropic_request()),
    }
}

#[tokio::test]
async fn auxiliary_raw_response_budget_allows_escaped_reasoning_and_provider_exhaustion() {
    use rustx::model::ModelFinishReason;
    use rustx_types::model::adapter::response_budget::auxiliary_limit;

    // Responses repeats both channels in item snapshots and the terminal event.
    // Keep the normalized payload fixed even when the wire representation triples.
    const COUNT: usize = 180_000;
    let limit = auxiliary_limit(2 * COUNT as u64 + 64, 32_768);
    for (protocol, dir, file, reasoning, answer) in [
        (
            ModelProtocol::OpenAiChatCompletions,
            "openai_chat",
            "reasoning_then_text.sse",
            "Plan",
            "Answer",
        ),
        (
            ModelProtocol::OpenAiResponses,
            "openai_responses",
            "reasoning_then_text.sse",
            "Plan",
            "Answer",
        ),
        (
            ModelProtocol::AnthropicMessages,
            "anthropic",
            "thinking_streaming.sse",
            "Let",
            "Done",
        ),
    ] {
        let body = std::fs::read_to_string(format!("tests/fixtures/m2/{dir}/{file}")).unwrap()
            .replace(reasoning, &r"\u0061".repeat(COUNT))
            .replace(answer, &r"\u0062".repeat(COUNT))
            .replace(r#""finish_reason":"stop""#, r#""finish_reason":"length""#)
            .replace("end_turn", "max_tokens")
            .replace("response.completed", "response.incomplete")
            .replace(r#""status":"completed","model""#, r#""status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"model""#);
        assert!(body.len() > 2 * 1024 * 1024 && body.len() <= limit);
        let server = crate::common::FixtureServer::start(move |_, _| {
            crate::common::FixtureReply::body(200, "OK", "text/event-stream", body.clone())
        })
        .await;
        let (adapter, mut request) = budget_adapter(&server, protocol);
        request.response_byte_limit = Some(limit);
        let events = collect(adapter.as_ref(), request).await;
        assert!(
            matches!(
                events.last(),
                Some(ModelEvent::Completed {
                    finish_reason: ModelFinishReason::Length,
                    ..
                })
            ),
            "{protocol:?}"
        );
        let mut thought = String::new();
        let mut visible = String::new();
        for event in events {
            match event {
                ModelEvent::ReasoningDelta { text, .. } => thought.push_str(&text),
                ModelEvent::TextDelta { text, .. } => visible.push_str(&text),
                _ => {}
            }
        }
        assert_eq!(thought.bytes().filter(|&byte| byte == b'a').count(), COUNT);
        assert_eq!(visible.bytes().filter(|&byte| byte == b'b').count(), COUNT);
        assert_eq!(server.attempt_count(), 1);
    }
}

/// The same valid response succeeds without a cap and fails with a cap. The
/// over-budget prefix has no SSE delimiter; the error code is after that prefix.
#[tokio::test]
async fn auxiliary_raw_response_budget_precedes_success_and_error_parsers() {
    for protocol in [
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
        ModelProtocol::AnthropicMessages,
    ] {
        for status in [200, 400] {
            let fixture = match protocol {
                ModelProtocol::OpenAiChatCompletions => ("openai_chat", "plain_text.sse"),
                ModelProtocol::OpenAiResponses => ("openai_responses", "plain_text.sse"),
                ModelProtocol::AnthropicMessages => ("anthropic", "text.sse"),
            };
            let server = crate::common::FixtureServer::start(move |_attempt, _head| {
                let body = if status == 200 {
                    let mut body = format!(":{}\n\n", "x".repeat(2 * 1024 * 1024)).into_bytes();
                    for chunk in sse_fixture(fixture.0, fixture.1).chunks {
                        body.extend(chunk.bytes);
                    }
                    body
                } else {
                    // Leading JSON whitespace is valid and must not hide the
                    // final provider code in the unbounded negative control.
                    format!("{}{{\"error\":{{\"type\":\"invalid_request_error\",\"code\":\"context_length_exceeded\",\"message\":\"budget sentinel\"}}}}", " ".repeat(2 * 1024 * 1024)).into_bytes()
                };
                crate::common::FixtureReply::body(
                    status, "Test",
                    if status == 200 { "text/event-stream" } else { "application/json" },
                    body,
                )
            }).await;
            let (adapter, request) = budget_adapter(&server, protocol);
            let control = collect(adapter.as_ref(), request.clone()).await;
            if status == 200 {
                assert!(
                    matches!(control.last(), Some(ModelEvent::Completed { .. })),
                    "{protocol:?}: {control:?}"
                );
            } else {
                let Some(ModelEvent::Failed { error }) = control.last() else {
                    panic!("error response");
                };
                assert_eq!(
                    error.provider_code.as_deref(),
                    Some("context_length_exceeded")
                );
            }
            let mut bounded = request;
            bounded.response_byte_limit = Some(2 * 1024 * 1024);
            let events = collect(adapter.as_ref(), bounded).await;
            let Some(ModelEvent::Failed { error }) = events.last() else {
                panic!("budget must reject {protocol:?}: {events:?}");
            };
            assert_eq!(error.kind, ModelErrorKind::ProviderError);
            assert_eq!(error.message, "provider response byte budget exceeded");
            assert_eq!(
                error.retry_disposition,
                rustx::model::error::ModelRetryDisposition::Never
            );
            assert_eq!(error.provider_code, None);
            assert_eq!(error.generation, None);
            assert!(!events.iter().any(|event| matches!(
                event,
                ModelEvent::TextDelta { .. } | ModelEvent::Completed { .. }
            )));
            assert_eq!(server.attempt_count(), 2);
        }
    }
}

//! M3 deterministic agent loop tests.
//!
//! Every test drives the loop with scripted fixture models and tools, never
//! a real provider. Tests assert behavior through the recorded
//! `RuntimeEvent` trace, the platform `AttemptOutcome`, and the committed
//! conversation state. Issue #22 adds the conversation inbound mailbox
//! integration: safe-boundary finite drains, Stop-with-pending-inbound
//! continuation, cancellation/failure ownership, and deterministic
//! interleavings driven by explicit synchronization (never wall-clock
//! timing).

use super::super::{common, support};

use std::path::Path;
use std::sync::Arc;

use common::replay_execution_states;
use rustx::agent::{AgentCancellation, AgentExecution, AgentExecutionRequest, ExecutionState};
use rustx::durable::{CanonicalStore, ProjectionStore, SqliteConversationStore};
use rustx::events::types::{AttemptFailure, AttemptOutcome, RuntimeEvent};
use rustx::message::types::{
    AssistantContentBlock, ContentBlockIndex, MessageBlock, UserContentBlock, UserMessageBlock,
    UserSource,
};
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::model::types::ModelUsage;
use rustx::runtime::continuation::{
    AnthropicContinuation, OpenAiResponsesContinuation, ProviderContinuationState,
};
use rustx::runtime::identity::{
    AgentId, AttemptId, ConversationId, MessageId, RequestId, ToolCallId, ToolId,
};
use rustx::runtime::inbound::MailboxError;
use rustx::runtime::types::{CancellationReason, RuntimeError};
use rustx::tools::executor::ToolRegistry;
use rustx::tools::types::{ToolCall, ToolCallStart, ToolExecutionStatus};
use support::fake::{
    FakeModel, FakeStep, FakeTool, ScriptedCall, await_started, failed_result, model_release,
    success_result, tool_call_events,
};

/// A scripted model handle shared with its attempt model snapshot.
fn fake(scripts: Vec<Vec<FakeStep>>) -> std::sync::Arc<FakeModel> {
    std::sync::Arc::new(FakeModel::new(scripts))
}

fn request(attempt: &str, model: &std::sync::Arc<FakeModel>) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-a"),
        conversation_id: ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        attempt_id: AttemptId::new(attempt),
        conversation: rustx::conversation::ConversationState::from_messages(vec![
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("msg-user-1"),
                content: vec![UserContentBlock::Text(rustx::message::content::TextBlock {
                    text: "What is 2+2?".to_owned(),
                })],
                source: UserSource::Human,
                kind: rustx::message::types::InboundKind::Message,
                // A historical (non-fresh) inbound message: the M3 loop
                // invariants are exercised without Agent Status, expressed as an
                // explicit pure-continuation trigger.
                timestamp: None,
            }),
        ])
        .expect("bootstrap conversation"),
        initial_turn_trigger: rustx::agent::InitialTurnTrigger::Continuation,
        model: support::attempt_model(model.clone(), "fake-model"),
    }
}

/// A deterministic context runtime with a window far larger than any
/// scripted request: the mandatory M4 path is active, but no compaction or
/// summary activity can ever trigger in these loop-contract tests.
fn runtime(model: &std::sync::Arc<FakeModel>) -> rustx::context::ContextRuntime {
    runtime_for_snapshot(&support::attempt_model(model.clone(), "fake-model"))
}

fn runtime_for_snapshot(
    snapshot: &rustx::model::AttemptModelSnapshot,
) -> rustx::context::ContextRuntime {
    use rustx::context::{ContextRuntime, DefaultTokenEstimator};
    let estimator: std::sync::Arc<dyn rustx::context::TokenEstimator> =
        std::sync::Arc::new(DefaultTokenEstimator);
    ContextRuntime::for_attempt(
        estimator,
        Some(rustx::context::AgentStatusEngine::default()),
        snapshot,
        rustx::model::ModelTimeoutPolicy::default(),
        support::default_monotonic_clock(),
    )
    .expect("valid context runtime")
}

async fn run(
    model: &std::sync::Arc<FakeModel>,
    tools: ToolRegistry,
    cancellation: &AgentCancellation,
) -> common::DurableExecutionAudit {
    Box::pin(run_request(
        request("attempt-1", model),
        tools,
        cancellation,
    ))
    .await
}

fn native_request(
    model: &std::sync::Arc<FakeModel>,
    protocol: rustx::model::ModelProtocol,
    stateless: bool,
) -> AgentExecutionRequest {
    let mut input = request("attempt-1", model);
    let mut fixture = support::model::FixtureModel::text("fixture/fake-model", protocol)
        .with_context_window(10_000_000)
        .with_max_output_tokens(512);
    if stateless {
        fixture.compat = serde_json::json!({"responsesStorage":"stateless"});
    }
    input.model = support::model::fixture_session_model(
        &[fixture],
        "fixture/fake-model",
        &support::model::ScriptedAdapterFactory::new(model.clone()),
    )
    .snapshot()
    .unwrap();
    input
}

async fn run_request(
    input: AgentExecutionRequest,
    tools: ToolRegistry,
    cancellation: &AgentCancellation,
) -> common::DurableExecutionAudit {
    let context = runtime_for_snapshot(&input.model);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let store = tool_runtime.durable_store();
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let publication = common::RecordingPublicationObserver::default();
    let mut execution = AgentExecution::new(
        input,
        capability.into_lease(),
        cancellation,
        support::default_execution_policy(),
        context,
        &tool_runtime,
        rustx::agent::AttemptLifecycle::inert(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.observe(&publication);
    let result = execution.run().await;
    common::durable_agent_result_with_publication(result, store.as_ref(), &publication)
}

use support::audit::{assert_outcome, assert_single_terminal, assert_trace, assistant_texts};

fn started() -> ModelEvent {
    ModelEvent::Started
}

fn text(index: u32, delta: &str) -> ModelEvent {
    ModelEvent::TextDelta {
        block_index: rustx::message::types::ContentBlockIndex::new(index),
        text: delta.to_owned(),
    }
}

fn reasoning(index: u32, delta: &str) -> ModelEvent {
    ModelEvent::ReasoningDelta {
        block_index: rustx::message::types::ContentBlockIndex::new(index),
        text: delta.to_owned(),
    }
}

fn refusal(index: u32, delta: &str) -> ModelEvent {
    ModelEvent::RefusalDelta {
        block_index: rustx::message::types::ContentBlockIndex::new(index),
        text: delta.to_owned(),
    }
}

fn done(reason: ModelFinishReason) -> ModelEvent {
    ModelEvent::Completed {
        finish_reason: reason,
        usage: None,
    }
}

fn fail(kind: rustx::model::ModelErrorKind, message: &str) -> ModelEvent {
    ModelEvent::Failed {
        error: rustx::model::ModelError {
            kind,
            message: message.to_owned(),
            retry_disposition: rustx::model::error::ModelRetryDisposition::Never,
            retry_after_ms: None,
            provider_code: None,
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }
}

fn assistant_message_id(turn: u32) -> MessageId {
    MessageId::new(format!("attempt-1-agent-{turn}"))
}

// ---------------------------------------------------------------------------
// Basic execution
// ---------------------------------------------------------------------------

/// A text-only turn completes with the exact canonical trace.
#[tokio::test]
async fn text_execution_completes_with_exact_trace() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "hello")),
        FakeStep::Emit(text(0, " world")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    let expected = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: AttemptId::new("attempt-1"),
        },
        RuntimeEvent::TurnStarted,
        RuntimeEvent::ModelRequestStarted {
            owner: rustx::model::ModelRequestOwner::Agent {
                identity: rustx::model::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            model: "fake-model".to_owned(),
        },
        // Assistant streaming assembly is not an Event Journal fact
        // (Issue #108); it lives in the durable publication plane, which the
        // release-trace assertion below covers.
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx::model::ModelRequestOwner::Agent {
                identity: rustx::model::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            finish_reason: ModelFinishReason::Stop,
            usage: None,
            generation: None,
        },
        RuntimeEvent::AssistantMessageCommitted {
            aborted: false,
            message_id: assistant_message_id(1),
        },
        RuntimeEvent::TurnCompleted,
        RuntimeEvent::AttemptCompleted {
            attempt_id: AttemptId::new("attempt-1"),
            finish_reason: ModelFinishReason::Stop,
        },
    ];
    assert_trace(&result.event_history, &expected);
    assert_single_terminal(&result.event_history);
    assert_eq!(
        result.publication_frames.len(),
        0,
        "the complete final output uses its canonical receipt"
    );
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    let MessageBlock::Assistant(assistant) = result.messages().last().expect("Assistant message")
    else {
        panic!("final message must be an Assistant message");
    };
    let AssistantContentBlock::Text(block) = &assistant.content[0] else {
        panic!("final message must contain text");
    };
    assert_eq!(block.text, "hello world");
    assert_eq!(
        result.canonical_notifications,
        vec![MessageBlock::Assistant(assistant.clone())]
    );
}

/// Several deltas across blocks assemble in stream order.
#[tokio::test]
async fn several_deltas_assemble_in_stream_order() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "a")),
        FakeStep::Emit(text(1, "b")),
        FakeStep::Emit(text(0, "c")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    assert_eq!(
        result.publication_frames,
        [] as [crate::publication::frame::PublicationFrame; 0]
    );
    assert_eq!(
        result.canonical_notifications,
        vec![result.messages().last().unwrap().clone()],
        "the complete ordered blocks reach the actual canonical notification seam"
    );
    let MessageBlock::Assistant(assistant) = result.messages().last().expect("Assistant message")
    else {
        panic!("final message must be an Assistant message");
    };
    let texts: Vec<&str> = assistant
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantContentBlock::Text(block) => Some(block.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["ac", "b"], "blocks assemble in index order");
}

/// A model failure before any content fails the attempt without committing
/// a message.
#[tokio::test]
async fn model_failure_before_content_fails_attempt() {
    let model = fake(vec![vec![FakeStep::Emit(fail(
        rustx::model::ModelErrorKind::Timeout,
        "timed out",
    ))]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    let error = rustx::model::ModelError {
        kind: rustx::model::ModelErrorKind::Timeout,
        message: "timed out".to_owned(),
        retry_disposition: rustx::model::error::ModelRetryDisposition::Never,
        retry_after_ms: None,
        provider_code: None,
        context_overflow: None,
        malformed_tool_proposal: None,
        timeout_phase: None,
        generation: None,
    };
    let expected = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: AttemptId::new("attempt-1"),
        },
        RuntimeEvent::TurnStarted,
        RuntimeEvent::ModelRequestStarted {
            owner: rustx::model::ModelRequestOwner::Agent {
                identity: rustx::model::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            model: "fake-model".to_owned(),
        },
        RuntimeEvent::ModelRequestFailed {
            owner: rustx::model::ModelRequestOwner::Agent {
                identity: rustx::model::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            error: error.clone(),
            usage: None,
            generation: None,
        },
        RuntimeEvent::AttemptFailed {
            attempt_id: AttemptId::new("attempt-1"),
            error: AttemptFailure::Model { error },
        },
    ];
    assert_trace(&result.event_history, &expected);
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Failed {
            error: AttemptFailure::Model {
                error: rustx::model::ModelError {
                    kind: rustx::model::ModelErrorKind::Timeout,
                    message: "timed out".to_owned(),
                    retry_disposition: rustx::model::error::ModelRetryDisposition::Never,
                    retry_after_ms: None,
                    provider_code: None,
                    context_overflow: None,
                    malformed_tool_proposal: None,
                    timeout_phase: None,
                    generation: None,
                },
            },
        },
    );
    assert_eq!(
        result.messages().len(),
        1,
        "no Assistant message is committed from a failed turn"
    );
}

/// A failure retains buffered output as an aborted reply before the first checkpoint.
#[tokio::test]
async fn model_failure_before_publication_checkpoint_retains_buffered_output() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "partial")),
        FakeStep::Emit(fail(
            rustx::model::ModelErrorKind::ProviderError,
            "stream broke",
        )),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    assert_eq!(result.released_publication_text(), "");
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestCompleted { .. })),
        "a mid-stream failure has no provider outcome (P)"
    );
    assert_single_terminal(&result.event_history);
    assert!(matches!(
        result.outcome,
        AttemptOutcome::Failed {
            error: AttemptFailure::Model { .. }
        }
    ));
    assert!(
        matches!(result.messages(), [MessageBlock::User(_), MessageBlock::Assistant(reply)]
        if reply.aborted && matches!(reply.content.as_slice(),
            [AssistantContentBlock::Text(partial)] if partial.text == "partial"))
    );
}

/// Every scenario ends with exactly one terminal event.
#[tokio::test]
async fn exactly_one_terminal_event_across_scenarios() {
    let scenarios: Vec<Vec<Vec<FakeStep>>> = vec![
        vec![vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ]],
        vec![vec![FakeStep::Emit(fail(
            rustx::model::ModelErrorKind::RateLimit,
            "nope",
        ))]],
        vec![vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "hi")),
            FakeStep::Emit(fail(rustx::model::ModelErrorKind::Authentication, "nope")),
        ]],
    ];
    for script in scenarios {
        let model = fake(script);
        let tools = ToolRegistry::new();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let result = run(&model, tools, &cancellation).await;
        assert_single_terminal(&result.event_history);
    }
}

// ---------------------------------------------------------------------------
// Ordering
// ---------------------------------------------------------------------------

/// No runtime event follows the completed terminal event (asserted by
/// `assert_single_terminal` over a full trace).
#[tokio::test]
async fn no_events_after_completed_terminal() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "done")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;
    assert_single_terminal(&result.event_history);
    assert_eq!(
        result.event_history.len(),
        7,
        "exact event count of a text turn: streaming assembly is no longer journalled"
    );
}

/// A tool turn's calls execute in block order.
#[tokio::test]
async fn tool_calls_execute_in_block_order() {
    let calls = [
        ScriptedCall {
            id: "call-a",
            tool_id: "tool-alpha",
            name: "alpha",
            arguments: serde_json::json!({"n": 1}),
        },
        ScriptedCall {
            id: "call-b",
            tool_id: "tool-beta",
            name: "beta",
            arguments: serde_json::json!({"n": 2}),
        },
        ScriptedCall {
            id: "call-c",
            tool_id: "tool-alpha",
            name: "alpha",
            arguments: serde_json::json!({"n": 3}),
        },
    ];
    let mut turn_one = vec![FakeStep::Emit(started())];
    for (index, call) in calls.iter().enumerate() {
        for event in tool_call_events(u32::try_from(index).expect("block index"), call) {
            turn_one.push(FakeStep::Emit(event));
        }
    }
    turn_one.push(FakeStep::Emit(done(ModelFinishReason::ToolCalls)));
    let model = fake(vec![
        turn_one,
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "done")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);

    let mut tools = ToolRegistry::new();
    FakeTool::new(
        common::tool("alpha", "tool-alpha"),
        success_result("alpha ok"),
    )
    .register(&mut tools);
    FakeTool::new(common::tool("beta", "tool-beta"), success_result("beta ok"))
        .register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    let executed: Vec<(String, String)> = result
        .event_history
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id,
                tool_id,
                ..
            } => Some((tool_call_id.to_string(), tool_id.to_string())),
            _ => None,
        })
        .collect();
    assert_eq!(
        executed,
        vec![
            ("call-a".to_owned(), "tool-alpha".to_owned()),
            ("call-b".to_owned(), "tool-beta".to_owned()),
            ("call-c".to_owned(), "tool-alpha".to_owned()),
        ],
        "tool calls execute in block order"
    );
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
}

/// The continuation request starts only after every tool of the turn
/// completed.
#[tokio::test]
async fn continuation_starts_after_tool_completion() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({"path": "."}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "done")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let mut tools = ToolRegistry::new();
    FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("ok")).register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    let last_completion = result
        .event_history
        .iter()
        .rposition(|event| matches!(event, RuntimeEvent::ToolExecutionCompleted { .. }))
        .expect("tool completion recorded");
    let continuation_start = result
        .event_history
        .iter()
        .skip(last_completion + 1)
        .position(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
        .map(|offset| offset + last_completion + 1)
        .expect("continuation starts after completion");
    assert_eq!(model.requests().len(), 2, "exactly two model invocations");
    assert!(continuation_start > last_completion);
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
}

// ---------------------------------------------------------------------------
// Tool lifecycle
// ---------------------------------------------------------------------------

/// The exact expected trace of one tool call followed by a continuation.
fn expected_single_tool_trace() -> Vec<RuntimeEvent> {
    vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: AttemptId::new("attempt-1"),
        },
        RuntimeEvent::TurnStarted,
        RuntimeEvent::ModelRequestStarted {
            owner: rustx::model::ModelRequestOwner::Agent {
                identity: rustx::model::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            model: "fake-model".to_owned(),
        },
        // The model's tool-call *proposal* streams through the publication
        // plane; the Event Journal records only the Tool Plane execution
        // facts below.
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx::model::ModelRequestOwner::Agent {
                identity: rustx::model::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
            generation: None,
        },
        RuntimeEvent::AssistantMessageCommitted {
            aborted: false,
            message_id: assistant_message_id(1),
        },
        RuntimeEvent::ToolCallRequested {
            tool_call_id: ToolCallId::new("call-1"),
            tool_id: ToolId::new("tool-alpha"),
        },
        RuntimeEvent::ToolExecutionStarted {
            tool_call_id: ToolCallId::new("call-1"),
            tool_id: ToolId::new("tool-alpha"),
        },
        RuntimeEvent::ToolExecutionCompleted {
            tool_call_id: ToolCallId::new("call-1"),
            tool_id: ToolId::new("tool-alpha"),
            result: success_result("listed").into(),
        },
        RuntimeEvent::ToolMessageCommitted {
            message_id: MessageId::new("attempt-1-tool-1-0"),
            tool_call_id: ToolCallId::new("call-1"),
        },
        RuntimeEvent::TurnCompleted,
        RuntimeEvent::TurnStarted,
        RuntimeEvent::ModelRequestStarted {
            owner: rustx::model::ModelRequestOwner::Agent {
                identity: rustx::model::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("2"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:2:0"),
            model: "fake-model".to_owned(),
        },
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx::model::ModelRequestOwner::Agent {
                identity: rustx::model::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("2"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:2:0"),
            finish_reason: ModelFinishReason::Stop,
            usage: None,
            generation: None,
        },
        RuntimeEvent::AssistantMessageCommitted {
            aborted: false,
            message_id: assistant_message_id(2),
        },
        RuntimeEvent::TurnCompleted,
        RuntimeEvent::AttemptCompleted {
            attempt_id: AttemptId::new("attempt-1"),
            finish_reason: ModelFinishReason::Stop,
        },
    ]
}

/// One tool call, its result, and the model continuation complete the
/// attempt.
#[tokio::test]
async fn single_tool_call_then_continuation() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({"path": "."}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "done")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tool = FakeTool::new(
        common::tool("alpha", "tool-alpha"),
        success_result("listed"),
    );
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    assert_trace(&result.event_history, &expected_single_tool_trace());
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(
        result.messages().len(),
        4,
        "input + two Assistant messages + tool message"
    );
    assert!(matches!(result.messages()[1], MessageBlock::Assistant(_)));
    assert!(matches!(result.messages()[2], MessageBlock::Tool(_)));
    assert!(matches!(result.messages()[3], MessageBlock::Assistant(_)));
}

/// The tool receives the exact canonical arguments.
#[tokio::test]
async fn tool_receives_exact_canonical_arguments() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({"path": ".", "options": {"recursive": true}}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tool = FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("ok"));
    let mut calls = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    let received = calls.borrow_and_update().clone();
    assert_eq!(received.len(), 1, "the tool was called exactly once");
    assert_eq!(
        received[0].arguments,
        serde_json::json!({"path": ".", "options": {"recursive": true}}),
        "the tool receives the exact canonical arguments"
    );
    assert_eq!(received[0].tool_name, "alpha");
    assert_eq!(received[0].tool_id, ToolId::new("tool-alpha"));
    assert_eq!(
        received[0].id.canonical_call_id(),
        Some(&ToolCallId::new("call-1"))
    );
    assert_single_terminal(&result.event_history);
}

/// The tool result is passed back to the model without fabricated data.
#[tokio::test]
async fn tool_result_passed_back_verbatim() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let expected_result = success_result("exact output");
    let tool = FakeTool::new(common::tool("alpha", "tool-alpha"), expected_result.clone());
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let _ = run(&model, tools, &cancellation).await;

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let rustx::model::ModelInputMessage::Canonical(MessageBlock::Tool(tool_message)) =
        &requests[1].messages[2]
    else {
        panic!("second request must contain the tool message");
    };
    assert_eq!(
        tool_message.result.as_ref(),
        &expected_result,
        "result passed back verbatim"
    );
    assert_eq!(tool_message.tool_call_id, ToolCallId::new("call-1"));
}

/// An undeclared tool is attributable, so it settles in band as a failed
/// `ToolResult`: the Assistant tool turn commits, nothing executes, and the
/// model gets another turn to correct itself.
#[tokio::test]
async fn unknown_tool_settles_in_band_and_the_model_continues() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-missing",
        name: "missing",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "recovered")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    assert_single_terminal(&result.event_history);
    assert!(
        result.event_history.iter().all(|event| {
            !matches!(
                event,
                RuntimeEvent::ToolExecutionStarted { .. }
                    | RuntimeEvent::ToolExecutionCompleted { .. }
                    | RuntimeEvent::ToolExecutionFailed { .. }
            )
        }),
        "an undeclared tool must never produce a tool-execution event"
    );
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(
        result.terminal_state,
        ExecutionState::Completed,
        "the machine settles completed after the in-band correction"
    );
    assert_eq!(
        model.requests().len(),
        2,
        "the failed result is passed back for another model turn"
    );
    let messages = result.messages();
    assert_eq!(
        messages.len(),
        4,
        "input, Assistant tool call, failed ToolResult, corrected answer"
    );
    let MessageBlock::Assistant(tool_turn) = &messages[1] else {
        panic!("the tool turn commits as an Assistant message");
    };
    assert!(!tool_turn.aborted);
    assert!(matches!(
        tool_turn.content.as_slice(),
        [AssistantContentBlock::ToolCall(call)] if call.name == "missing"
    ));
    let MessageBlock::Tool(settled) = &messages[2] else {
        panic!("the undeclared call settles as a ToolResult");
    };
    let ToolExecutionStatus::Failed { error } = &settled.result.status else {
        panic!("the undeclared call must fail");
    };
    assert!(error.contains("is not declared"), "{error}");
    assert_eq!(
        assistant_texts(&result),
        vec![String::new(), "recovered".to_owned()]
    );
}

/// A malformed call's provider text must not become lineage authority. The
/// fork keeps the canonical `{}` placeholder and its recorded error, while a
/// valid sibling call keeps the exact raw JSON needed for provider replay.
#[tokio::test]
async fn malformed_tool_arguments_survive_session_fork_with_valid_raw_text() {
    let conversation = "conv_36524fd8-f674-7fc2-8125-06d01fee0e18";
    let store = Arc::new(
        SqliteConversationStore::in_memory(ConversationId::new(conversation))
            .expect("in-memory source store"),
    );
    let fixture = common::tool_runtime_with_store(conversation, Some(store.clone()));
    let tool_runtime: rustx::tools::runtime::ConversationToolRuntime = (*fixture).clone();

    let bad_raw = "{\"path\":\"broken.txt\"";
    let bad_start = ToolCallStart {
        id: ToolCallId::new("call-bad-fork"),
        tool_id: ToolId::new("tool-write"),
        name: "write_file".to_owned(),
    };
    let bad = rustx::model::adapter::proposal::accept_tool_call_arguments(&bad_start, bad_raw);
    assert!(bad.arguments_error.is_some());

    let valid_arguments = common::tool_call_envelope(serde_json::json!({"path": "valid.txt"}));
    let valid_raw = serde_json::to_string(&valid_arguments).expect("valid arguments serialize");
    let valid_start = ToolCallStart {
        id: ToolCallId::new("call-valid-fork"),
        tool_id: ToolId::new("tool-write"),
        name: "write_file".to_owned(),
    };
    let valid = ToolCall {
        id: valid_start.id.clone(),
        tool_id: valid_start.tool_id.clone(),
        name: valid_start.name.clone(),
        arguments: valid_arguments.clone(),
        arguments_error: None,
    };

    let bad_split = bad_raw.len() / 2;
    let valid_split = valid_raw.len() / 2;
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(ModelEvent::ToolCallStarted {
                block_index: ContentBlockIndex::new(0),
                call: bad_start,
            }),
            FakeStep::Emit(ModelEvent::ToolCallArgumentsDelta {
                block_index: ContentBlockIndex::new(0),
                call_id: bad.id.clone(),
                arguments_delta: bad_raw[..bad_split].to_owned(),
            }),
            FakeStep::Emit(ModelEvent::ToolCallArgumentsDelta {
                block_index: ContentBlockIndex::new(0),
                call_id: bad.id.clone(),
                arguments_delta: bad_raw[bad_split..].to_owned(),
            }),
            FakeStep::Emit(ModelEvent::ToolCallCompleted {
                block_index: ContentBlockIndex::new(0),
                call: bad.clone(),
            }),
            FakeStep::Emit(ModelEvent::ToolCallStarted {
                block_index: ContentBlockIndex::new(1),
                call: valid_start,
            }),
            FakeStep::Emit(ModelEvent::ToolCallArgumentsDelta {
                block_index: ContentBlockIndex::new(1),
                call_id: valid.id.clone(),
                arguments_delta: valid_raw[..valid_split].to_owned(),
            }),
            FakeStep::Emit(ModelEvent::ToolCallArgumentsDelta {
                block_index: ContentBlockIndex::new(1),
                call_id: valid.id.clone(),
                arguments_delta: valid_raw[valid_split..].to_owned(),
            }),
            FakeStep::Emit(ModelEvent::ToolCallCompleted {
                block_index: ContentBlockIndex::new(1),
                call: valid.clone(),
            }),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "recovered")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);

    let tool = FakeTool::new(
        common::tool("write_file", "tool-write"),
        success_result("ok"),
    );
    let mut calls_seen = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        request("attempt-fork", &model),
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        runtime(&model),
        &tool_runtime,
        rustx::agent::AttemptLifecycle::inert(),
    )
    .expect("conversation identity matches the tool runtime")
    .run()
    .await;

    let audit = common::durable_agent_result(result, store.as_ref());
    assert_outcome(
        &audit,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(
        calls_seen.borrow_and_update().len(),
        1,
        "the valid sibling still executes"
    );

    let frozen = store
        .read_lineage_cut(store.load_head().expect("source head").revision)
        .expect("lineage cut");
    let assistant = frozen
        .canonical
        .iter()
        .find_map(|message| match message {
            MessageBlock::Assistant(assistant)
                if assistant
                    .content
                    .iter()
                    .any(|block| matches!(block, AssistantContentBlock::ToolCall(_))) =>
            {
                Some(assistant)
            }
            _ => None,
        })
        .expect("the accepted tool turn");
    let calls = assistant
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantContentBlock::ToolCall(call) => Some(call),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].arguments, serde_json::json!({}));
    assert!(calls[0].arguments_error.is_some());
    assert_eq!(calls[1].arguments, valid_arguments);

    assert_eq!(
        frozen.raw_tool_arguments.len(),
        1,
        "only the valid call retains provider raw text"
    );
    assert_eq!(frozen.raw_tool_arguments[0].block_index.get(), 1);
    assert_eq!(
        frozen.raw_tool_arguments[0].bytes.as_slice(),
        valid_raw.as_bytes()
    );

    let destination_id = ConversationId::generate();
    let seed = rustx::durable::lineage_remap::remap_seed(
        &destination_id,
        &frozen.canonical,
        &frozen.surface_history,
        &frozen.completed_responses,
        &frozen.turns,
        &frozen.raw_tool_arguments,
    )
    .expect("a malformed call must not poison lineage raw arguments");
    assert_eq!(seed.raw_tool_arguments().len(), 1);
    assert_eq!(
        seed.raw_tool_arguments()[0].bytes.as_slice(),
        valid_raw.as_bytes()
    );

    let destination = SqliteConversationStore::in_memory(destination_id).expect("fork store");
    destination
        .initialize_lineage(&seed)
        .expect("fork accepts the lineage");
    let forked = destination.load_canonical().expect("forked canonical");
    let forked_assistant = forked
        .iter()
        .find_map(|message| match message {
            MessageBlock::Assistant(assistant)
                if assistant
                    .content
                    .iter()
                    .any(|block| matches!(block, AssistantContentBlock::ToolCall(_))) =>
            {
                Some(assistant)
            }
            _ => None,
        })
        .expect("forked tool turn");
    let forked_calls = forked_assistant
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantContentBlock::ToolCall(call) => Some(call),
            _ => None,
        })
        .collect::<Vec<_>>();
    let forked_bad = forked_calls
        .iter()
        .find(|call| call.id == ToolCallId::new("call-bad-fork"))
        .expect("forked malformed call");
    assert_eq!(forked_bad.arguments, serde_json::json!({}));
    assert_eq!(forked_bad.arguments_error, bad.arguments_error);
    let forked_valid = forked_calls
        .iter()
        .find(|call| call.id == ToolCallId::new("call-valid-fork"))
        .expect("forked valid call");
    assert_eq!(forked_valid.arguments, valid_arguments);
    assert_eq!(forked_valid.arguments_error, None);
    let forked_cut = destination
        .read_lineage_cut(destination.load_head().expect("fork head").revision)
        .expect("forked lineage cut");
    assert_eq!(forked_cut.raw_tool_arguments.len(), 1);
    assert_eq!(forked_cut.raw_tool_arguments[0].block_index.get(), 1);
    assert_eq!(
        forked_cut.raw_tool_arguments[0].bytes.as_slice(),
        valid_raw.as_bytes()
    );
}

/// A failing tool produces a normalized failed result that is passed back
/// to the model; the attempt continues.
#[tokio::test]
async fn tool_execution_failure_is_passed_back_and_continues() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "recovered")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let failed = failed_result("boom");
    let tool = FakeTool::new(common::tool("alpha", "tool-alpha"), failed.clone());
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let rustx::model::ModelInputMessage::Canonical(MessageBlock::Tool(tool_message)) =
        &requests[1].messages[2]
    else {
        panic!("continuation must carry the failed tool result");
    };
    assert_eq!(
        tool_message.result.as_ref(),
        &failed,
        "failed result passed back verbatim"
    );
    assert!(
        matches!(
            tool_message.result.status,
            rustx::tools::types::ToolExecutionStatus::Failed { .. }
        ),
        "failure status preserved, never flattened into text"
    );
}

/// Multiple ordered tool calls in one turn execute and continue once.
#[tokio::test]
async fn multiple_ordered_tool_calls_continue_once() {
    let first = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({"x": 1}),
    };
    let second = ScriptedCall {
        id: "call-2",
        tool_id: "tool-beta",
        name: "beta",
        arguments: serde_json::json!({"y": 2}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &first)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &first)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &first)[2].clone()),
            FakeStep::Emit(tool_call_events(1, &second)[0].clone()),
            FakeStep::Emit(tool_call_events(1, &second)[1].clone()),
            FakeStep::Emit(tool_call_events(1, &second)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "done")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let mut tools = ToolRegistry::new();
    FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("a")).register(&mut tools);
    FakeTool::new(common::tool("beta", "tool-beta"), success_result("b")).register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    let requests = model.requests();
    assert_eq!(requests.len(), 2, "one continuation after the batch");
    let tool_messages: Vec<&MessageBlock> = requests[1]
        .messages
        .iter()
        .filter_map(|block| match block {
            rustx::model::ModelInputMessage::Canonical(message @ MessageBlock::Tool(_)) => {
                Some(message)
            }
            _ => None,
        })
        .collect();
    assert_eq!(tool_messages.len(), 2, "both results in the continuation");
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
}

// ---------------------------------------------------------------------------
// Cancellation
// ---------------------------------------------------------------------------

/// The generic Agent Loop checkpoint applies before the first model turn:
/// cancellation already observable at `run()` start settles cancelled with
/// zero `TurnStarted`, zero `ModelRequestStarted`, and zero adapter
/// requests, the single `AttemptCancelled` terminal is last, and the
/// cancellation reason is preserved.
#[tokio::test]
async fn cancellation_before_start_settles_cancelled() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    cancellation.cancel();
    let result = run(&model, tools, &cancellation).await;

    assert_eq!(
        model.requests().len(),
        0,
        "no model request before cancellation"
    );
    let expected = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: AttemptId::new("attempt-1"),
        },
        RuntimeEvent::AttemptCancelled {
            attempt_id: AttemptId::new("attempt-1"),
            reason: CancellationReason::UserRequested,
        },
    ];
    assert_trace(&result.event_history, &expected);
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Cancelled {
            reason: CancellationReason::UserRequested,
        },
    );
}

/// Cancellation retains streamed text as an aborted reply before settlement.
#[tokio::test]
async fn cancellation_during_generation_after_partial_text() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "partial")),
        FakeStep::ParkUntilCancelled,
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let mut emitted = model.emitted();
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        emitted
            .wait_for(|count| *count >= 2)
            .await
            .expect("emitted");
        controller_cancellation.cancel();
    });
    let result = run(&model, tools, &cancellation).await;
    controller.await.expect("controller task");

    assert_eq!(
        model.requests().len(),
        1,
        "no continuation after cancellation"
    );
    let expected = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: AttemptId::new("attempt-1"),
        },
        RuntimeEvent::TurnStarted,
        RuntimeEvent::ModelRequestStarted {
            owner: rustx::model::ModelRequestOwner::Agent {
                identity: rustx::model::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            model: "fake-model".to_owned(),
        },
        RuntimeEvent::AssistantMessageCommitted {
            aborted: true,
            message_id: MessageId::new("attempt-1-agent-1"),
        },
        RuntimeEvent::AttemptCancelled {
            attempt_id: AttemptId::new("attempt-1"),
            reason: CancellationReason::UserRequested,
        },
    ];
    assert_trace(&result.event_history, &expected);
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Cancelled {
            reason: CancellationReason::UserRequested,
        },
    );
    assert!(
        matches!(result.messages(), [MessageBlock::User(_), MessageBlock::Assistant(reply)]
        if reply.aborted && matches!(reply.content.as_slice(),
            [AssistantContentBlock::Text(partial)] if partial.text == "partial"))
    );
}

/// The exact trace of a tool call interrupted by cancellation.
/// Cancellation interrupts waiting for a tool with structural settlement:
/// the parked foreground execution observes the attempt signal and settles
/// as cancelled, the cancelled result slot is committed as a canonical tool
/// message, and only then does the attempt settle cancelled. The batch is
/// structurally complete exactly once.
#[tokio::test]
async fn cancellation_interrupts_waiting_for_tool() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
        FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
        FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
        FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
    ]]);
    // The parked tool is never released: `run()` must terminate without the
    // tool voluntarily returning.
    let (tool, _never_released) =
        FakeTool::parking(common::tool("alpha", "tool-alpha"), success_result("late"));
    let mut tool_started = tool.started();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut tool_started, "tool started").await;
        controller_cancellation.cancel();
    });
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run(&model, tools, &cancellation),
    )
    .await
    .expect("run must terminate without the tool returning");
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    let terminal = result.event_history.last().expect("terminal event");
    assert!(matches!(terminal, RuntimeEvent::AttemptCancelled { .. }));
    assert!(
        result
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ToolExecutionCompleted { .. }))
            .count()
            == 1,
        "the interrupted execution still settles exactly once with a cancelled result"
    );
    let completed = result
        .event_history
        .iter()
        .find_map(|event| match event {
            RuntimeEvent::ToolExecutionCompleted { result, .. } => Some(result.clone()),
            _ => None,
        })
        .expect("one completion");
    assert_eq!(
        completed.status,
        ToolExecutionStatus::Cancelled {
            reason: CancellationReason::UserRequested,
            phase: rustx::tools::types::ToolCancellationPhase::DuringExecution,
        },
        "the committed result slot is a cancelled result"
    );
    assert!(
        result
            .event_history
            .iter()
            .position(|event| matches!(event, RuntimeEvent::TurnCompleted))
            .is_some_and(|position| position < result.event_history.len() - 1),
        "the structurally complete batch commits before the terminal event"
    );
    assert_eq!(
        model.requests().len(),
        1,
        "no continuation starts after cancellation"
    );
    let tool_messages: Vec<&MessageBlock> = result
        .messages()
        .iter()
        .filter(|message| matches!(message, MessageBlock::Tool(_)))
        .collect();
    assert_eq!(
        tool_messages.len(),
        1,
        "the cancelled result slot is committed as exactly one tool message"
    );
    assert!(
        !matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "cancellation never completes"
    );
    assert_outcome(
        &result,
        &AttemptOutcome::Cancelled {
            reason: CancellationReason::UserRequested,
        },
    );
    assert_eq!(
        result.terminal_state,
        ExecutionState::Failed,
        "cancellation settles the machine through the failure path"
    );
}

/// Cancellation while waiting for a later tool call of the batch: earlier
/// results stay recorded, the pending foreground execution settles as
/// cancelled, and the structurally complete result batch commits in original
/// model call order before the attempt settles cancelled.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn cancellation_interrupts_later_tool_call() {
    let first = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({"n": 1}),
    };
    let second = ScriptedCall {
        id: "call-2",
        tool_id: "tool-beta",
        name: "beta",
        arguments: serde_json::json!({"n": 2}),
    };
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(tool_call_events(0, &first)[0].clone()),
        FakeStep::Emit(tool_call_events(0, &first)[1].clone()),
        FakeStep::Emit(tool_call_events(0, &first)[2].clone()),
        FakeStep::Emit(tool_call_events(1, &second)[0].clone()),
        FakeStep::Emit(tool_call_events(1, &second)[1].clone()),
        FakeStep::Emit(tool_call_events(1, &second)[2].clone()),
        FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
    ]]);
    let first_tool = FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("a"));
    let (second_tool, _never_released) =
        FakeTool::parking(common::tool("beta", "tool-beta"), success_result("b"));
    let mut second_started = second_tool.started();
    let mut tools = ToolRegistry::new();
    first_tool.register(&mut tools);
    second_tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut second_started, "second tool started").await;
        controller_cancellation.cancel();
    });
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run(&model, tools, &cancellation),
    )
    .await
    .expect("run must terminate without the second tool returning");
    controller.await.expect("controller task");

    let executed: Vec<&str> = result
        .event_history
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. } => {
                Some(tool_call_id.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        executed,
        vec!["call-1", "call-2"],
        "both executions settle exactly once; the second settles as cancelled"
    );
    let second_result = result
        .event_history
        .iter()
        .find_map(|event| match event {
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id,
                result,
                ..
            } if tool_call_id.as_str() == "call-2" => Some(result.clone()),
            _ => None,
        })
        .expect("call-2 completion");
    assert_eq!(
        second_result.status,
        ToolExecutionStatus::Cancelled {
            reason: CancellationReason::UserRequested,
            phase: rustx::tools::types::ToolCancellationPhase::DuringExecution,
        },
        "the later call receives a cancelled result slot"
    );
    assert_single_terminal(&result.event_history);
    assert!(matches!(
        result.event_history.last(),
        Some(RuntimeEvent::AttemptCancelled { .. })
    ));
    let tool_messages: Vec<&MessageBlock> = result
        .messages()
        .iter()
        .filter(|message| matches!(message, MessageBlock::Tool(_)))
        .collect();
    assert_eq!(
        tool_messages.len(),
        2,
        "both result slots commit as canonical tool messages"
    );
    let call_ids: Vec<&str> = tool_messages
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool.tool_call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        call_ids,
        vec!["call-1", "call-2"],
        "canonical tool messages commit in original model call order"
    );
    assert_eq!(
        model.requests().len(),
        1,
        "no continuation after cancellation"
    );
    assert_eq!(
        result.terminal_state,
        ExecutionState::Failed,
        "the machine settles failed from WaitingForTool"
    );
}

/// Cancellation during continuation generation settles cancelled after the
/// second model request started.
#[tokio::test]
async fn cancellation_during_continuation_generation() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "continuation ")),
            FakeStep::ParkUntilCancelled,
        ],
    ]);
    let tool = FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("ok"));
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let mut emitted = model.emitted();
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        emitted
            .wait_for(|count| *count >= 7)
            .await
            .expect("continuation deltas");
        controller_cancellation.cancel();
    });
    let result = run(&model, tools, &cancellation).await;
    controller.await.expect("controller task");

    assert_eq!(
        model.requests().len(),
        2,
        "the continuation request was sent"
    );
    assert_single_terminal(&result.event_history);
    assert!(matches!(
        result.event_history.last(),
        Some(RuntimeEvent::AttemptCancelled { .. })
    ));

    assert_outcome(
        &result,
        &AttemptOutcome::Cancelled {
            reason: CancellationReason::UserRequested,
        },
    );
}

/// Cancellation never produces a completed outcome.
#[tokio::test]
async fn cancellation_never_results_in_completed() {
    for reason in [
        CancellationReason::UserRequested,
        CancellationReason::RuntimeShutdown,
        CancellationReason::ParentCancelled,
    ] {
        let model = fake(vec![vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "hi")),
            FakeStep::ParkUntilCancelled,
        ]]);
        let tools = ToolRegistry::new();
        let cancellation = AgentCancellation::new(reason);
        let mut emitted = model.emitted();
        let controller_cancellation = cancellation.clone();
        let controller = tokio::spawn(async move {
            emitted
                .wait_for(|count| *count >= 2)
                .await
                .expect("emitted");
            controller_cancellation.cancel();
        });
        let result = run(&model, tools, &cancellation).await;
        controller.await.expect("controller task");
        assert_single_terminal(&result.event_history);
        assert!(
            !matches!(result.outcome, AttemptOutcome::Completed { .. }),
            "cancellation must never complete"
        );
        assert_eq!(
            result.outcome,
            AttemptOutcome::Cancelled { reason },
            "the reported reason is the attempt's reason"
        );
    }
}

// ---------------------------------------------------------------------------
// Continuation
// ---------------------------------------------------------------------------

/// The provider continuation state propagates losslessly into the next
/// request and onto the committed reasoning block.
#[tokio::test]
async fn continuation_state_propagates_losslessly() {
    let state = ProviderContinuationState::Anthropic(AnthropicContinuation {
        opaque: serde_json::json!({"type":"thinking", "thinking":"Thinking.", "signature": "sig-1", "opaque": [1, 2, 3]}).into(),
    });
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(reasoning(0, "Thinking.")),
            FakeStep::Emit(ModelEvent::ContinuationState {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                state: state.clone(),
            }),
            FakeStep::Emit(tool_call_events(1, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(1, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(1, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tool = FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("ok"));
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = Box::pin(run_request(
        native_request(
            &model,
            rustx::model::ModelProtocol::AnthropicMessages,
            false,
        ),
        tools,
        &cancellation,
    ))
    .await;

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].continuation,
        Some(state.clone()),
        "the boundary continuation state is propagated losslessly"
    );
    let MessageBlock::Assistant(assistant) = &result.messages()[1] else {
        panic!("first committed message must be the Assistant message");
    };
    let AssistantContentBlock::Reasoning(reasoning) = &assistant.content[0] else {
        panic!("first block must be a reasoning block");
    };
    assert_eq!(
        reasoning.provider_state,
        Some(state),
        "state attached to its block"
    );
}

/// Opaque continuation state passes through without inspection.
#[tokio::test]
async fn opaque_continuation_is_never_inspected() {
    let state = ProviderContinuationState::OpenAiResponses(
        OpenAiResponsesContinuation::Stateless {
            items: vec![
                serde_json::json!({
                    "type": "reasoning",
                    "id": "rs_1",
                    "summary": [],
                    "encrypted_content": "opaque-bytes"
                }),
                serde_json::json!({"type":"function_call", "id":"fc_1", "call_id":"call-1", "name":"alpha", "arguments":"{\"arguments\":{}}"}),
            ].into(),
        },
    );
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(ModelEvent::ContinuationState {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                state: state.clone(),
            }),
            FakeStep::Emit(tool_call_events(1, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(1, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(1, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tool = FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("ok"));
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = Box::pin(run_request(
        native_request(&model, rustx::model::ModelProtocol::OpenAiResponses, true),
        tools,
        &cancellation,
    ))
    .await;
    assert_eq!(
        model.requests()[1].continuation,
        Some(state),
        "opaque items pass through byte-for-byte"
    );
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
}

/// A model that requires continuation state but receives none fails
/// explicitly; the loop never fabricates the missing state.
#[tokio::test]
async fn missing_required_continuation_fails_explicitly() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![FakeStep::Emit(fail(
            rustx::model::ModelErrorKind::Unsupported,
            "required provider continuation state is missing",
        ))],
    ]);
    let tool = FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("ok"));
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    assert_eq!(
        model.requests()[1].continuation,
        None,
        "the loop passes exactly what the stream reported: nothing"
    );
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Failed {
            error: AttemptFailure::Model {
                error: rustx::model::ModelError {
                    kind: rustx::model::ModelErrorKind::Unsupported,
                    message: "required provider continuation state is missing".to_owned(),
                    retry_disposition: rustx::model::error::ModelRetryDisposition::Never,
                    retry_after_ms: None,
                    provider_code: None,
                    context_overflow: None,
                    malformed_tool_proposal: None,
                    timeout_phase: None,
                    generation: None,
                },
            },
        },
    );
}

/// Reasoning deltas without continuation state stay unadorned; no reasoning
/// state is ever fabricated.
#[tokio::test]
async fn no_reasoning_state_is_fabricated() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(reasoning(0, "Visible reasoning.")),
            FakeStep::Emit(tool_call_events(1, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(1, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(1, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tool = FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("ok"));
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    assert_eq!(
        model.requests()[1].continuation,
        None,
        "no continuation state exists to propagate"
    );
    let MessageBlock::Assistant(assistant) = &result.messages()[1] else {
        panic!("first committed message must be the Assistant message");
    };
    let AssistantContentBlock::Reasoning(reasoning) = &assistant.content[0] else {
        panic!("first block must be a reasoning block");
    };
    assert_eq!(reasoning.text.as_deref(), Some("Visible reasoning."));
    assert_eq!(reasoning.provider_state, None, "no state fabricated");
}

/// An unsupported capability failure (the fallback-block boundary) stays a
/// terminal model failure and never becomes text.
#[tokio::test]
async fn unsupported_capability_stays_terminal_failure() {
    let model = fake(vec![vec![FakeStep::Emit(fail(
        rustx::model::ModelErrorKind::Unsupported,
        "server-side fallback blocks are not supported",
    ))]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Failed {
            error: AttemptFailure::Model {
                error: rustx::model::ModelError {
                    kind: rustx::model::ModelErrorKind::Unsupported,
                    message: "server-side fallback blocks are not supported".to_owned(),
                    retry_disposition: rustx::model::error::ModelRetryDisposition::Never,
                    retry_after_ms: None,
                    provider_code: None,
                    context_overflow: None,
                    malformed_tool_proposal: None,
                    timeout_phase: None,
                    generation: None,
                },
            },
        },
    );
    assert_eq!(
        result.messages().len(),
        1,
        "the failure never becomes a committed message"
    );
}

/// The canonical final usage folds into `ModelRequestCompleted`: the
/// terminal event's reported usage wins, else the latest usage update.
/// Cumulative snapshots are never summed.
#[tokio::test]
async fn usage_folds_updates_and_terminal_usage() {
    let u1 = ModelUsage {
        input_tokens: Some(10),
        output_tokens: Some(5),
        total_tokens: Some(15),
        details: None,
    };
    let u2 = ModelUsage {
        input_tokens: Some(12),
        output_tokens: Some(7),
        total_tokens: Some(19),
        details: None,
    };
    // A: only a usage update, terminal usage absent.
    // B: two updates, terminal usage absent: the latest update wins, never
    //    a sum.
    // C: an update plus terminal reported usage: the terminal usage wins.
    let cases: Vec<(Vec<FakeStep>, Option<ModelUsage>)> = vec![
        (
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(ModelEvent::UsageUpdate { usage: u1.clone() }),
                FakeStep::Emit(text(0, "done")),
                FakeStep::Emit(done(ModelFinishReason::Stop)),
            ],
            Some(u1.clone()),
        ),
        (
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(ModelEvent::UsageUpdate { usage: u1.clone() }),
                FakeStep::Emit(ModelEvent::UsageUpdate { usage: u2.clone() }),
                FakeStep::Emit(done(ModelFinishReason::Stop)),
            ],
            Some(u2.clone()),
        ),
        (
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(ModelEvent::UsageUpdate { usage: u1.clone() }),
                FakeStep::Emit(ModelEvent::Completed {
                    finish_reason: ModelFinishReason::Stop,
                    usage: Some(u2.clone()),
                }),
            ],
            Some(u2.clone()),
        ),
        // A stream with no usage at all reports none.
        (
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(text(0, "done")),
                FakeStep::Emit(done(ModelFinishReason::Stop)),
            ],
            None,
        ),
    ];
    for (script, expected) in cases {
        let model = fake(vec![script]);
        let tools = ToolRegistry::new();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let result = run(&model, tools, &cancellation).await;
        let reported = result
            .event_history
            .iter()
            .find_map(|event| match event {
                RuntimeEvent::ModelRequestCompleted { usage, .. } => Some(usage.clone()),
                _ => None,
            })
            .expect("model request completion event");
        assert_eq!(reported, expected, "folded final usage");
        assert_single_terminal(&result.event_history);
    }
}

/// A refusal is a successful stop: the committed message holds only the
/// refusal block and provisional content is rolled back.
#[tokio::test]
async fn refusal_semantics_preserved() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "I would normally answer, but")),
        FakeStep::Emit(refusal(1, "I cannot comply.")),
        FakeStep::Emit(done(ModelFinishReason::Refusal)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Refusal,
        },
    );
    let MessageBlock::Assistant(assistant) = result.messages().last().expect("Assistant message")
    else {
        panic!("final message must be an Assistant message");
    };
    assert_eq!(
        assistant.content.len(),
        1,
        "provisional content rolled back"
    );
    assert!(
        matches!(
            &assistant.content[0],
            AssistantContentBlock::Refusal(block) if block.text == "I cannot comply."
        ),
        "the refusal block is preserved, never flattened into text"
    );
}

// ---------------------------------------------------------------------------
// Replay
// ---------------------------------------------------------------------------

/// A text-only trace reconstructs `Idle → RunningModel → Completed`.
#[tokio::test]
async fn replay_text_execution() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "hello")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;
    assert_eq!(
        replay_execution_states(&result.event_history).expect("valid trace"),
        vec![
            ExecutionState::Idle,
            ExecutionState::RunningModel,
            ExecutionState::Completed,
        ]
    );
}

/// A tool trace reconstructs
/// `Idle → RunningModel → WaitingForTool → RunningModel → Completed`.
#[tokio::test]
async fn replay_tool_execution() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tool = FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("ok"));
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;
    assert_eq!(
        replay_execution_states(&result.event_history).expect("valid trace"),
        vec![
            ExecutionState::Idle,
            ExecutionState::RunningModel,
            ExecutionState::WaitingForTool,
            ExecutionState::RunningModel,
            ExecutionState::Completed,
        ]
    );
}

/// A failed trace reconstructs `Idle → ... → Failed`.
#[tokio::test]
async fn replay_failed_execution() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "partial")),
        FakeStep::Emit(fail(rustx::model::ModelErrorKind::RateLimit, "nope")),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;
    assert_eq!(
        replay_execution_states(&result.event_history).expect("valid trace"),
        vec![
            ExecutionState::Idle,
            ExecutionState::RunningModel,
            ExecutionState::Failed,
        ]
    );
}

/// A cancelled trace reconstructs `Idle → ... → Failed`.
#[tokio::test]
async fn replay_cancelled_execution() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "partial")),
        FakeStep::ParkUntilCancelled,
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let mut emitted = model.emitted();
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        emitted
            .wait_for(|count| *count >= 2)
            .await
            .expect("emitted");
        controller_cancellation.cancel();
    });
    let result = run(&model, tools, &cancellation).await;
    controller.await.expect("controller task");
    assert_eq!(
        replay_execution_states(&result.event_history).expect("valid trace"),
        vec![
            ExecutionState::Idle,
            ExecutionState::RunningModel,
            ExecutionState::Failed,
        ]
    );
}

/// Identical fixture inputs produce identical event traces and results.
#[tokio::test]
async fn identical_inputs_produce_identical_traces() {
    let script = || {
        vec![vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "hello ")),
            FakeStep::Emit(text(0, "world")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ]]
    };
    let first = fake(script());
    let second = fake(script());
    let tools_first = ToolRegistry::new();
    let tools_second = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result_first = run(&first, tools_first, &cancellation).await;
    let result_second = run(&second, tools_second, &cancellation).await;
    assert_eq!(result_first.event_history, result_second.event_history);
    assert_eq!(result_first.messages(), result_second.messages());
    assert_eq!(result_first.outcome, result_second.outcome);
    assert_eq!(result_first.terminal_state, result_second.terminal_state);
}

/// Successful settlement completes the real state machine exactly once, and
/// the terminal event is always the last recorded event.
#[tokio::test]
async fn successful_settlement_completes_the_machine() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "done")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;
    assert_eq!(
        result.terminal_state,
        ExecutionState::Completed,
        "success settles the machine to Completed"
    );
    assert!(result.terminal_state.is_terminal());
    assert_single_terminal(&result.event_history);
}

/// Model failure settles the real machine to Failed.
#[tokio::test]
async fn model_failure_settles_the_machine_to_failed() {
    let model = fake(vec![vec![FakeStep::Emit(fail(
        rustx::model::ModelErrorKind::Timeout,
        "boom",
    ))]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;
    assert_eq!(
        result.terminal_state,
        ExecutionState::Failed,
        "model failure settles the real machine to Failed"
    );
    assert!(result.terminal_state.is_terminal());
}

/// Runtime contract failure settles the real machine to Failed.
#[tokio::test]
async fn contract_failure_settles_the_machine_to_failed() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "hi")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
        FakeStep::Emit(text(0, "late")),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;
    assert_eq!(
        result.terminal_state,
        ExecutionState::Failed,
        "contract failure settles the real machine to Failed"
    );
    assert!(matches!(
        result.outcome,
        AttemptOutcome::Failed {
            error: AttemptFailure::Runtime {
                error: RuntimeError::ContractViolation { .. }
            }
        }
    ));
}

/// Cancellation from `RunningModel` settles the real machine to Failed.
#[tokio::test]
async fn cancellation_from_running_model_settles_the_machine_to_failed() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "partial")),
        FakeStep::ParkUntilCancelled,
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let mut emitted = model.emitted();
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        emitted
            .wait_for(|count| *count >= 2)
            .await
            .expect("emitted");
        controller_cancellation.cancel();
    });
    let result = run(&model, tools, &cancellation).await;
    controller.await.expect("controller task");
    assert_eq!(
        result.terminal_state,
        ExecutionState::Failed,
        "cancellation from RunningModel settles the real machine to Failed"
    );
    assert!(result.terminal_state.is_terminal());
}

/// Cancellation from `WaitingForTool` settles the real machine to Failed.
#[tokio::test]
async fn cancellation_from_waiting_for_tool_settles_the_machine_to_failed() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let mut tool_turn = vec![FakeStep::Emit(started())];
    tool_turn.extend(tool_call_events(0, &call).into_iter().map(FakeStep::Emit));
    tool_turn.push(FakeStep::Emit(done(ModelFinishReason::ToolCalls)));
    let model = fake(vec![tool_turn]);
    let (tool, _never_released) =
        FakeTool::parking(common::tool("alpha", "tool-alpha"), success_result("late"));
    let mut tool_started = tool.started();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut tool_started, "tool started").await;
        controller_cancellation.cancel();
    });
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run(&model, tools, &cancellation),
    )
    .await
    .expect("run must terminate without the tool returning");
    controller.await.expect("controller task");
    assert_eq!(
        result.terminal_state,
        ExecutionState::Failed,
        "cancellation from WaitingForTool settles the real machine to Failed"
    );
    assert!(result.terminal_state.is_terminal());
}

/// The replay state sequence and the actual state-machine settlement can
/// never diverge: the replay's terminal phase equals the machine settlement
/// for every execution scenario.
#[tokio::test]
async fn replay_settlement_cannot_diverge_from_machine() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let tool_call = vec![
        FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
        FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
        FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
    ];
    let scenarios: Vec<(std::sync::Arc<FakeModel>, ToolRegistry)> = vec![
        // Text execution completes.
        (
            fake(vec![vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(text(0, "done")),
                FakeStep::Emit(done(ModelFinishReason::Stop)),
            ]]),
            ToolRegistry::new(),
        ),
        // Tool execution completes.
        (
            {
                let mut tool_turn = vec![FakeStep::Emit(started())];
                tool_turn.extend(tool_call.clone());
                tool_turn.push(FakeStep::Emit(done(ModelFinishReason::ToolCalls)));
                fake(vec![
                    tool_turn,
                    vec![
                        FakeStep::Emit(started()),
                        FakeStep::Emit(done(ModelFinishReason::Stop)),
                    ],
                ])
            },
            {
                let mut tools = ToolRegistry::new();
                FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("ok"))
                    .register(&mut tools);
                tools
            },
        ),
        // Model failure.
        (
            fake(vec![vec![FakeStep::Emit(fail(
                rustx::model::ModelErrorKind::RateLimit,
                "boom",
            ))]]),
            ToolRegistry::new(),
        ),
        // Contract violation.
        (
            fake(vec![vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(done(ModelFinishReason::Stop)),
                FakeStep::Emit(fail(rustx::model::ModelErrorKind::Timeout, "late")),
            ]]),
            ToolRegistry::new(),
        ),
    ];
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    for (model, tools) in scenarios {
        let result = run(&model, tools, &cancellation).await;
        let replay = replay_execution_states(&result.event_history).expect("valid trace");
        assert_eq!(
            replay.last(),
            Some(&result.terminal_state),
            "replay terminal phase must equal the machine settlement"
        );
        assert!(
            result.terminal_state.is_terminal(),
            "the machine must settle terminally"
        );
    }
}

/// The replay fold rejects invalid event sequences explicitly.
#[test]
fn replay_rejects_invalid_sequences() {
    let attempt_id = AttemptId::new("attempt-1");
    let second_start = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt_id.clone(),
        },
        RuntimeEvent::TurnStarted,
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt_id.clone(),
        },
    ];
    assert!(
        replay_execution_states(&second_start).is_err(),
        "attempt started twice"
    );

    let event_after_terminal = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt_id.clone(),
        },
        RuntimeEvent::AttemptCompleted {
            attempt_id: attempt_id.clone(),
            finish_reason: ModelFinishReason::Stop,
        },
        RuntimeEvent::TurnStarted,
    ];
    assert!(
        replay_execution_states(&event_after_terminal).is_err(),
        "events after the terminal event are rejected"
    );

    let completed_then_failed = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt_id.clone(),
        },
        RuntimeEvent::AttemptCompleted {
            attempt_id: attempt_id.clone(),
            finish_reason: ModelFinishReason::Stop,
        },
        RuntimeEvent::AttemptFailed {
            attempt_id: attempt_id.clone(),
            error: AttemptFailure::Runtime {
                error: RuntimeError::InvalidState {
                    message: "late".to_owned(),
                },
            },
        },
    ];
    assert!(
        replay_execution_states(&completed_then_failed).is_err(),
        "a second terminal outcome is rejected"
    );

    let completion_from_tool_phase = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt_id.clone(),
        },
        RuntimeEvent::ToolExecutionStarted {
            tool_call_id: ToolCallId::new("call-1"),
            tool_id: ToolId::new("tool-a"),
        },
        RuntimeEvent::AttemptCompleted {
            attempt_id: attempt_id.clone(),
            finish_reason: ModelFinishReason::Stop,
        },
    ];
    assert!(
        replay_execution_states(&completion_from_tool_phase).is_err(),
        "completion outside a running-model phase is rejected"
    );
}

#[test]
fn replay_ignores_auxiliary_request_facts() {
    let attempt_id = AttemptId::new("attempt-1");
    let auxiliary_owner = rustx::model::ModelRequestOwner::Auxiliary {
        call_id: rustx::runtime::identity::AuxiliaryCallId::new(
            "aux_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ),
        ordinal: 0,
    };
    let events = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: attempt_id.clone(),
        },
        RuntimeEvent::AttemptCompleted {
            attempt_id,
            finish_reason: ModelFinishReason::Stop,
        },
        RuntimeEvent::ModelRequestStarted {
            owner: auxiliary_owner.clone(),
            request_id: RequestId::new("auxiliary-request"),
            model: "auxiliary-model".to_owned(),
        },
        RuntimeEvent::ModelRequestCompleted {
            owner: auxiliary_owner,
            request_id: RequestId::new("auxiliary-request"),
            finish_reason: ModelFinishReason::Stop,
            usage: None,
            generation: None,
        },
    ];
    assert_eq!(
        replay_execution_states(&events).expect("auxiliary facts are ignored"),
        vec![
            rustx::agent::ExecutionState::Idle,
            rustx::agent::ExecutionState::RunningModel,
            rustx::agent::ExecutionState::Completed,
        ]
    );
}

// ---------------------------------------------------------------------------
// Contract boundaries
// ---------------------------------------------------------------------------

/// Source convention, not a behavior proof: no file under `src/agent/`
/// spells a provider protocol name. This deliberately limited lexical check
/// keeps provider vocabulary out of the kernel source; it cannot see a
/// provider branch reached through a neutral name. Provider-independent
/// execution is proven behaviorally by the scripted `agent` suites, which
/// drive the loop through a provider-free scripted adapter.
#[test]
fn agent_sources_spell_no_provider_protocol() {
    let agent_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("agent");
    let forbidden = [
        "OpenAI",
        "OpenAi",
        "Anthropic",
        "Responses",
        "ChatCompletions",
        "Messages",
    ];
    let mut files = Vec::new();
    collect_rs_files(&agent_dir, &mut files);
    assert!(!files.is_empty(), "agent sources must exist");
    for file in files {
        let source = std::fs::read_to_string(&file).expect("read agent source");
        for token in forbidden {
            // Whole-token match only: "ToolMessages" must not trip the Anthropic
            // Messages API vocabulary check.
            let present = source
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .any(|part| part == token);
            assert!(
                !present,
                "{token} must not appear in the agent kernel: {}",
                file.display()
            );
        }
    }
}

fn collect_rs_files(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read agent directory") {
        let entry = entry.expect("directory entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

/// Malformed canonical model streams are rejected with an explicit
/// contract-violation terminal failure.
#[tokio::test]
async fn malformed_streams_are_rejected() {
    let usage = ModelUsage {
        input_tokens: Some(1),
        output_tokens: Some(1),
        total_tokens: Some(2),
        details: None,
    };
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let cases: Vec<Vec<FakeStep>> = vec![
        // A non-terminal event after the terminal event.
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "hi")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
            FakeStep::Emit(text(0, "late")),
        ],
        // A second terminal event.
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
            FakeStep::Emit(fail(rustx::model::ModelErrorKind::Timeout, "late")),
        ],
        // A terminal completion before Started.
        vec![FakeStep::Emit(done(ModelFinishReason::Stop))],
        // Content before Started.
        vec![
            FakeStep::Emit(text(0, "early")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
        // A tool-call delta referencing an unknown call.
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(ModelEvent::ToolCallArgumentsDelta {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                call_id: ToolCallId::new("ghost"),
                arguments_delta: "{}".to_owned(),
            }),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
        // A duplicate tool-call completion.
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
        // A stream that ends without any terminal event.
        vec![FakeStep::Emit(started()), FakeStep::Emit(text(0, "hi"))],
        // A skipped block index.
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(2, "gap")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
        // Usage update after the terminal event.
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
            FakeStep::Emit(ModelEvent::UsageUpdate {
                usage: usage.clone(),
            }),
        ],
    ];
    for script in cases {
        let model = fake(vec![script]);
        let tools = ToolRegistry::new();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let result = run(&model, tools, &cancellation).await;
        assert_single_terminal(&result.event_history);
        assert!(
            matches!(
                result.outcome,
                AttemptOutcome::Failed {
                    error: AttemptFailure::Runtime {
                        error: RuntimeError::ContractViolation { .. }
                    }
                }
            ),
            "malformed streams fail with ContractViolation: {:?}",
            result.event_history
        );
    }
}

/// An unfinished tool call at the terminal event is a contract violation.
#[tokio::test]
async fn unfinished_tool_call_at_terminal_is_rejected() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
        FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = run(&model, tools, &cancellation).await;
    assert_single_terminal(&result.event_history);
    assert!(
        matches!(
            result.outcome,
            AttemptOutcome::Failed {
                error: AttemptFailure::Runtime {
                    error: RuntimeError::ContractViolation { .. }
                }
            }
        ),
        "an uncompleted tool call cannot be executed or fabricated"
    );
    assert_eq!(
        model.requests().len(),
        1,
        "no continuation after the contract violation"
    );
}

// ---------------------------------------------------------------------------
// Issue #22 — conversation inbound mailbox
// ---------------------------------------------------------------------------

/// A timestamped ordinary inbound message for mailbox enqueue.
fn inbound_user(id: &str, text: &str, source: UserSource) -> UserMessageBlock {
    UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(rustx::message::content::TextBlock {
            text: text.to_owned(),
        })],
        source,
        kind: rustx::message::types::InboundKind::Message,
        timestamp: Some(
            chrono::DateTime::parse_from_rfc3339("2026-08-07T12:00:00Z")
                .expect("parse fixed timestamp")
                .with_timezone(&chrono::Utc),
        ),
    }
}

/// The message id of one canonical block.
fn block_id(block: &MessageBlock) -> String {
    match block {
        MessageBlock::User(user) => user.id.to_string(),
        MessageBlock::Assistant(assistant) => assistant.id.to_string(),
        MessageBlock::Tool(tool) => tool.id.to_string(),
    }
}

/// The M3 ordering assertions concern the inbound/assistant/tool ledger
/// sequence. Issue #55 also admits one native Runtime context fact for each
/// fresh inbound step, so those facts are intentionally ignored by these
/// legacy ordering projections while their dedicated context tests assert
/// their canonical admission separately.
fn non_context_block_id(block: &MessageBlock) -> Option<String> {
    if matches!(
        block,
        MessageBlock::User(user)
            if matches!(
                user.kind,
                rustx::message::types::InboundKind::Context(_)
            )
    ) {
        None
    } else {
        Some(block_id(block))
    }
}

/// Runs the attempt with the given mailbox bound as the canonical
/// conversation mailbox of the tool runtime.
async fn run_with_mailbox(
    model: &std::sync::Arc<FakeModel>,
    tools: ToolRegistry,
    cancellation: &AgentCancellation,
    tool_runtime: &rustx::tools::runtime::ConversationToolRuntime,
) -> common::DurableExecutionAudit {
    run_with_mailbox_request(
        request("attempt-1", model),
        tools,
        cancellation,
        tool_runtime,
    )
    .await
}

async fn run_with_mailbox_request(
    input: AgentExecutionRequest,
    tools: ToolRegistry,
    cancellation: &AgentCancellation,
    tool_runtime: &rustx::tools::runtime::ConversationToolRuntime,
) -> common::DurableExecutionAudit {
    let context = runtime_for_snapshot(&input.model);
    let store = tool_runtime.durable_store();
    let capability = common::capability_lease(tools, tool_runtime).await;
    let result = AgentExecution::new(
        input,
        capability.into_lease(),
        cancellation,
        support::default_execution_policy(),
        context,
        tool_runtime,
        rustx::agent::AttemptLifecycle::inert(),
    )
    .expect("conversation identity matches the tool runtime")
    .run()
    .await;
    common::durable_agent_result(result, store.as_ref())
}

/// An attempt over a tool runtime of a different conversation is rejected
/// structurally: the request conversation and the conversation tool runtime
/// (and therefore its canonical mailbox) must agree.
#[tokio::test]
async fn conversation_mismatch_with_the_tool_runtime_is_rejected() {
    let model = fake(Vec::new());
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_d35c96df-51dd-78bb-bf06-63356e9ff6ef");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let error = AgentExecution::new(
        request("attempt-1", &model),
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        runtime(&model),
        &tool_runtime,
        rustx::agent::AttemptLifecycle::inert(),
    )
    .err()
    .expect("a mismatched conversation must be rejected");
    assert!(matches!(error, MailboxError::ConversationMismatch { .. }));
}

/// Foreground tools with an empty mailbox preserve the exact M3 behavior:
/// tool result batch, then the continuation, with no synthetic user message.
#[tokio::test]
async fn foreground_tools_with_empty_mailbox_keep_exact_behavior() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({"path": "."}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "done")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tool = FakeTool::new(
        common::tool("alpha", "tool-alpha"),
        success_result("listed"),
    );
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let result = run_with_mailbox(&model, tools, &cancellation, &tool_runtime).await;

    assert_trace(&result.event_history, &expected_single_tool_trace());
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    let user_blocks: Vec<&MessageBlock> = result
        .messages()
        .iter()
        .filter(|block| matches!(block, MessageBlock::User(_)))
        .collect();
    assert_eq!(
        user_blocks.len(),
        1,
        "no synthetic user message appears when the mailbox is empty"
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let ids: Vec<String> = requests[1]
        .messages
        .iter()
        .filter_map(rustx::model::ModelInputMessage::as_canonical)
        .map(block_id)
        .collect();
    assert_eq!(
        ids,
        vec!["msg-user-1", "attempt-1-agent-1", "attempt-1-tool-1-0"],
        "the continuation carries input + Assistant + tool result only"
    );
}

/// Foreground tools with an inbound batch: the batch drains only after the
/// complete tool-result batch committed, and the next model request sees
/// both inbound messages in one continuation.
#[tokio::test]
async fn foreground_tools_with_inbound_batch_attach_one_ordered_batch() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({"path": "."}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let (tool, release) = FakeTool::parking(
        common::tool("alpha", "tool-alpha"),
        success_result("listed"),
    );
    let mut tool_started = tool.started();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller_mailbox = mailbox.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut tool_started, "tool started").await;
        let sequence_a = controller_mailbox
            .enqueue(inbound_user("msg-inbound-a", "human A", UserSource::Human))
            .expect("enqueue human A");
        let sequence_b = controller_mailbox
            .enqueue(inbound_user(
                "msg-inbound-b",
                "runtime B",
                UserSource::Runtime,
            ))
            .expect("enqueue runtime B");
        assert!(
            sequence_a < sequence_b,
            "Human and Runtime share one sequence domain"
        );
        release.send_replace(true);
    });
    let result = run_with_mailbox(&model, tools, &cancellation, &tool_runtime).await;
    controller.await.expect("controller task");
    assert!(
        mailbox.select_pending_batch().expect("select").is_none(),
        "the drained batch is consumed"
    );

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    // Canonical history before the continuation: Assistant tool call, tool
    // result, then the distinct timestamped inbound messages in sequence
    // order, followed by the final Assistant message. The drain never splits
    // the tool-result batch.
    let ids: Vec<String> = result
        .messages()
        .iter()
        .filter_map(non_context_block_id)
        .collect();
    assert_eq!(
        ids,
        vec![
            "msg-user-1".to_owned(),
            "attempt-1-agent-1".to_owned(),
            "attempt-1-tool-1-0".to_owned(),
            "msg-inbound-a".to_owned(),
            "msg-inbound-b".to_owned(),
            "attempt-1-agent-2".to_owned(),
        ]
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 2, "one continuation after the batch");
    let rustx::model::ModelInputMessage::Canonical(MessageBlock::User(user_a)) =
        &requests[1].messages[3]
    else {
        panic!("fourth message of the continuation must be user A");
    };
    assert_eq!(user_a.id, MessageId::new("msg-inbound-a"));
    assert_eq!(user_a.source, UserSource::Human);
    assert!(
        user_a.timestamp.is_some(),
        "A keeps its persisted timestamp"
    );
    let rustx::model::ModelInputMessage::Canonical(MessageBlock::User(user_b)) =
        &requests[1].messages[4]
    else {
        panic!("fifth message of the continuation must be user B");
    };
    assert_eq!(user_b.id, MessageId::new("msg-inbound-b"));
    assert_eq!(user_b.source, UserSource::Runtime);
    assert!(
        user_a.content != user_b.content || user_a.id != user_b.id,
        "A and B stay distinct canonical messages"
    );
    assert!(
        mailbox.select_pending_batch().expect("select").is_none(),
        "the drained batch is consumed"
    );
}

/// The later-correction regression: enqueuing "deploy it" then "actually do
/// not deploy it" during one running tool turn yields exactly one batch and
/// exactly one subsequent model request observing both, in order.
#[tokio::test]
async fn later_correction_ships_one_batch_and_one_continuation() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({"path": "."}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let (tool, release) = FakeTool::parking(
        common::tool("alpha", "tool-alpha"),
        success_result("listed"),
    );
    let mut tool_started = tool.started();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller_mailbox = mailbox.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut tool_started, "tool started").await;
        controller_mailbox
            .enqueue(inbound_user("msg-corr-1", "deploy it", UserSource::Human))
            .expect("enqueue correction A");
        controller_mailbox
            .enqueue(inbound_user(
                "msg-corr-2",
                "actually do not deploy it",
                UserSource::Human,
            ))
            .expect("enqueue correction B");
        release.send_replace(true);
    });
    let result = run_with_mailbox(&model, tools, &cancellation, &tool_runtime).await;
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    let requests = model.requests();
    assert_eq!(
        requests.len(),
        2,
        "exactly one subsequent model request sees the correction batch"
    );
    let ids: Vec<String> = requests[1]
        .messages
        .iter()
        .filter_map(|message| message.as_canonical().and_then(non_context_block_id))
        .collect();
    assert_eq!(
        ids,
        vec![
            "msg-user-1".to_owned(),
            "attempt-1-agent-1".to_owned(),
            "attempt-1-tool-1-0".to_owned(),
            "msg-corr-1".to_owned(),
            "msg-corr-2".to_owned(),
        ],
        "A then B in inbound sequence order, never a request containing only A"
    );
    assert_eq!(
        requests[1]
            .messages
            .iter()
            .skip(3)
            .filter(|block| {
                matches!(
                    block,
                    rustx::model::ModelInputMessage::Canonical(MessageBlock::User(user))
                        if !matches!(
                            user.kind,
                            rustx::message::types::InboundKind::Context(_)
                        )
                )
            })
            .count(),
        2,
        "the correction messages remain separate canonical user messages"
    );
}

/// Model Stop with pending inbound is the formerly ambiguous case: the
/// first Stop must not settle the attempt before the already-pending
/// inbound work was observed.
#[tokio::test]
async fn stop_with_pending_inbound_does_not_settle_until_batch_consumed() {
    let (release, parked) = model_release();
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "doing")),
            FakeStep::ParkUntilReleased(parked.clone()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "done")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller_mailbox = mailbox.clone();
    let mut model_parked = model.parked();
    let controller = tokio::spawn(async move {
        model_parked
            .wait_for(|is_parked| *is_parked)
            .await
            .expect("model parked");
        controller_mailbox
            .enqueue(inbound_user("msg-stop-a", "deploy it", UserSource::Human))
            .expect("enqueue while turn 1 is in flight");
        release.send(true).expect("release turn 1");
    });
    let result = run_with_mailbox(&model, tools, &cancellation, &tool_runtime).await;
    controller.await.expect("controller task");

    assert_eq!(
        model.requests().len(),
        2,
        "the first Stop must not settle the attempt while inbound work is pending"
    );
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    let ids: Vec<String> = result
        .messages()
        .iter()
        .filter_map(non_context_block_id)
        .collect();
    assert_eq!(
        ids,
        vec![
            "msg-user-1".to_owned(),
            "attempt-1-agent-1".to_owned(),
            "msg-stop-a".to_owned(),
            "attempt-1-agent-2".to_owned(),
        ],
        "turn 1 AssistantMessage, the drained inbound message, then the final turn"
    );
    let requests = model.requests();
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|block| matches!(block, rustx::model::ModelInputMessage::Canonical(MessageBlock::User(user)) if user.id == MessageId::new("msg-stop-a"))),
        "model request 2 contains the drained inbound message"
    );
}

/// The finite settlement rule: a successful no-tool turn whose safe-boundary
/// snapshot observes an empty mailbox settles; a message enqueued after that
/// snapshot never reopens the attempt and stays in the conversation mailbox.
#[tokio::test]
async fn empty_snapshot_settlement_is_finite_and_never_reopens() {
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "done")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let result = run_with_mailbox(&model, tools, &cancellation, &tool_runtime).await;

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(
        model.requests().len(),
        1,
        "the empty snapshot permits immediate settlement"
    );
    // Strictly after the empty-snapshot linearization point (the attempt
    // already settled): the new message stays queued for later conversation
    // processing; the old attempt is never reopened.
    mailbox
        .enqueue(inbound_user("msg-late-1", "new work", UserSource::Human))
        .expect("enqueue after settlement");
    assert_eq!(
        model.requests().len(),
        1,
        "a later enqueue never reopens the settled attempt"
    );
    let batch = mailbox
        .select_pending_batch()
        .expect("select")
        .expect("the late message remains pending");
    assert_eq!(batch.items().len(), 1);
    assert_eq!(batch.items()[0].message().id, MessageId::new("msg-late-1"));
    assert_eq!(
        batch.watermark().get(),
        1,
        "a fresh mailbox starts at sequence 1"
    );
}

/// Cancellation observable before the safe-boundary snapshot: no drain
/// happens, the pending item stays in the mailbox, and nothing is appended.
#[tokio::test]
async fn cancellation_before_safe_boundary_leaves_mailbox_untouched() {
    let (release, parked) = model_release();
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "doing")),
        FakeStep::ParkUntilReleased(parked.clone()),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller_mailbox = mailbox.clone();
    let controller_cancellation = cancellation.clone();
    let mut model_parked = model.parked();
    let controller = tokio::spawn(async move {
        model_parked
            .wait_for(|is_parked| *is_parked)
            .await
            .expect("model parked");
        controller_mailbox
            .enqueue(inbound_user("msg-cancel-a", "pending", UserSource::Human))
            .expect("enqueue pending message");
        controller_cancellation.cancel();
        release.send(true).expect("release turn");
    });
    let result = run_with_mailbox(&model, tools, &cancellation, &tool_runtime).await;
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Cancelled {
            reason: CancellationReason::UserRequested,
        },
    );
    assert!(
        !result
            .messages()
            .iter()
            .any(|block| matches!(block, MessageBlock::User(user) if user.id == MessageId::new("msg-cancel-a"))),
        "the pending message is not appended to attempt history"
    );
    let batch = mailbox
        .select_pending_batch()
        .expect("select")
        .expect("the pending message remains");
    assert_eq!(batch.items().len(), 1);
    assert_eq!(
        batch.items()[0].message().id,
        MessageId::new("msg-cancel-a")
    );
}

/// Cancellation observed mid-continuation (after the drained batch already
/// committed at the first safe boundary): the batch stays canonical exactly
/// once, never requeued, and the attempt settles cancelled without the
/// in-flight continuation completing.
#[tokio::test]
async fn cancellation_mid_continuation_keeps_drained_batch_canonical() {
    let first = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({"n": 1}),
    };
    let second = ScriptedCall {
        id: "call-2",
        tool_id: "tool-beta",
        name: "beta",
        arguments: serde_json::json!({"n": 2}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &first)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &first)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &first)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &second)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &second)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &second)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
    ]);
    let (first_tool, first_release) =
        FakeTool::parking(common::tool("alpha", "tool-alpha"), success_result("a"));
    let (second_tool, _never_released) =
        FakeTool::parking(common::tool("beta", "tool-beta"), success_result("b"));
    let mut first_started = first_tool.started();
    let mut second_started = second_tool.started();
    let mut tools = ToolRegistry::new();
    first_tool.register(&mut tools);
    second_tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller_mailbox = mailbox.clone();
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut first_started, "first tool started").await;
        controller_mailbox
            .enqueue(inbound_user("msg-commit-a", "committed", UserSource::Human))
            .expect("enqueue before the first safe boundary");
        first_release.send_replace(true);
        // Turn 2 begins only after the first safe boundary drained and
        // appended the batch; cancellation is observed during turn 2's tool
        // wait, after the batch commit point.
        await_started(&mut second_started, "second tool started").await;
        controller_cancellation.cancel();
    });
    let result = run_with_mailbox(&model, tools, &cancellation, &tool_runtime).await;
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Cancelled {
            reason: CancellationReason::UserRequested,
        },
    );
    let committed: Vec<&MessageBlock> = result
        .messages()
        .iter()
        .filter(|block| matches!(block, MessageBlock::User(user) if user.id == MessageId::new("msg-commit-a")))
        .collect();
    assert_eq!(
        committed.len(),
        1,
        "the drained batch exists exactly once in canonical history"
    );
    assert!(
        mailbox.select_pending_batch().expect("select").is_none(),
        "the appended batch is consumed from the mailbox and never requeued"
    );
    assert_eq!(
        model.requests().len(),
        2,
        "cancellation observed mid-continuation issues no third model request"
    );
}

/// A terminal model failure never drains the mailbox: the pending item
/// remains available for later conversation processing.
#[tokio::test]
async fn terminal_model_failure_leaves_pending_inbound_untouched() {
    let (release, parked) = model_release();
    let model = fake(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(0, "partial")),
        FakeStep::ParkUntilReleased(parked.clone()),
        FakeStep::Emit(fail(
            rustx::model::ModelErrorKind::ProviderError,
            "stream broke",
        )),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller_mailbox = mailbox.clone();
    let mut model_parked = model.parked();
    let controller = tokio::spawn(async move {
        model_parked
            .wait_for(|is_parked| *is_parked)
            .await
            .expect("model parked");
        controller_mailbox
            .enqueue(inbound_user("msg-fail-a", "pending", UserSource::Human))
            .expect("enqueue pending message");
        release.send(true).expect("release the failing turn");
    });
    let result = run_with_mailbox(&model, tools, &cancellation, &tool_runtime).await;
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    assert!(matches!(
        result.outcome,
        AttemptOutcome::Failed {
            error: AttemptFailure::Model { .. }
        }
    ));
    assert!(
        !result
            .messages()
            .iter()
            .any(|block| matches!(block, MessageBlock::User(user) if user.id == MessageId::new("msg-fail-a"))),
        "no post-failure drain appends the pending message"
    );
    assert_eq!(
        mailbox
            .select_pending_batch()
            .expect("select")
            .expect("pending")
            .items()[0]
            .message()
            .id,
        MessageId::new("msg-fail-a")
    );
}

/// An undeclared tool is a normal failed result, not a terminal failure, so
/// the safe boundary after the tool batch still drains pending mailbox work.
#[tokio::test]
async fn unknown_tool_settles_in_band_and_drains_pending_inbound() {
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-missing",
        name: "missing",
        arguments: serde_json::json!({}),
    };
    let (release, parked) = model_release();
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::ParkUntilReleased(parked),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "recovered")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller_mailbox = mailbox.clone();
    let mut model_parked = model.parked();
    let controller = tokio::spawn(async move {
        model_parked
            .wait_for(|is_parked| *is_parked)
            .await
            .expect("the model parks before its terminal event");
        controller_mailbox
            .enqueue(inbound_user("msg-ut-a", "pending", UserSource::Runtime))
            .expect("enqueue before the safe boundary");
        release.send_replace(true);
    });
    let result = run_with_mailbox(&model, tools, &cancellation, &tool_runtime).await;
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(
        model.requests().len(),
        2,
        "the drain continues the same attempt"
    );
    assert!(
        mailbox.select_pending_batch().expect("select").is_none(),
        "the safe boundary consumes the pending batch"
    );
    assert_eq!(
        result
            .messages()
            .iter()
            .filter(|message| {
                matches!(message, MessageBlock::User(user) if user.id == MessageId::new("msg-ut-a"))
            })
            .count(),
        1,
        "the drained inbound message becomes canonical exactly once"
    );
    assert!(result.event_history.iter().all(|event| {
        !matches!(
            event,
            RuntimeEvent::ToolExecutionStarted { .. }
                | RuntimeEvent::ToolExecutionCompleted { .. }
                | RuntimeEvent::ToolExecutionFailed { .. }
        )
    }));
}

/// An ordinary inbound drain preserves the pending provider continuation:
/// the next model request retains the same continuation state when no
/// compaction occurred.
#[tokio::test]
async fn continuation_retained_across_inbound_drain() {
    let state = ProviderContinuationState::Anthropic(AnthropicContinuation {
        opaque: serde_json::json!({"type":"thinking", "thinking":"Thinking.", "signature": "sig-1", "opaque": [1, 2, 3]}).into(),
    });
    let (release, parked) = model_release();
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(reasoning(0, "Thinking.")),
            FakeStep::Emit(ModelEvent::ContinuationState {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                state: state.clone(),
            }),
            FakeStep::Emit(text(1, "doing")),
            FakeStep::ParkUntilReleased(parked.clone()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller_mailbox = mailbox.clone();
    let mut model_parked = model.parked();
    let controller = tokio::spawn(async move {
        model_parked
            .wait_for(|is_parked| *is_parked)
            .await
            .expect("model parked");
        controller_mailbox
            .enqueue(inbound_user("msg-cont-a", "continue", UserSource::Human))
            .expect("enqueue inbound message");
        release.send(true).expect("release turn 1");
    });
    let result = run_with_mailbox_request(
        native_request(
            &model,
            rustx::model::ModelProtocol::AnthropicMessages,
            false,
        ),
        tools,
        &cancellation,
        &tool_runtime,
    )
    .await;
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].continuation,
        Some(state),
        "the ordinary inbound drain does not invalidate the continuation"
    );
}

/// One attempt may consume several batches, but never more than one batch
/// at one safe boundary: each tool turn drains exactly the items pending at
/// its own boundary.
#[tokio::test]
async fn one_attempt_consumes_multiple_batches_at_different_boundaries() {
    let first = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({"n": 1}),
    };
    let second = ScriptedCall {
        id: "call-2",
        tool_id: "tool-beta",
        name: "beta",
        arguments: serde_json::json!({"n": 2}),
    };
    let model = fake(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &first)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &first)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &first)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &second)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &second)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &second)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text(0, "done")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let (first_tool, first_release) =
        FakeTool::parking(common::tool("alpha", "tool-alpha"), success_result("a"));
    let (second_tool, second_release) =
        FakeTool::parking(common::tool("beta", "tool-beta"), success_result("b"));
    let mut first_started = first_tool.started();
    let mut second_started = second_tool.started();
    let mut tools = ToolRegistry::new();
    first_tool.register(&mut tools);
    second_tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller_mailbox = mailbox.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut first_started, "first tool started").await;
        controller_mailbox
            .enqueue(inbound_user("msg-batch-a", "A", UserSource::Human))
            .expect("enqueue A before boundary 1");
        first_release.send_replace(true);
        await_started(&mut second_started, "second tool started").await;
        controller_mailbox
            .enqueue(inbound_user("msg-batch-c", "C", UserSource::Human))
            .expect("enqueue C before boundary 2");
        second_release.send_replace(true);
    });
    let result = run_with_mailbox(&model, tools, &cancellation, &tool_runtime).await;
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(
        model.requests().len(),
        3,
        "turn 3 settles only after both boundaries drained their batches"
    );
    let ids: Vec<String> = result
        .messages()
        .iter()
        .filter_map(non_context_block_id)
        .collect();
    assert_eq!(
        ids,
        vec![
            "msg-user-1".to_owned(),
            "attempt-1-agent-1".to_owned(),
            "attempt-1-tool-1-0".to_owned(),
            "msg-batch-a".to_owned(),
            "attempt-1-agent-2".to_owned(),
            "attempt-1-tool-2-0".to_owned(),
            "msg-batch-c".to_owned(),
            "attempt-1-agent-3".to_owned(),
        ],
        "batch A at boundary 1, batch C at boundary 2, never merged"
    );
}

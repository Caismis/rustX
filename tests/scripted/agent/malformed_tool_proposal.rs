//! Issue #201: the tool-proposal boundary in the Agent Loop.
//!
//! A proposal is attributable when it carries a usable call id and a
//! non-empty name. Every such proposal crosses `ToolCall` acceptance, even
//! when its argument text is unusable or its name is undeclared:
//!
//! - unusable argument text becomes `{}` plus a bounded
//!   `ToolCall::arguments_error`;
//! - an undeclared name keeps the model's name under the reserved
//!   `UNDECLARED_TOOL_ID`.
//!
//! Preflight settles either call as a failed `ToolResult` without executing
//! it, so the model reads the reason in the next turn. Three consecutive
//! batches of only such calls, or of a length-truncated turn, end the
//! attempt with `MalformedToolCallLimit` after the third batch settles.
//!
//! A proposal with no usable id or name cannot be answered and is refused
//! before acceptance. That discarded generation executes nothing and commits
//! nothing, and the same logical step gets exactly one corrective
//! regeneration.
//!
//! It also owns the *lifetime* half of the corrective hint: the hint belongs
//! to the corrective **generation**, rides in a request-only tail message, so
//! it survives every actual request that generation needs — including a
//! transient transport retry and a context-overflow recovery — and
//! disappears the moment that generation resolves. The Effective System
//! Prompt never changes.
//!
//! The provider half — which provider evidence becomes which
//! [`MalformedToolProposalSource`], including the Qwen reserved-markup class
//! and the guard against a naive substring rule — is owned by
//! `tests/provider/openai_chat.rs` and `tests/provider/anthropic.rs`. This
//! suite deliberately drives the *provider-independent* semantic outcome, so
//! nothing here knows a provider protocol.
//!
//! All synchronization is scripted; no test depends on elapsed time.

use super::super::{common, support};
use support::audit::{assistant_texts, reconstructed_request_text, runtime_feedback};
use support::context_runtime as runtime;

use std::sync::Arc;

use rustx::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId, ToolCallId, ToolId};
use rustx::tools::executor::ToolRegistry;
use rustx_events::types::{AttemptFailure, AttemptOutcome, RuntimeEvent};
use rustx_model::error::ContextOverflowReport;
use rustx_model::error::{
    MalformedToolProposalSource, ModelError, ModelErrorKind, ModelRetryDisposition,
};
use rustx_model::event::ModelEvent;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    ContentBlockIndex, MessageBlock, ToolMessageBlock, UserContentBlock, UserMessageBlock,
    UserSource,
};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::types::{CancellationReason, RuntimeError};
use rustx_transcript::tools::types::{
    ToolCall, ToolCallStart, ToolExecutionPolicy, ToolExecutionStatus, UNDECLARED_TOOL_ID,
};
use support::audit::{assert_outcome, assert_single_terminal};
use support::context::{FakeContextSummarizer, FakeSummaryStep, ScriptedEstimator};
use support::fake::{
    FakeModel, FakeStep, FakeTool, ScriptedCall, fake_model, success_result, tool_call_events,
};
use {
    rustx::agent::{AgentExecution, AgentExecutionRequest},
    rustx_host::cancellation::AgentCancellation,
};
use {
    rustx::context::{AgentStatusEngine, ContextEngine, ContextRuntime},
    rustx_model::context::engine::{CompactionBudgets, ContextConfig},
};

const CONVERSATION: &str = "conv_2478d054-bec9-70c5-a4d2-7571989fe1a7";
const MALFORMED_MARKER: &str = "no usable invocation id";

fn request(model: &Arc<FakeModel>) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-201"),
        conversation_id: ConversationId::new(CONVERSATION),
        attempt_id: AttemptId::new("attempt-201"),
        conversation: rustx_session::working_set::WorkingSet::from_messages(vec![
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("msg-user-1"),
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "write the note".to_owned(),
                })],
                source: UserSource::Human,
                kind: rustx_transcript::message::types::InboundKind::Message,
                timestamp: None,
            }),
        ])
        .expect("bootstrap conversation"),
        initial_turn_trigger: rustx::agent::InitialTurnTrigger::Continuation,
        model: support::attempt_model(model.clone(), "fake-model"),
    }
}

fn compacting_runtime() -> ContextRuntime {
    let engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 600,
            reserve_tokens: 0,
            keep_recent_tokens: 5,
        },
        Arc::new(ScriptedEstimator::new(100, 10, 0)),
    )
    .expect("valid context configuration");
    ContextRuntime::with_scripted_summarizer(
        engine,
        Arc::new(FakeContextSummarizer::new(vec![FakeSummaryStep::Return(
            "summary".to_owned(),
        )])),
        Some(AgentStatusEngine::default()),
        CompactionBudgets::new(1, 1, 1_000_000),
    )
}

async fn run_with_runtime(
    model: &Arc<FakeModel>,
    tools: ToolRegistry,
    cancellation: &AgentCancellation,
    context_runtime: ContextRuntime,
) -> common::DurableExecutionAudit {
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let store = tool_runtime.durable_store();
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = AgentExecution::new(
        request(model),
        capability.into_lease(),
        cancellation,
        support::default_execution_policy(),
        context_runtime,
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime")
    .run()
    .await;
    common::durable_agent_result(result, store.as_ref())
}

async fn run(
    model: &Arc<FakeModel>,
    tools: ToolRegistry,
    cancellation: &AgentCancellation,
) -> common::DurableExecutionAudit {
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let store = tool_runtime.durable_store();
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = AgentExecution::new(
        request(model),
        capability.into_lease(),
        cancellation,
        support::default_execution_policy(),
        runtime(model),
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime")
    .run()
    .await;
    common::durable_agent_result(result, store.as_ref())
}

fn malformed(source: MalformedToolProposalSource, message: &str) -> ModelEvent {
    ModelEvent::Failed {
        error: ModelError::malformed_tool_proposal(source, message.to_owned()),
    }
}

fn transient(message: &str) -> ModelEvent {
    ModelEvent::Failed {
        error: ModelError {
            kind: ModelErrorKind::RateLimit,
            message: message.to_owned(),
            retry_disposition: ModelRetryDisposition::Transient,
            retry_after_ms: Some(0),
            provider_code: Some("rate_limit_error".to_owned()),
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }
}

fn overflow(message: &str) -> ModelEvent {
    ModelEvent::Failed {
        error: ModelError {
            kind: ModelErrorKind::ContextWindowExceeded,
            message: message.to_owned(),
            retry_disposition: ModelRetryDisposition::Never,
            retry_after_ms: None,
            provider_code: Some("context_length_exceeded".to_owned()),
            context_overflow: Some(ContextOverflowReport {
                reported_input_tokens: None,
                context_limit: None,
            }),
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }
}

fn leaking_generation() -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: "<parameter=path>\nnotes.txt\n</parameter>".to_owned(),
        }),
        FakeStep::Emit(malformed(
            MalformedToolProposalSource::ReservedProtocolLeak,
            "the model leaked the reserved Qwen XML tool-protocol envelope \
             <parameter=…</parameter> into ordinary output and produced no structured tool call",
        )),
    ]
}

fn refused_generation(source: MalformedToolProposalSource) -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(malformed(source, MALFORMED_MARKER)),
    ]
}

fn stop_generation(text: &str) -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: text.to_owned(),
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]
}

fn tool_generation(call: &ScriptedCall) -> Vec<FakeStep> {
    let mut steps = vec![FakeStep::Emit(ModelEvent::Started)];
    for event in tool_call_events(0, call) {
        steps.push(FakeStep::Emit(event));
    }
    steps.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    steps
}

fn two_call_generation_with_finish(
    first: &ScriptedCall,
    second: &ScriptedCall,
    finish: ModelFinishReason,
) -> Vec<FakeStep> {
    let mut steps = vec![FakeStep::Emit(ModelEvent::Started)];
    for event in tool_call_events(0, first) {
        steps.push(FakeStep::Emit(event));
    }
    for event in tool_call_events(1, second) {
        steps.push(FakeStep::Emit(event));
    }
    steps.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: finish,
        usage: None,
    }));
    steps
}

fn accepted_call(call: &ScriptedCall) -> ToolCall {
    ToolCall {
        id: ToolCallId::new(call.id),
        tool_id: ToolId::new(call.tool_id),
        name: call.name.to_owned(),
        arguments: call.arguments.clone(),
        arguments_error: None,
    }
}

fn call_start(call: &ToolCall) -> ToolCallStart {
    ToolCallStart {
        id: call.id.clone(),
        tool_id: call.tool_id.clone(),
        name: call.name.clone(),
    }
}

fn call_at(block_index: u32, call: &ToolCall, argument_text: &str) -> Vec<ModelEvent> {
    vec![
        ModelEvent::ToolCallStarted {
            block_index: ContentBlockIndex::new(block_index),
            call: call_start(call),
        },
        ModelEvent::ToolCallArgumentsDelta {
            block_index: ContentBlockIndex::new(block_index),
            call_id: call.id.clone(),
            arguments_delta: argument_text.to_owned(),
        },
        ModelEvent::ToolCallCompleted {
            block_index: ContentBlockIndex::new(block_index),
            call: call.clone(),
        },
    ]
}

fn generation(finish: ModelFinishReason, calls: Vec<Vec<ModelEvent>>) -> Vec<FakeStep> {
    let mut steps = vec![FakeStep::Emit(ModelEvent::Started)];
    steps.extend(calls.into_iter().flatten().map(FakeStep::Emit));
    steps.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: finish,
        usage: None,
    }));
    steps
}

fn malformed_arguments_call(id: &'static str, raw: &str) -> ToolCall {
    let start = ToolCallStart {
        id: ToolCallId::new(id),
        tool_id: ToolId::new("tool-write"),
        name: "write_file".to_owned(),
    };
    rustx_host::adapter::proposal::accept_tool_call_arguments(&start, raw)
}

fn undeclared_call(id: &'static str, name: &'static str) -> ScriptedCall {
    ScriptedCall {
        id,
        tool_id: UNDECLARED_TOOL_ID,
        name,
        arguments: serde_json::json!({}),
    }
}

fn write_call(arguments: serde_json::Value) -> ScriptedCall {
    ScriptedCall {
        id: "call-201",
        tool_id: "tool-write",
        name: "write_file",
        arguments,
    }
}

fn write_tool_definition() -> rustx_transcript::tools::types::ToolDefinition {
    common::tool_policies(
        "write_file",
        "tool-write",
        ToolExecutionPolicy::ForegroundOnly,
    )
}

fn tool_messages(audit: &common::DurableExecutionAudit) -> Vec<&ToolMessageBlock> {
    audit
        .messages()
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool),
            _ => None,
        })
        .collect()
}

fn retry_schedules(events: &[RuntimeEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, RuntimeEvent::ModelRetryScheduled { .. }))
        .count()
}

fn canonical_text(audit: &common::DurableExecutionAudit) -> String {
    audit
        .messages()
        .iter()
        .map(|message| serde_json::to_string(message).expect("canonical message serializes"))
        .collect()
}

const CORRECTIVE_MARKER: &str = "[runtime generation feedback]";

fn corrective_requests(model: &Arc<FakeModel>) -> Vec<usize> {
    model
        .requests()
        .iter()
        .enumerate()
        .filter(|(_, request)| {
            runtime_feedback(request).is_some_and(|text| text.contains(CORRECTIVE_MARKER))
        })
        .map(|(ordinal, _)| ordinal)
        .collect()
}

fn assert_prompt_stable(model: &Arc<FakeModel>) {
    let requests = model.requests();
    let first = &requests
        .first()
        .expect("at least one actual request")
        .effective_system_prompt;
    for (ordinal, request) in requests.iter().enumerate() {
        assert_eq!(
            &request.effective_system_prompt, first,
            "request {ordinal} changed the Effective System Prompt"
        );
    }
}

fn failed_results(audit: &common::DurableExecutionAudit) -> Vec<String> {
    tool_messages(audit)
        .into_iter()
        .map(|message| match &message.result.status {
            ToolExecutionStatus::Failed { error } => error.clone(),
            other => panic!("expected a failed ToolResult, got {other:?}"),
        })
        .collect()
}

fn assert_no_tool_execution(audit: &common::DurableExecutionAudit) {
    assert!(
        audit.event_history.iter().all(|event| !matches!(
            event,
            RuntimeEvent::ToolExecutionStarted { .. } | RuntimeEvent::ToolExecutionCompleted { .. }
        )),
        "the rejected calls never reached the Tool lifecycle"
    );
}

fn assert_nothing_executed(audit: &common::DurableExecutionAudit) {
    assert!(
        tool_messages(audit).is_empty(),
        "a refused proposal never settles a ToolResult"
    );
    assert!(
        audit.event_history.iter().all(|event| !matches!(
            event,
            RuntimeEvent::ToolExecutionStarted { .. } | RuntimeEvent::ToolExecutionCompleted { .. }
        )),
        "a refused proposal never reaches the Tool lifecycle"
    );
}

#[tokio::test]
async fn two_malformed_generations_terminate_without_a_third() {
    let model = fake_model(vec![
        leaking_generation(),
        refused_generation(MalformedToolProposalSource::StreamAssembly),
        stop_generation("this generation must never be requested"),
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, ToolRegistry::new(), &cancellation).await;

    assert_eq!(
        model.requests().len(),
        2,
        "one malformed generation authorizes exactly one regeneration"
    );
    assert_prompt_stable(&model);
    assert_eq!(
        corrective_requests(&model),
        vec![1],
        "the corrective generation carries the hint in a request-only tail"
    );
    assert_eq!(retry_schedules(&audit.event_history), 1);

    let terminal = assert_single_terminal(&audit.event_history);
    let RuntimeEvent::AttemptFailed {
        error: AttemptFailure::Model { error },
        ..
    } = terminal
    else {
        panic!("expected an explicit model-generation failure, got {terminal:?}");
    };
    assert_eq!(error.kind, ModelErrorKind::MalformedToolProposal);
    assert_eq!(
        error.malformed_tool_proposal,
        Some(MalformedToolProposalSource::StreamAssembly)
    );
    assert_outcome(
        &audit,
        &AttemptOutcome::Failed {
            error: AttemptFailure::Model {
                error: error.clone(),
            },
        },
    );

    assert_nothing_executed(&audit);
    assert!(
        assistant_texts(&audit).is_empty(),
        "no malformed generation may commit an Assistant message"
    );
    assert!(
        !canonical_text(&audit).contains("<parameter="),
        "malformed provider fragments must not enter canonical history"
    );
}

#[tokio::test]
async fn a_provider_declared_malformed_call_enters_the_same_recovery() {
    let call = write_call(serde_json::json!({"path": "notes.txt"}));
    let model = fake_model(vec![
        refused_generation(MalformedToolProposalSource::ProviderDeclared),
        tool_generation(&call),
        stop_generation("written"),
    ]);
    let tool = FakeTool::new(write_tool_definition(), success_result("ok"));
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, tools, &cancellation).await;

    assert!(matches!(
        audit.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
    assert_prompt_stable(&model);
    assert_eq!(corrective_requests(&model), vec![1]);
    assert!(
        runtime_feedback(&model.requests()[1])
            .expect("the corrective hint is the tail")
            .contains(CORRECTIVE_MARKER)
    );
    assert_eq!(retry_schedules(&audit.event_history), 1);
    assert_eq!(tool_messages(&audit).len(), 1);
}

#[tokio::test]
async fn malformed_then_valid_executes_the_tool_exactly_once() {
    let call = write_call(serde_json::json!({"path": "notes.txt"}));
    let model = fake_model(vec![
        leaking_generation(),
        tool_generation(&call),
        stop_generation("written"),
    ]);
    let tool = FakeTool::new(write_tool_definition(), success_result("ok"));
    let mut calls_seen = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, tools, &cancellation).await;

    assert!(matches!(
        audit.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
    assert_eq!(model.requests().len(), 3);
    assert_prompt_stable(&model);
    assert_eq!(corrective_requests(&model), vec![1]);
    assert_eq!(retry_schedules(&audit.event_history), 1);

    assert_eq!(
        calls_seen.borrow_and_update().len(),
        1,
        "the accepted call executes exactly once"
    );
    let settled = tool_messages(&audit);
    assert_eq!(settled.len(), 1, "exactly one ToolResult settles");
    assert!(matches!(
        settled[0].result.status,
        ToolExecutionStatus::Success
    ));
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
            .count(),
        1
    );

    assert_eq!(
        assistant_texts(&audit),
        vec![String::new(), "written".to_owned()],
        "only the accepted tool turn and the final answer are canonical"
    );
    assert!(!canonical_text(&audit).contains("<parameter="));
}

#[tokio::test]
async fn the_discarded_generation_never_reaches_a_later_request() {
    let call = write_call(serde_json::json!({"path": "notes.txt"}));
    let model = fake_model(vec![
        leaking_generation(),
        tool_generation(&call),
        stop_generation("written"),
    ]);
    let tool = FakeTool::new(write_tool_definition(), success_result("ok"));
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, tools, &cancellation).await;

    assert!(
        !reconstructed_request_text(&model).contains("<parameter=path>"),
        "the malformed generation must not be replayed to the model"
    );
    assert!(!canonical_text(&audit).contains("<parameter="));

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    assert_prompt_stable(&model);
    assert!(
        runtime_feedback(&requests[0]).is_none(),
        "the first generation has no corrective context"
    );
    let corrective = runtime_feedback(&requests[1]).expect("the corrective hint is the tail");
    assert!(
        corrective.contains(CORRECTIVE_MARKER),
        "the regeneration carries exactly one corrective hint"
    );
    assert!(
        runtime_feedback(&requests[2]).is_none(),
        "the corrective hint does not survive its generation into later requests"
    );
    assert!(!corrective.contains("notes.txt\n</parameter>"));
}

#[tokio::test]
async fn schema_rejection_stays_on_the_tool_path() {
    let call = write_call(serde_json::json!({"unexpected": true}));
    let model = fake_model(vec![tool_generation(&call), stop_generation("recovered")]);
    let tool = FakeTool::new(write_tool_definition(), success_result("unexpected"));
    let mut calls_seen = tool.calls();
    let mut tools = ToolRegistry::new();
    let mut definition = write_tool_definition();
    definition.input_schema = serde_json::json!({
        "type": "object",
        "properties": {"path": {"type": "string"}},
        "required": ["path"],
        "additionalProperties": false
    })
    .into();
    tools
        .register(definition, Arc::new(tool))
        .expect("register the strict tool");
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, tools, &cancellation).await;

    assert!(matches!(
        audit.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
    assert_eq!(
        model.requests().len(),
        2,
        "a schema rejection causes no regeneration"
    );
    assert_eq!(
        retry_schedules(&audit.event_history),
        0,
        "a schema rejection never enters model-generation recovery"
    );
    assert!(
        audit
            .event_history
            .iter()
            .all(|event| !matches!(event, RuntimeEvent::ModelRequestFailed { .. })),
        "the generation itself succeeded"
    );

    let settled = tool_messages(&audit);
    assert_eq!(settled.len(), 1);
    assert!(matches!(
        settled[0].result.status,
        ToolExecutionStatus::Failed { .. }
    ));
    assert!(
        calls_seen.borrow_and_update().is_empty(),
        "preflight rejected the call before the executor"
    );
    assert_prompt_stable(&model);
    assert_eq!(corrective_requests(&model), [] as [usize; 0]);
}

#[tokio::test]
async fn a_transient_retry_does_not_restore_the_malformed_budget() {
    let model = fake_model(vec![
        refused_generation(MalformedToolProposalSource::StreamAssembly),
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient("temporary throttle")),
        ],
        refused_generation(MalformedToolProposalSource::StreamAssembly),
        stop_generation("this generation must never be requested"),
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, ToolRegistry::new(), &cancellation).await;

    assert_eq!(
        model.requests().len(),
        3,
        "one malformed regeneration plus one transient retry, and no more"
    );
    assert_prompt_stable(&model);
    assert_eq!(
        corrective_requests(&model),
        vec![1, 2],
        "every actual request of the corrective generation carries the hint"
    );
    let terminal = assert_single_terminal(&audit.event_history);
    let RuntimeEvent::AttemptFailed {
        error: AttemptFailure::Model { error },
        ..
    } = terminal
    else {
        panic!("expected an explicit model-generation failure, got {terminal:?}");
    };
    assert_eq!(error.kind, ModelErrorKind::MalformedToolProposal);
    assert_nothing_executed(&audit);
}

#[tokio::test]
async fn a_malformed_regeneration_does_not_multiply_the_transient_budget() {
    let mut scripts = vec![refused_generation(
        MalformedToolProposalSource::StreamAssembly,
    )];
    for ordinal in 0..4 {
        scripts.push(vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient(&format!("temporary throttle {ordinal}"))),
        ]);
    }
    scripts.push(stop_generation("this generation must never be requested"));
    let model = fake_model(scripts);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, ToolRegistry::new(), &cancellation).await;

    assert_eq!(
        model.requests().len(),
        5,
        "one malformed generation, its single regeneration, and the three \
         transient retries the generic budget already allowed"
    );
    assert_prompt_stable(&model);
    assert_eq!(
        corrective_requests(&model),
        vec![1, 2, 3, 4],
        "all four corrective actual requests carry the same tail hint"
    );
    let terminal = assert_single_terminal(&audit.event_history);
    let RuntimeEvent::AttemptFailed {
        error: AttemptFailure::Model { error },
        ..
    } = terminal
    else {
        panic!("expected a model failure, got {terminal:?}");
    };
    assert_eq!(
        error.kind,
        ModelErrorKind::RateLimit,
        "the terminal is the exhausted transient budget, not a malformed loop"
    );
    assert_nothing_executed(&audit);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_before_the_regeneration_wins_over_the_budget() {
    let (release, release_rx) = support::fake::model_release();
    let mut first = leaking_generation();
    first.push(FakeStep::ParkUntilReleased(release_rx));
    let model = fake_model(vec![
        first,
        stop_generation("this generation must never be requested"),
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);

    let controller_cancellation = cancellation.clone();
    let mut parked = model.parked();
    let controller = tokio::spawn(async move {
        parked
            .wait_for(|is_parked| *is_parked)
            .await
            .expect("the model park watch stays open");
        controller_cancellation.cancel();
        release.send_replace(true);
    });

    let audit = run(&model, ToolRegistry::new(), &cancellation).await;
    controller.await.expect("controller task");

    assert_eq!(
        model.requests().len(),
        1,
        "no model request may start after cancellation is observable"
    );
    assert_eq!(runtime_feedback(&model.requests()[0]), None);
    assert!(
        matches!(
            audit.outcome,
            AttemptOutcome::Cancelled {
                reason: CancellationReason::UserRequested
            }
        ),
        "unexpected outcome: {:?}",
        audit.outcome
    );
    assert_single_terminal(&audit.event_history);
    assert_nothing_executed(&audit);
    assert_eq!(assistant_texts(&audit), [] as [std::string::String; 0]);
}

/// The corrective hint belongs to the corrective **generation**, not to one
/// actual request.
///
/// A malformed generation authorizes exactly one corrective generation. The
/// first actual request that tries to realize it fails in transport before
/// producing any generation at all, so the transient retry that follows is
/// still the *same* semantic generation and must carry the same corrective
/// hint. A hint consumed at request-construction time would silently drop
/// here, and the model would be asked to regenerate the step with no idea
/// why its previous answer was discarded.
///
/// ```text
/// #0  malformed generation
/// #1  corrective generation, attempt 1 -> transport/rate-limit failure
/// #2  corrective generation, attempt 2 -> valid ToolCall
/// #3  ordinary tool-result continuation
/// ```
#[tokio::test]
async fn the_corrective_hint_survives_a_transient_actual_request_failure() {
    let call = write_call(serde_json::json!({"path": "notes.txt"}));
    let model = fake_model(vec![
        leaking_generation(),
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(transient("temporary throttle")),
        ],
        tool_generation(&call),
        stop_generation("written"),
    ]);
    let tool = FakeTool::new(write_tool_definition(), success_result("ok"));
    let mut calls_seen = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, tools, &cancellation).await;

    assert_eq!(model.requests().len(), 4);
    assert_prompt_stable(&model);
    assert_eq!(
        corrective_requests(&model),
        vec![1, 2],
        "every actual request realizing the corrective generation carries the hint"
    );

    assert_eq!(model.requests().len(), 4);

    assert!(!reconstructed_request_text(&model).contains("<parameter=path>"));
    assert!(!canonical_text(&audit).contains("<parameter="));
    let hint = runtime_feedback(&model.requests()[2]).expect("the corrective hint is the tail");
    assert!(!hint.contains("notes.txt\n</parameter>"));
    assert!(runtime_feedback(&model.requests()[3]).is_none());

    assert_eq!(
        calls_seen.borrow_and_update().len(),
        1,
        "the accepted call executes exactly once"
    );
    let settled = tool_messages(&audit);
    assert_eq!(settled.len(), 1, "exactly one ToolResult settles");
    assert!(matches!(
        settled[0].result.status,
        ToolExecutionStatus::Success
    ));
    assert_outcome(
        &audit,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
}

/// The same invariant across the other recovery that produces further actual
/// requests of one semantic generation: a context-overflow rejection.
///
/// The overflow interrupts the corrective generation before it produced any
/// model outcome. Compaction rebuilds a smaller frozen state and issues
/// another actual request — still the same corrective generation, so it must
/// still carry the corrective hint.
///
/// ```text
/// #0  malformed generation
/// #1  corrective generation, attempt 1 -> context window exceeded
/// #2  corrective generation, attempt 2 (post-compaction) -> ordinary answer
/// ```
#[tokio::test]
async fn the_corrective_hint_survives_context_overflow_recovery() {
    let model = fake_model(vec![
        leaking_generation(),
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(overflow("provider context window exceeded")),
        ],
        stop_generation("answered without a tool"),
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run_with_runtime(
        &model,
        ToolRegistry::new(),
        &cancellation,
        compacting_runtime(),
    )
    .await;

    assert_eq!(model.requests().len(), 3);
    assert_prompt_stable(&model);
    assert_eq!(
        corrective_requests(&model),
        vec![1, 2],
        "compaction recovers an actual request, not the corrective generation"
    );
    assert!(!canonical_text(&audit).contains("<parameter="));
    assert_outcome(
        &audit,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
}

#[tokio::test]
async fn the_corrective_hint_is_cleared_when_its_generation_resolves() {
    let call = write_call(serde_json::json!({"path": "notes.txt"}));
    let model = fake_model(vec![
        refused_generation(MalformedToolProposalSource::StreamAssembly),
        tool_generation(&call),
        stop_generation("written"),
    ]);
    let tool = FakeTool::new(write_tool_definition(), success_result("ok"));
    let mut calls_seen = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, tools, &cancellation).await;

    assert_prompt_stable(&model);
    assert_eq!(
        corrective_requests(&model),
        vec![1],
        "only the corrective generation carries the hint"
    );
    assert!(
        runtime_feedback(&model.requests()[2]).is_none_or(|text| !text.contains(MALFORMED_MARKER)),
        "no fragment of the corrective reason survives into the continuation"
    );
    assert_eq!(
        calls_seen.borrow_and_update().len(),
        1,
        "the accepted call executes exactly once"
    );
    assert_outcome(
        &audit,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
}

#[tokio::test]
async fn bad_json_arguments_settle_failed_and_replay_the_placeholder() {
    let raw = "{\"path\":\"notes.txt\"";
    let call = malformed_arguments_call("call-bad-json", raw);
    let reason = call
        .arguments_error
        .clone()
        .expect("the parser records why the text was unusable");
    assert_eq!(call.arguments, serde_json::json!({}));
    assert!(reason.contains(raw), "the reason retains the raw fragment");

    let model = fake_model(vec![
        generation(ModelFinishReason::ToolCalls, vec![call_at(0, &call, raw)]),
        stop_generation("recovered"),
    ]);
    let tool = FakeTool::new(write_tool_definition(), success_result("ok"));
    let mut calls_seen = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, tools, &cancellation).await;

    assert_outcome(
        &audit,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(model.requests().len(), 2);
    assert_prompt_stable(&model);
    assert_eq!(corrective_requests(&model), [] as [usize; 0]);
    assert!(
        calls_seen.borrow_and_update().is_empty(),
        "preflight rejected the call before the executor"
    );
    assert_no_tool_execution(&audit);
    let failures = failed_results(&audit);
    assert_eq!(failures.len(), 1);
    assert!(
        failures[0].contains("Invalid arguments for tool \"write_file\""),
        "{}",
        failures[0]
    );
    assert!(failures[0].contains(&reason), "{}", failures[0]);

    let request = &model.requests()[1];
    let prepared =
        rustx_host::adapter::validation::prepare_request(request.clone(), request.protocol())
            .expect("the replay request validates and translates");
    let wire: serde_json::Value =
        serde_json::from_slice(prepared.encoded_body()).expect("the prepared body is JSON");
    let calls = wire["messages"]
        .as_array()
        .expect("wire messages")
        .iter()
        .filter_map(|message| message.get("tool_calls"))
        .filter_map(serde_json::Value::as_array)
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["function"]["name"], "write_file");
    assert_eq!(
        calls[0]["function"]["arguments"], "{}",
        "the provider-facing replay carries only the placeholder"
    );
    let assistant = wire["messages"]
        .as_array()
        .expect("wire messages")
        .iter()
        .find(|message| message.get("tool_calls").is_some())
        .expect("the assistant tool turn")
        .to_string();
    assert!(
        !assistant.contains("Received arguments"),
        "the assistant replay excludes runtime-only error evidence: {assistant}"
    );
    assert!(
        !assistant.contains(raw),
        "the assistant replay excludes the malformed fragment: {assistant}"
    );
}

#[tokio::test]
async fn an_undeclared_tool_settles_failed_and_the_model_continues() {
    let call = undeclared_call("call-undeclared", "write_fil");
    let model = fake_model(vec![tool_generation(&call), stop_generation("recovered")]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, ToolRegistry::new(), &cancellation).await;

    assert_outcome(
        &audit,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(model.requests().len(), 2);
    assert_prompt_stable(&model);
    assert_eq!(corrective_requests(&model), [] as [usize; 0]);
    assert_no_tool_execution(&audit);

    let settled = tool_messages(&audit);
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].tool_id.as_str(), UNDECLARED_TOOL_ID);
    let ToolExecutionStatus::Failed { error } = &settled[0].result.status else {
        panic!("the undeclared call must fail");
    };
    assert!(error.contains("is not declared"), "{error}");
    assert_eq!(
        assistant_texts(&audit),
        vec![String::new(), "recovered".to_owned()]
    );
}

#[tokio::test]
async fn a_mixed_batch_executes_the_good_call_and_fails_the_bad_one() {
    let raw = "{\"path\":\"notes.txt\"";
    let bad = malformed_arguments_call("call-bad", raw);
    let good = ScriptedCall {
        id: "call-good",
        tool_id: "tool-write",
        name: "write_file",
        arguments: serde_json::json!({"path": "notes.txt"}),
    };
    let good_call = accepted_call(&good);
    let good_raw = serde_json::to_string(&good_call.arguments).expect("arguments serialize");
    let model = fake_model(vec![
        generation(
            ModelFinishReason::ToolCalls,
            vec![call_at(0, &bad, raw), call_at(1, &good_call, &good_raw)],
        ),
        stop_generation("recovered"),
    ]);
    let tool = FakeTool::new(write_tool_definition(), success_result("ok"));
    let mut calls_seen = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, tools, &cancellation).await;

    assert_outcome(
        &audit,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(model.requests().len(), 2);
    assert_prompt_stable(&model);
    assert_eq!(corrective_requests(&model), [] as [usize; 0]);
    assert_eq!(
        calls_seen.borrow_and_update().len(),
        1,
        "only the usable sibling executes"
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
            .count(),
        1
    );
    let settled = tool_messages(&audit);
    assert_eq!(settled.len(), 2);
    assert_eq!(settled[0].tool_call_id, ToolCallId::new("call-bad"));
    assert!(matches!(
        settled[0].result.status,
        ToolExecutionStatus::Failed { .. }
    ));
    assert_eq!(settled[1].tool_call_id, ToolCallId::new("call-good"));
    assert!(matches!(
        settled[1].result.status,
        ToolExecutionStatus::Success
    ));
}

#[tokio::test]
async fn length_truncated_tool_calls_settle_failed_without_execution() {
    let first = write_call(serde_json::json!({"path": "first.txt"}));
    let second = ScriptedCall {
        id: "call-202",
        tool_id: "tool-write",
        name: "write_file",
        arguments: serde_json::json!({"path": "second.txt"}),
    };
    let model = fake_model(vec![
        two_call_generation_with_finish(&first, &second, ModelFinishReason::Length),
        stop_generation("recovered"),
    ]);
    let tool = FakeTool::new(write_tool_definition(), success_result("ok"));
    let mut calls_seen = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, tools, &cancellation).await;

    assert_outcome(
        &audit,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(model.requests().len(), 2);
    assert_prompt_stable(&model);
    assert_eq!(corrective_requests(&model), [] as [usize; 0]);
    assert!(
        calls_seen.borrow_and_update().is_empty(),
        "a truncated turn executes nothing"
    );
    assert_no_tool_execution(&audit);
    let failures = failed_results(&audit);
    assert_eq!(failures.len(), 2);
    for failure in &failures {
        assert!(
            failure.contains("the response hit the output token limit"),
            "{failure}"
        );
    }
}

#[tokio::test]
async fn three_consecutive_malformed_batches_terminate_with_the_limit() {
    let model = fake_model(vec![
        tool_generation(&undeclared_call("call-limit-0", "missing")),
        tool_generation(&undeclared_call("call-limit-1", "missing")),
        tool_generation(&undeclared_call("call-limit-2", "missing")),
        stop_generation("this generation must never be requested"),
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, ToolRegistry::new(), &cancellation).await;

    assert_eq!(
        model.requests().len(),
        3,
        "the third malformed batch ends the attempt"
    );
    assert_prompt_stable(&model);
    let terminal = assert_single_terminal(&audit.event_history);
    assert!(
        matches!(
            terminal,
            RuntimeEvent::AttemptFailed {
                error: AttemptFailure::Runtime {
                    error: RuntimeError::MalformedToolCallLimit { batches: 3 }
                },
                ..
            }
        ),
        "unexpected terminal: {terminal:?}"
    );
    assert_outcome(
        &audit,
        &AttemptOutcome::Failed {
            error: AttemptFailure::Runtime {
                error: RuntimeError::MalformedToolCallLimit { batches: 3 },
            },
        },
    );
    assert_no_tool_execution(&audit);
    let failures = failed_results(&audit);
    assert_eq!(
        failures.len(),
        3,
        "every call of every malformed batch has a committed result"
    );
    for failure in &failures {
        assert!(failure.contains("is not declared"), "{failure}");
    }
}

#[tokio::test]
async fn a_good_batch_resets_the_malformed_batch_count() {
    let good = write_call(serde_json::json!({"path": "notes.txt"}));
    let model = fake_model(vec![
        tool_generation(&undeclared_call("call-reset-0", "missing")),
        tool_generation(&undeclared_call("call-reset-1", "missing")),
        tool_generation(&good),
        tool_generation(&undeclared_call("call-reset-2", "missing")),
        tool_generation(&undeclared_call("call-reset-3", "missing")),
        stop_generation("recovered"),
    ]);
    let tool = FakeTool::new(write_tool_definition(), success_result("ok"));
    let mut calls_seen = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, tools, &cancellation).await;

    assert_outcome(
        &audit,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(
        model.requests().len(),
        6,
        "five tool batches and the final answer"
    );
    assert_prompt_stable(&model);
    assert_eq!(corrective_requests(&model), [] as [usize; 0]);
    assert_eq!(
        calls_seen.borrow_and_update().len(),
        1,
        "only the good batch executes"
    );
    let settled = tool_messages(&audit);
    assert_eq!(settled.len(), 5);
    let failures = settled
        .iter()
        .filter(|message| matches!(message.result.status, ToolExecutionStatus::Failed { .. }))
        .count();
    assert_eq!(failures, 4);
    assert_eq!(
        settled
            .iter()
            .filter(|message| matches!(message.result.status, ToolExecutionStatus::Success))
            .count(),
        1
    );
}

#[tokio::test]
async fn a_missing_call_id_regenerates_with_the_hint_in_the_request_tail() {
    let model = fake_model(vec![
        refused_generation(MalformedToolProposalSource::StreamAssembly),
        stop_generation("recovered"),
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(&model, ToolRegistry::new(), &cancellation).await;

    assert_outcome(
        &audit,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(
        model.requests().len(),
        2,
        "one malformed generation authorizes exactly one regeneration"
    );
    assert_eq!(retry_schedules(&audit.event_history), 1);
    assert_prompt_stable(&model);
    assert_eq!(corrective_requests(&model), vec![1]);
    assert_eq!(runtime_feedback(&model.requests()[0]), None);
    let hint = runtime_feedback(&model.requests()[1]).expect("the corrective hint is the tail");
    assert!(hint.contains(CORRECTIVE_MARKER), "{hint}");
    assert!(hint.contains(MALFORMED_MARKER), "{hint}");
    assert_eq!(assistant_texts(&audit), vec!["recovered"]);
}

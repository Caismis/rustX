use super::super::{common, support};

use support::model::{FixtureModel, ScriptedAdapterFactory, fixture_session_model};
use support::user;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::DurableExecutionAudit as AgentExecutionResult;
use rustx::runtime::identity::{
    AgentId, AttemptId, ConversationId, MessageId, RequestId, ToolCallId, ToolId,
};
use rustx::runtime::inbound::ConversationInboundMailbox;
use rustx::tools::executor::ToolRegistry;
use rustx_events::types::{AttemptFailure, AttemptOutcome, RuntimeEvent};
use rustx_model::event::ModelEvent;
use rustx_model::input::ModelInputMessage;
use rustx_model::types::{ModelRequest, ModelUsage};
use rustx_session::working_set::WorkingSet;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    AssistantContentBlock, ContentBlockIndex, ContextKind, InboundKind, MessageBlock,
    UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::continuation::{
    AnthropicContinuation, OpenAiResponsesContinuation, ProviderContinuationState,
};
use rustx_transcript::runtime::types::CancellationReason;
use support::context::{FakeContextSummarizer, FakeSummaryStep, ScriptedEstimator};
use support::fake::{
    FakeModel, FakeStep, FakeTool, ScriptedCall, fake_model, model_release, success_result,
    tool_call_events,
};
use {
    rustx::agent::{AgentExecution, AgentExecutionRequest},
    rustx_host::cancellation::AgentCancellation,
};
use {
    rustx::context::{
        ContextAssembly, ContextEngine, ContextProposal, ContextRuntime, UserMessageProposal,
    },
    rustx_host::tokens::TokenEstimator,
    rustx_model::context::engine::{CompactionBudgets, ContextConfig},
    rustx_model::context::error::{ContextError, ContextErrorKind},
};

fn started() -> ModelEvent {
    ModelEvent::Started
}

fn text_delta(index: u32, delta: &str) -> ModelEvent {
    ModelEvent::TextDelta {
        block_index: ContentBlockIndex::new(index),
        text: delta.to_owned(),
    }
}

const VALID_SUMMARY_JSON: &str = r#"{"goal":"summary","constraints_and_preferences":[],"progress":{"done":[],"in_progress":[],"blocked":[]},"key_decisions":[],"next_steps":[],"critical_context":[],"retrieval_cues":[]}"#;

fn assert_complete_user_fragment(
    request: &rustx::context::SummaryRequest,
    sources: &[ModelInputMessage],
) {
    let fragment = request.fragment.as_ref().expect("detached source fragment");
    assert!(
        request.retired.is_empty(),
        "fragments are not canonical messages"
    );
    assert_eq!(fragment.ranges.len(), sources.len());
    let mut pieces = Vec::new();
    for (index, (range, source)) in fragment.ranges.iter().zip(sources).enumerate() {
        let mut rendered = String::new();
        let cue_ref = u32::try_from(index + 1).unwrap();
        crate::context::summarizer::append_summary_message(source, Some(cue_ref), &mut rendered);
        assert_eq!(range.projection_index as usize, index);
        assert_eq!(
            range.role,
            rustx_model::auxiliary::AuxiliarySourceRole::User
        );
        assert_eq!(range.byte_start, 0);
        assert_eq!(range.byte_end as usize, rendered.len());
        if !rendered.is_empty() {
            pieces.push(rendered);
        }
    }
    assert_eq!(fragment.text, pieces.join("\n\n"));
}

fn assert_summary_original_sources(
    store: &rustx_session::Session,
    request: &ModelRequest,
    expected: &[MessageBlock],
) {
    let summary = request
        .messages
        .iter()
        .find_map(|message| match message {
            ModelInputMessage::Derived(derived)
                if derived
                    .transformations
                    .contains(&rustx_model::projected::SemanticTransformation::Summary) =>
            {
                Some(derived)
            }
            _ => None,
        })
        .expect("the request contains a derived Summary");
    assert_eq!(summary.sources.len(), 0);
    let Some(owner) = summary.checkpoint_sources.single() else {
        panic!("one checkpoint owner")
    };
    assert_eq!(owner.conversation_id, conversation());
    let checkpoint = store.projection_checkpoint(&owner.checkpoint_id).unwrap();
    assert_eq!(checkpoint.fingerprint, owner.content_digest);
    let rustx_model::context::checkpoint::CheckpointMessage::Derived(stored) =
        &checkpoint.candidate.items.first().unwrap().message
    else {
        panic!("expected stored Summary")
    };
    assert_eq!(stored.message, summary.message);
    assert_eq!(stored.sources.len(), expected.len());
    for original in expected {
        assert!(
            stored
                .sources
                .iter()
                .any(|source| source.conversation_id == conversation() && source.matches(original)),
            "each retired Original retains its exact identity and digest"
        );
    }
}

pub(super) fn assert_reminder_activation_refresh(
    before: &rustx::model::snapshot::RequestSnapshot,
    after: &rustx::model::snapshot::RequestSnapshot,
    request: &ModelRequest,
) {
    use rustx::runtime::identity::{ContextContributorIdentity, NativeContextContributor};
    use rustx_transcript::context::assembly::ContributorGeneration;

    let owner = ContextContributorIdentity::Native(NativeContextContributor::PermissionReminder);
    assert_eq!(before.context_generation.id, after.context_generation.id);
    assert!(
        before.canonical_frontier < after.canonical_frontier,
        "the retry start durably admits its newly armed reminder"
    );
    assert!(
        !before
            .context_generation
            .contributors
            .iter()
            .any(|entry| entry.identity == owner)
    );
    assert_eq!(
        before
            .context_generation
            .contributors
            .iter()
            .filter(|entry| entry.identity
                != ContextContributorIdentity::Native(NativeContextContributor::AgentStatus))
            .cloned()
            .collect::<Vec<_>>(),
        after
            .context_generation
            .contributors
            .iter()
            .filter(|entry| entry.identity != owner
                && entry.identity
                    != ContextContributorIdentity::Native(NativeContextContributor::AgentStatus))
            .cloned()
            .collect::<Vec<_>>(),
        "activation preserves all originally accepted contributor metadata",
    );
    assert_eq!(
        after
            .context_generation
            .contributors
            .iter()
            .filter(|entry| entry.identity == owner)
            .cloned()
            .collect::<Vec<_>>(),
        vec![ContributorGeneration {
            identity: owner.clone(),
            attestation: None
        }],
    );
    assert_eq!(before.system_sections, after.system_sections);
    assert_eq!(
        before.effective_system_prompt,
        after.effective_system_prompt
    );
    assert!(
        !after
            .system_sections
            .iter()
            .any(|section| section.contributor == owner)
    );
    assert_started_permission_reminder(after, request);
}

fn assert_started_permission_reminder(
    after: &rustx::model::snapshot::RequestSnapshot,
    request: &ModelRequest,
) -> u64 {
    let owner = rustx::runtime::identity::ContextContributorIdentity::Native(
        rustx::runtime::identity::NativeContextContributor::PermissionReminder,
    );
    let reminders = after
        .contributions
        .iter()
        .filter(|entry| entry.producer == owner)
        .collect::<Vec<_>>();
    assert_eq!(
        reminders.len(),
        1,
        "one reminder belongs to this request start"
    );
    let reminder = reminders[0];
    assert_eq!(reminder.metadata, ContextKind::NativeEnvironment);
    assert_eq!(reminder.presentation, None);
    assert_eq!(
        reminder.emissions,
        [] as [rustx_transcript::message::types::ContributionEmission; 0]
    );
    let messages = request
        .messages
        .iter()
        .filter_map(rustx_model::input::ModelInputMessage::as_canonical)
        .filter(|message| message.id() == &reminder.message_id)
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 1);
    let MessageBlock::User(user) = messages[0] else {
        panic!("the reminder is canonical User context");
    };
    assert_eq!(
        user.source,
        rustx_transcript::message::types::UserSource::Runtime
    );
    assert_eq!(
        user.kind,
        InboundKind::Context(ContextKind::NativeEnvironment)
    );
    let [UserContentBlock::Text(reminder)] = user.content.as_slice() else {
        panic!("expected one permission reminder");
    };
    assert_eq!(
        reminder.text,
        format!(
            "<system-reminder>\n{}\n</system-reminder>",
            rustx_transcript::runtime::permission::reminder::permission_reminder_text(
                after.permission_mode
            )
        )
    );
    assert_eq!(
        after
            .effective_system_prompt
            .matches("Execution permission mode:")
            .count(),
        0
    );
    u64::try_from(reminder.text.len()).unwrap()
}

fn done(reason: ModelFinishReason) -> ModelEvent {
    ModelEvent::Completed {
        finish_reason: reason,
        usage: None,
    }
}

fn done_with_usage(reason: ModelFinishReason, input_tokens: u64) -> ModelEvent {
    ModelEvent::Completed {
        finish_reason: reason,
        usage: Some(ModelUsage {
            input_tokens: Some(input_tokens),
            output_tokens: Some(4),
            total_tokens: Some(input_tokens + 4),
            details: None,
        }),
    }
}

fn fail(kind: rustx_model::error::ModelErrorKind, message: &str) -> ModelEvent {
    ModelEvent::Failed {
        error: rustx_model::error::ModelError {
            kind,
            message: message.to_owned(),
            retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
            retry_after_ms: None,
            provider_code: None,
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }
}

fn overflow_event() -> ModelEvent {
    fail(
        rustx_model::error::ModelErrorKind::ContextWindowExceeded,
        "context window exceeded",
    )
}

fn overflow_error() -> rustx_model::error::ModelError {
    rustx_model::error::ModelError {
        kind: rustx_model::error::ModelErrorKind::ContextWindowExceeded,
        message: "context window exceeded".to_owned(),
        retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
        retry_after_ms: None,
        provider_code: None,
        context_overflow: None,
        malformed_tool_proposal: None,
        timeout_phase: None,
        generation: None,
    }
}

use rustx_host::adapter::openai::coded_overflow_error;
fn request(
    attempt: &str,
    initial_messages: Vec<MessageBlock>,
    max_output_tokens: u32,
    model: &Arc<FakeModel>,
) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-a"),
        conversation_id: conversation(),
        attempt_id: AttemptId::new(attempt),
        conversation: state(initial_messages),
        initial_turn_trigger: rustx::agent::InitialTurnTrigger::Continuation,
        model: support::attempt_model_with_window(
            model.clone(),
            "fake-model",
            10_000_000,
            max_output_tokens.max(1),
        ),
    }
}

fn assistant_message_id(turn: u32) -> MessageId {
    MessageId::new(format!("attempt-1-agent-{turn}"))
}

fn retry_message_id(turn: u32) -> MessageId {
    MessageId::new(format!("attempt-1-agent-{turn}-retry-1"))
}

use support::audit::{assert_outcome, assert_single_terminal, assert_trace};

fn scripted_call() -> ScriptedCall {
    ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    }
}

fn tool_registry_with_alpha() -> ToolRegistry {
    let mut tools = ToolRegistry::new();
    FakeTool::new(common::tool("alpha", "tool-alpha"), success_result("ok")).register(&mut tools);
    tools
}

fn runtime_with(
    window: u64,
    reserve: u64,
    keep_recent: u64,
    estimator: Arc<dyn TokenEstimator>,
    summarizer: FakeContextSummarizer,
) -> ContextRuntime {
    ContextRuntime::with_scripted_summarizer(
        engine(window, reserve, keep_recent, estimator),
        Arc::new(summarizer),
        None,
        CompactionBudgets::new(1, 1, 1_000_000),
    )
}

fn runtime_with_status(
    window: u64,
    reserve: u64,
    keep_recent: u64,
    estimator: Arc<dyn TokenEstimator>,
    summarizer: FakeContextSummarizer,
) -> ContextRuntime {
    ContextRuntime::with_scripted_summarizer(
        engine(window, reserve, keep_recent, estimator),
        Arc::new(summarizer),
        Some(rustx::context::AgentStatusEngine::new(
            rustx::context::AgentStatusConfig::default(),
            Arc::new(FixedClock(fixed_time())),
        )),
        CompactionBudgets::new(1, 1, 1_000_000),
    )
}

fn runtime_with_assembly(
    window: u64,
    reserve: u64,
    keep_recent: u64,
    estimator: Arc<dyn TokenEstimator>,
    summarizer: FakeContextSummarizer,
    assembly: ContextAssembly,
    status: Option<rustx::context::AgentStatusEngine>,
) -> ContextRuntime {
    ContextRuntime::with_scripted_summarizer_and_assembly(
        engine(window, reserve, keep_recent, estimator),
        Arc::new(summarizer),
        status,
        assembly,
        CompactionBudgets::new(1, 1, 1_000_000),
    )
}

struct CountingPreStepPolicy {
    evaluations: Arc<AtomicUsize>,
}

impl rustx::agent::PreStepPolicy for CountingPreStepPolicy {
    fn evaluate<'a>(
        &'a self,
        _batch: &'a rustx::agent::PreStepBatch<'a>,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<rustx::agent::PreStepDecision, rustx::agent::LifecycleError>,
    > {
        self.evaluations.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(rustx::agent::PreStepDecision::Enter) })
    }
}

fn assert_no_compaction_committed(result: &AgentExecutionResult) {
    assert_eq!(
        result.projections,
        [] as [rustx_session::projection::ProjectionCheckpoint; 0]
    );
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. }))
    );
}

fn committed_summary(result: &AgentExecutionResult) -> &rustx_model::projected::ProjectedMessage {
    let checkpoint = result
        .projections
        .last()
        .expect("successful compaction has a durable checkpoint");
    checkpoint
        .candidate
        .items
        .first()
        .and_then(|item| match &item.message {
            rustx_model::context::checkpoint::CheckpointMessage::Derived(message)
                if message
                    .transformations
                    .contains(&rustx_model::projected::SemanticTransformation::Summary) =>
            {
                Some(&message.message)
            }
            _ => None,
        })
        .expect("summary checkpoint contains a Derived Summary")
}
fn summary_content(result: &AgentExecutionResult) -> &[UserContentBlock] {
    let rustx_model::projected::ProjectedMessage::User { content, .. } = committed_summary(result)
    else {
        panic!("summary has User semantics without canonical identity")
    };
    content
}
fn compaction_event(result: &AgentExecutionResult, started: bool) -> RuntimeEvent {
    result
        .event_history
        .iter()
        .find(|event| {
            if started {
                matches!(event, RuntimeEvent::CompactionStarted { .. })
            } else {
                matches!(event, RuntimeEvent::CompactionCompleted { .. })
            }
        })
        .unwrap()
        .clone()
}
fn operation(result: &AgentExecutionResult) -> rustx::runtime::identity::CompactionOperationId {
    let RuntimeEvent::CompactionStarted { operation_id, .. } = compaction_event(result, true)
    else {
        unreachable!()
    };
    operation_id
}

#[derive(Debug, Clone, Copy)]
struct FixedClock(chrono::DateTime<chrono::Utc>);

impl rustx::context::AgentStatusClock for FixedClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.0
    }
}

fn fixed_time() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-08-07T12:00:00Z")
        .expect("fixed timestamp")
        .with_timezone(&chrono::Utc)
}

fn fresh_request(
    attempt: &str,
    initial_messages: Vec<MessageBlock>,
    model: &Arc<FakeModel>,
) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-a"),
        conversation_id: conversation(),
        attempt_id: AttemptId::new(attempt),
        conversation: state(initial_messages),
        initial_turn_trigger: rustx::agent::InitialTurnTrigger::FreshInbound(
            rustx::runtime::inbound::FreshInboundTurn::new(vec![MessageId::new("msg-inbound-1")])
                .expect("valid fresh turn"),
        ),
        model: support::attempt_model_with_window(model.clone(), "fake-model", 10_000_000, 1),
    }
}

fn fresh_user(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(fixed_time()),
    })
}

fn native_request(
    attempt: &str,
    history: Vec<MessageBlock>,
    model: &Arc<FakeModel>,
    state: &ProviderContinuationState,
) -> AgentExecutionRequest {
    let (protocol, stateless) = match state {
        ProviderContinuationState::Anthropic(_) => (
            rustx_declarations::model::protocol::ModelProtocol::AnthropicMessages,
            false,
        ),
        ProviderContinuationState::OpenAiResponses(state) => (
            rustx_declarations::model::protocol::ModelProtocol::OpenAiResponses,
            matches!(state, OpenAiResponsesContinuation::Stateless { .. }),
        ),
    };
    let mut fixture = FixtureModel::text("fixture/native", protocol)
        .with_context_window(10_000_000)
        .with_max_output_tokens(1);
    if stateless {
        fixture.compat = serde_json::json!({"responsesStorage":"stateless"});
    }
    let mut input = request(attempt, history, 1, model);
    input.model = fixture_session_model(
        &[fixture],
        "fixture/native",
        &ScriptedAdapterFactory::new(model.clone()),
    )
    .snapshot()
    .unwrap();
    input
}

async fn run_continuation_case(
    emit_continuation: bool,
    state: ProviderContinuationState,
    window: u64,
    summarizer: FakeContextSummarizer,
) -> (common::DurableExecutionAudit, Vec<ModelRequest>) {
    let scripted = scripted_call();
    let call_block_index = u32::from(emit_continuation);
    let mut turn1 = vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(tool_call_events(call_block_index, &scripted)[0].clone()),
        FakeStep::Emit(tool_call_events(call_block_index, &scripted)[1].clone()),
        FakeStep::Emit(tool_call_events(call_block_index, &scripted)[2].clone()),
        FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
    ];
    if emit_continuation {
        turn1.insert(
            1,
            FakeStep::Emit(ModelEvent::ContinuationState {
                block_index: ContentBlockIndex::new(0),
                state: state.clone(),
            }),
        );
    }
    let model = fake_model(vec![
        turn1,
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "final")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = tool_registry_with_alpha();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let runtime = runtime_with(window, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            native_request("attempt-1", vec![user("msg-user-1", "hi")], &model, &state),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );
    let requests = model.requests();
    (result, requests)
}

fn anthropic_state() -> ProviderContinuationState {
    ProviderContinuationState::Anthropic(AnthropicContinuation {
        opaque: serde_json::json!({"type":"thinking", "thinking":"native reasoning", "signature": "sig-1"}).into(),
    })
}

fn stored_state() -> ProviderContinuationState {
    ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stored {
        previous_response_id: "resp_abc".to_owned(),
    })
}

fn stateless_state() -> ProviderContinuationState {
    ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless {
        items: vec![
            serde_json::json!({
                "type": "reasoning",
                "id": "rs_1",
                "encrypted_content": "opaque"
            }),
            serde_json::json!({"type":"function_call", "id":"fc_1", "call_id":"call-1", "name":"alpha", "arguments":"{}"}),
        ].into(),
    })
}

fn inbound_user(id: &str, text: &str, source: UserSource) -> UserMessageBlock {
    UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source,
        kind: InboundKind::Message,
        timestamp: Some(
            chrono::DateTime::parse_from_rfc3339("2026-08-07T12:00:00Z")
                .expect("parse fixed timestamp")
                .with_timezone(&chrono::Utc),
        ),
    }
}

fn block_id(block: &MessageBlock) -> String {
    match block {
        MessageBlock::User(user) => user.id.to_string(),
        MessageBlock::Assistant(assistant) => assistant.id.to_string(),
        MessageBlock::Tool(tool) => tool.id.to_string(),
    }
}

fn parked_two_turn_model(release: tokio::sync::watch::Receiver<bool>) -> Arc<FakeModel> {
    fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "doing")),
            FakeStep::ParkUntilReleased(release),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ])
}

fn controller_enqueue_a_and_b(
    model: &FakeModel,
    mailbox: &ConversationInboundMailbox,
    release: tokio::sync::watch::Sender<bool>,
) -> tokio::task::JoinHandle<()> {
    let controller_mailbox = mailbox.clone();
    let mut model_parked = model.parked();
    tokio::spawn(async move {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            model_parked.wait_for(|is_parked| *is_parked),
        )
        .await
        .expect("model park must not stall")
        .expect("model parked");
        controller_mailbox
            .enqueue(inbound_user("msg-inbound-a", "human A", UserSource::Human))
            .expect("enqueue human A");
        controller_mailbox
            .enqueue(inbound_user(
                "msg-inbound-b",
                "runtime B",
                UserSource::Runtime,
            ))
            .expect("enqueue runtime B");
        release.send(true).expect("release turn 1");
    })
}

fn state(messages: Vec<MessageBlock>) -> WorkingSet {
    WorkingSet::from_messages(messages).expect("bootstrap conversation")
}

fn conversation() -> ConversationId {
    ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18")
}

fn engine(
    window: u64,
    reserve: u64,
    keep_recent: u64,
    estimator: Arc<dyn TokenEstimator>,
) -> ContextEngine {
    ContextEngine::new(
        ContextConfig {
            context_window_tokens: window,
            reserve_tokens: reserve,
            keep_recent_tokens: keep_recent,
        },
        estimator,
    )
    .expect("valid context configuration")
}

fn weighted(per_message: u64, per_block: u64, per_tool: u64) -> Arc<ScriptedEstimator> {
    Arc::new(ScriptedEstimator::new(per_message, per_block, per_tool))
}

fn message_id_of(message: &MessageBlock) -> String {
    match message {
        MessageBlock::User(user) => user.id.as_str().to_owned(),
        MessageBlock::Assistant(assistant) => assistant.id.as_str().to_owned(),
        MessageBlock::Tool(tool) => tool.id.as_str().to_owned(),
    }
}

#[tokio::test]
async fn proactive_compaction_accounts_for_frozen_extension_system_sections() {
    let extension_guidance = "[baseline-extension-system-guidance]\n".repeat(6);
    let mut assembly = ContextAssembly::new();
    let identity = assembly
        .register_extension(
            "baseline.extension",
            Some("generation-1".to_owned()),
            Arc::new(|_: &rustx::context::ContributorInputSnapshot| Ok(Vec::new())),
        )
        .expect("register extension");
    assembly
        .register_extension_system_section(&identity, extension_guidance.clone())
        .expect("register extension System section");

    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text_delta(0, "answer")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let summarizer = Arc::new(FakeContextSummarizer::new(vec![FakeSummaryStep::Return(
        "baseline summary".to_owned(),
    )]));
    let runtime = ContextRuntime::with_scripted_summarizer_and_assembly(
        engine(310, 0, 100, weighted(100, 10, 0)),
        summarizer.clone(),
        None,
        assembly,
        CompactionBudgets::new(1, 1, 1_000_000),
    );
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request(
                "attempt-1",
                vec![
                    user("old", "old history"),
                    user("middle", "middle history"),
                    user("recent", "recent history"),
                ],
                1,
                &model,
            ),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );

    let summary_requests = summarizer.requests();
    assert_eq!(summary_requests.len(), 1);
    let retired = rustx_model::input::canonical_input(&[
        user("old", "old history"),
        user("middle", "middle history"),
    ]);
    assert_complete_user_fragment(&summary_requests[0], &retired);
    let reminder_id = result.snapshot_history()[0]
        .contributions
        .iter()
        .find(|entry| {
            entry.producer
                == rustx::runtime::identity::ContextContributorIdentity::Native(
                    rustx::runtime::identity::NativeContextContributor::PermissionReminder,
                )
        })
        .unwrap()
        .message_id
        .as_str()
        .to_owned();

    assert_eq!(
        result
            .conversation
            .active_ids()
            .iter()
            .map(MessageId::as_str)
            .collect::<Vec<_>>(),
        vec!["recent", reminder_id.as_str(), "attempt-1-agent-1"]
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    assert_summary_original_sources(
        tool_runtime.durable_store().as_ref(),
        &requests[0],
        &[user("old", "old history"), user("middle", "middle history")],
    );
    assert!(
        requests[0]
            .effective_system_prompt
            .contains(&extension_guidance)
    );
    assert_eq!(requests[0].messages.len(), 3);
    let ModelInputMessage::Derived(summary) = &requests[0].messages[0] else {
        panic!("the compacted prefix must be a derived summary");
    };
    assert!(
        summary
            .transformations
            .contains(&rustx_model::projected::SemanticTransformation::Summary)
    );
    assert_eq!(
        requests[0].messages[1].as_canonical(),
        Some(&user("recent", "recent history")),
        "nonzero recent-token retention preserves the original message verbatim"
    );
    let history = rustx::runtime::RequestHistory::new(&tool_runtime.durable_store());
    let frozen = common::request_snapshots(&history);
    assert_eq!(frozen.len(), 1);
    let reconstructed = history.reconstruct(&frozen[0].identity).unwrap();
    assert_eq!(
        reconstructed.messages, requests[0].messages,
        "the frozen request inspected by Trace preserves the same summary and original recent suffix"
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn proactive_compaction_before_the_next_turn() {
    let scripted = scripted_call();
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &scripted)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &scripted)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &scripted)[2].clone()),
            FakeStep::Emit(done_with_usage(ModelFinishReason::ToolCalls, 100)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "answer")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = tool_registry_with_alpha();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer =
        FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]);
    let estimator = weighted(100, 10, 0);
    let runtime = runtime_with(230, 0, 5, estimator.clone(), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    let expected = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: AttemptId::new("attempt-1"),
        },
        RuntimeEvent::TurnStarted,
        RuntimeEvent::ModelRequestStarted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            model: "fake-model".to_owned(),
        },
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            finish_reason: ModelFinishReason::ToolCalls,
            usage: Some(ModelUsage {
                input_tokens: Some(100),
                output_tokens: Some(4),
                total_tokens: Some(104),
                details: None,
            }),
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
            result: success_result("ok").into(),
        },
        RuntimeEvent::ToolMessageCommitted {
            message_id: MessageId::new("attempt-1-tool-1-0"),
            tool_call_id: ToolCallId::new("call-1"),
        },
        RuntimeEvent::TurnCompleted,
        RuntimeEvent::TurnStarted,
        compaction_event(&result, true),
        compaction_event(&result, false),
        RuntimeEvent::ModelRequestStarted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("2"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:2:0"),
            model: "fake-model".to_owned(),
        },
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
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
    ];
    assert_trace(&result.event_history, &expected);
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
        requests[0].messages.len(),
        1,
        "first request carries the initial history"
    );
    assert_eq!(requests[1].messages.len(), 4);
    let reminder_bytes =
        assert_started_permission_reminder(&result.snapshot_history()[1], &requests[1]);
    let limits = engine(230, 0, 5, estimator.clone());
    let hard_limit = limits.admissible_input_limit(1).unwrap();
    let proactive_limit = limits.proactive_input_limit(1).unwrap();
    assert_eq!(hard_limit, 229);
    let unchanged = rustx_model::input::canonical_input(&result.messages()[..3]);
    let unchanged_estimate = estimator.estimate_input(&unchanged, "", &requests[1].tools);
    assert_eq!(unchanged_estimate, 210);
    assert!(unchanged_estimate >= proactive_limit);
    let minimum_retaining_pair = vec![
        crate::context::planning::minimum_summary(),
        requests[1].messages[1].clone(),
        requests[1].messages[2].clone(),
        requests[1].messages[3].clone(),
    ];
    let prospective_minimum = estimator.estimate_input(
        &minimum_retaining_pair,
        &requests[1].effective_system_prompt,
        &requests[1].tools,
    );
    let summary_and_tool_pair = estimator.estimate_input(
        &minimum_retaining_pair[..3],
        &requests[1].effective_system_prompt,
        &requests[1].tools,
    );
    assert_eq!(summary_and_tool_pair, 156);
    assert_eq!(
        prospective_minimum,
        summary_and_tool_pair + reminder_bytes.div_ceil(4)
    );
    assert!(prospective_minimum <= hard_limit);
    assert_eq!(
        requests[1]
            .effective_system_prompt
            .matches("Execution permission mode:")
            .count(),
        0
    );
    assert!(
        estimator.estimate_input(
            &requests[1].messages.to_vec(),
            &requests[1].effective_system_prompt,
            &requests[1].tools,
        ) <= hard_limit
    );

    let ModelInputMessage::Derived(summary) = &requests[1].messages[0] else {
        panic!("first projected message must be the summary");
    };
    assert!(matches!(
        &summary.message,
        rustx_model::projected::ProjectedMessage::User {
            source: UserSource::Runtime,
            kind: rustx_model::projected::ProjectedUserKind::CompactionContext,
            ..
        }
    ));
    assert!(
        summary
            .transformations
            .contains(&rustx_model::projected::SemanticTransformation::Summary)
    );
    assert!(matches!(
        requests[1].messages[1].as_canonical(),
        Some(MessageBlock::Assistant(assistant)) if assistant.id.as_str() == "attempt-1-agent-1"
    ));
    assert!(matches!(
        requests[1].messages[2].as_canonical(),
        Some(MessageBlock::Tool(tool)) if tool.id.as_str() == "attempt-1-tool-1-0"
    ));

    assert_eq!(
        result
            .messages()
            .iter()
            .map(message_id_of)
            .collect::<Vec<_>>(),
        vec![
            "msg-user-1".to_owned(),
            "attempt-1-agent-1".to_owned(),
            "attempt-1-tool-1-0".to_owned(),
            "rustx-context-attempt-1-turn-2-3".to_owned(),
            "attempt-1-agent-2".to_owned(),
        ]
    );
    assert_eq!(result.messages()[0].clone(), user("msg-user-1", "hi"));

    assert_eq!(
        result
            .active_ids()
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect::<Vec<_>>(),
        vec![
            "attempt-1-agent-1".to_owned(),
            "attempt-1-tool-1-0".to_owned(),
            "rustx-context-attempt-1-turn-2-3".to_owned(),
            "attempt-1-agent-2".to_owned(),
        ],
        "the summary replaced exactly the selected span at its position"
    );
    assert_eq!(result.conversation.compaction_generation(), 1);
}

#[tokio::test]
async fn below_threshold_runs_without_compaction() {
    let scripted = scripted_call();
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &scripted)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &scripted)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &scripted)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = tool_registry_with_alpha();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer = FakeContextSummarizer::new(vec![FakeSummaryStep::Return("s".to_owned())]);
    let runtime = runtime_with(10_000, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionStarted { .. })),
        "no compaction below the threshold"
    );
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_no_compaction_committed(&result);
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn overflow_compact_and_retry_succeeds() {
    let overflow = coded_overflow_error();
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "provisional")),
            FakeStep::Emit(ModelEvent::Failed {
                error: overflow.clone(),
            }),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "retry ok")),
            FakeStep::Emit(done_with_usage(ModelFinishReason::Stop, 4)),
        ],
    ]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer =
        FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]);
    let runtime = runtime_with(500, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    let expected = vec![
        RuntimeEvent::AttemptStarted {
            attempt_id: AttemptId::new("attempt-1"),
        },
        RuntimeEvent::TurnStarted,
        RuntimeEvent::ModelRequestStarted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            model: "fake-model".to_owned(),
        },
        RuntimeEvent::ModelRequestFailed {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            error: overflow,
            usage: None,
            generation: None,
        },
        RuntimeEvent::AssistantMessageCommitted {
            message_id: MessageId::new("attempt-1-agent-1"),
            aborted: true,
        },
        compaction_event(&result, true),
        compaction_event(&result, false),
        RuntimeEvent::ModelRetryScheduled {
            failed_request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            retry_number: 1,
            retry_delay_ms: None,
            recovery: rustx_events::types::ModelRetryRecovery::ContextOverflowCompact,
            retry_index: 1,
            retry_max: 1,
        },
        RuntimeEvent::ModelRequestStarted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 1,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:1"),
            model: "fake-model".to_owned(),
        },
        RuntimeEvent::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 1,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:1"),
            finish_reason: ModelFinishReason::Stop,
            usage: Some(ModelUsage {
                input_tokens: Some(4),
                output_tokens: Some(4),
                total_tokens: Some(8),
                details: None,
            }),
            generation: None,
        },
        RuntimeEvent::AssistantMessageCommitted {
            aborted: false,
            message_id: retry_message_id(1),
        },
        RuntimeEvent::TurnCompleted,
        RuntimeEvent::AttemptCompleted {
            attempt_id: AttemptId::new("attempt-1"),
            finish_reason: ModelFinishReason::Stop,
        },
    ];
    assert_trace(&result.event_history, &expected);
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert!(matches!(
        requests[1].messages[0],
        ModelInputMessage::Derived(ref message) if message.transformations.contains(&rustx_model::projected::SemanticTransformation::Summary)
    ));
    assert_eq!(requests[1].messages.len(), 2);
    assert_reminder_activation_refresh(
        &result.snapshot_history()[0],
        &result.snapshot_history()[1],
        &requests[1],
    );
    let reminder_id = result.snapshot_history()[1]
        .contributions
        .iter()
        .find(|entry| {
            entry.producer
                == rustx::runtime::identity::ContextContributorIdentity::Native(
                    rustx::runtime::identity::NativeContextContributor::PermissionReminder,
                )
        })
        .expect("retry reminder contribution")
        .message_id
        .as_str()
        .to_owned();
    assert_eq!(requests[1].continuation, None);
    assert_eq!(
        result
            .messages()
            .iter()
            .map(message_id_of)
            .collect::<Vec<_>>(),
        vec![
            "msg-user-1".to_owned(),
            "attempt-1-agent-1".to_owned(),
            reminder_id,
            retry_message_id(1).as_str().to_owned(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_before_overflow_retry_start_stops_the_retry() {
    use crate::agent::execution::test_sync::StartBoundaryPause;
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "provisional")),
            FakeStep::Emit(overflow_event()),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "retry ok")),
            FakeStep::Emit(done_with_usage(ModelFinishReason::Stop, 4)),
        ],
    ]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer =
        FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]);
    let runtime = runtime_with(500, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let (pause, pre_start, _) = StartBoundaryPause::install(true, false);
    let mut pre_start = pre_start.expect("pre-start phase installed");
    let mut execution = AgentExecution::new(
        request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
        capability.into_lease(),
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime,
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_start_boundary_pause(pause);
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        tokio::time::timeout(std::time::Duration::from_secs(10), pre_start.await_park(1))
            .await
            .expect("first start boundary must be reached");
        pre_start.release();
        tokio::time::timeout(std::time::Duration::from_secs(10), pre_start.await_park(2))
            .await
            .expect("retry start boundary must be reached");
        controller_cancellation.cancel();
        pre_start.release();
    });
    let result =
        common::durable_agent_result(execution.run().await, tool_runtime.durable_store().as_ref());
    controller.await.expect("controller task");

    assert_eq!(model.requests().len(), 1, "the retry request never started");
    assert_eq!(
        result
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
            .count(),
        1,
        "exactly one ModelRequestStarted: the retry start never committed"
    );
    assert!(
        result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. })),
        "the compaction committed as its own independent durable fact"
    );
    let summary = summary_content(&result);
    assert!(
        matches!(
            summary.first(),
            Some(rustx_transcript::message::types::UserContentBlock::Text(text)) if text.text == "summary-1"
        ),
        "the summary remains canonical even though the retry never started"
    );
    assert!(
        matches!(
            result.outcome,
            AttemptOutcome::Cancelled {
                reason: CancellationReason::UserRequested
            }
        ),
        "the attempt settles cancelled before the retry start: {:?}",
        result.outcome
    );
    assert!(
        matches!(
            result.event_history.last(),
            Some(RuntimeEvent::AttemptCancelled { .. })
        ) && result
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::AttemptCancelled { .. }))
            .count()
            == 1,
        "the cancellation terminal is unique and last"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_after_preparation_compaction_keeps_it_and_discards_staged_context() {
    use crate::agent::execution::test_sync::StartBoundaryPause;
    let model = fake_model(vec![]);
    let mut assembly = ContextAssembly::new();
    assembly
        .register_extension(
            "certified.test",
            Some("package-v1".to_owned()),
            Arc::new(|_: &rustx::context::ContributorInputSnapshot| {
                Ok(vec![
                    ContextProposal::UserMessage(UserMessageProposal {
                        content: vec![UserContentBlock::Text(TextBlock {
                            text: "staged context a".to_owned(),
                        })],
                    }),
                    ContextProposal::UserMessage(UserMessageProposal {
                        content: vec![UserContentBlock::Text(TextBlock {
                            text: "staged context b".to_owned(),
                        })],
                    }),
                ])
            }),
        )
        .expect("register extension contributor");
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer =
        FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]);
    let estimator = Arc::new(ScriptedEstimator::new(100, 10, 0).with_override("msg-user-1", 120));
    let runtime = runtime_with_assembly(310, 0, 5, estimator, summarizer, assembly, None);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let (pause, pre_start, _) = StartBoundaryPause::install(true, false);
    let mut pre_start = pre_start.expect("pre-start phase installed");
    let mut execution = AgentExecution::new(
        request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
        capability.into_lease(),
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime,
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_start_boundary_pause(pause);
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        tokio::time::timeout(std::time::Duration::from_secs(10), pre_start.await_park(1))
            .await
            .expect("the start boundary must be reached");
        controller_cancellation.cancel();
        pre_start.release();
    });
    let result =
        common::durable_agent_result(execution.run().await, tool_runtime.durable_store().as_ref());
    controller.await.expect("controller task");

    assert_eq!(
        model.requests().len(),
        0,
        "the provider request never started"
    );
    assert_eq!(
        result
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
            .count(),
        0,
        "no request-start fact exists"
    );
    assert!(
        result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. })),
        "the preparation compaction committed as its own independent durable fact"
    );
    assert!(
        matches!(
            summary_content(&result).first(),
            Some(rustx_transcript::message::types::UserContentBlock::Text(text)) if text.text == "summary-1"
        ),
        "the committed compaction summary remains canonical"
    );
    assert_eq!(
        result
            .messages()
            .iter()
            .map(message_id_of)
            .collect::<Vec<_>>(),
        vec!["msg-user-1".to_owned()],
        "only the original inbound and the compaction summary are canonical; the staged context was discarded"
    );
    assert!(
        result.messages().iter().all(|message| !matches!(
            message,
            MessageBlock::User(user) if matches!(user.kind, InboundKind::Context(_))
        )),
        "no request-scoped context became canonical"
    );
    assert!(
        matches!(
            result.outcome,
            AttemptOutcome::Cancelled {
                reason: CancellationReason::UserRequested
            }
        ),
        "the attempt settles cancelled before start: {:?}",
        result.outcome
    );
    assert!(
        matches!(
            result.event_history.last(),
            Some(RuntimeEvent::AttemptCancelled { .. })
        ) && result
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::AttemptCancelled { .. }))
            .count()
            == 1,
        "the cancellation terminal is unique and last"
    );
}

#[tokio::test]
async fn overflow_retry_reuses_the_admitted_context_generation() {
    let model = fake_model(vec![
        vec![FakeStep::Emit(started()), FakeStep::Emit(overflow_event())],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let invocations = Arc::new(AtomicUsize::new(0));
    let invocations_for_contributor = Arc::clone(&invocations);
    let mut assembly = ContextAssembly::new();
    assembly
        .register_extension(
            "certified.test",
            Some("package-generation-1".to_owned()),
            Arc::new(move |_: &rustx::context::ContributorInputSnapshot| {
                invocations_for_contributor.fetch_add(1, Ordering::SeqCst);
                Ok(vec![ContextProposal::UserMessage(UserMessageProposal {
                    content: vec![UserContentBlock::Text(TextBlock {
                        text: "frozen extension context".to_owned(),
                    })],
                })])
            }),
        )
        .expect("register extension contributor");
    let runtime = runtime_with_assembly(
        500,
        0,
        5,
        weighted(100, 10, 0),
        FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]),
        assembly,
        None,
    );
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let publication = common::RecordingPublicationObserver::default();
    let mut execution = AgentExecution::new(
        request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
        capability.into_lease(),
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime,
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.observe(&publication);
    let result = common::durable_agent_result_with_publication(
        execution.run().await,
        tool_runtime.durable_store().as_ref(),
        &publication,
    );

    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(invocations.load(Ordering::SeqCst), 1);
    assert_eq!(result.snapshot_history().len(), 2);
    assert_reminder_activation_refresh(
        &result.snapshot_history()[0],
        &result.snapshot_history()[1],
        &model.requests()[1],
    );
    assert_ne!(
        result.snapshot_history()[0].history_cut.activation,
        result.snapshot_history()[1].history_cut.activation,
        "compaction advances projection activation and retry start admits its reminder"
    );
    let opened = publication.opened();
    assert_eq!(opened.len(), 2, "each provider request owns one stream");
    assert_ne!(
        opened[0].message_id, opened[1].message_id,
        "the retry freezes its own provisional Assistant identity"
    );
    assert_eq!(
        publication.trace(),
        vec![
            common::PublicationObservation::Opened(opened[0].stream_id.clone()),
            common::PublicationObservation::Discarded(opened[0].stream_id.clone()),
            common::PublicationObservation::Opened(opened[1].stream_id.clone()),
        ],
        "the abandoned stream settles before the retry stream opens"
    );
    assert_eq!(
        tool_runtime
            .durable_store()
            .load_unsettled_publication_streams()
            .expect("unsettled publication streams"),
        [] as [rustx_session::stream::PublicationStreamStart; 0]
    );

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(
            request
                .messages
                .iter()
                .filter(|message| {
                    matches!(
                        message.as_canonical(),
                        Some(MessageBlock::User(user))
                            if user.kind == InboundKind::Context(
                                rustx_transcript::message::types::ContextKind::ExtensionEnvironment
                            )
                    )
                })
                .count(),
            1,
            "the retry reuses one canonical extension fact"
        );
    }
    assert_eq!(
        result
            .messages()
            .iter()
            .filter(|message| {
                matches!(
                    message,
                    MessageBlock::User(user)
                        if user.kind == InboundKind::Context(
                            rustx_transcript::message::types::ContextKind::ExtensionEnvironment
                        )
                )
            })
            .count(),
        1
    );
    for (request, snapshot) in requests.iter().zip(result.snapshot_history()) {
        assert_eq!(
            snapshot
                .reconstruct_from_canonical(result.messages())
                .expect("reconstruct retry request"),
            *request
        );
    }
}

#[tokio::test]
async fn overflow_retry_preserves_pending_fresh_inbound_and_context_generation() {
    let planner = engine(500, 0, 5, weighted(100, 10, 0));
    let candidate_history = state(vec![
        user("old", "old history"),
        fresh_user("msg-inbound-1", "fresh inbound"),
        user("accepted-context-1", "accepted dynamic context"),
        user("accepted-context-2", "another accepted fact"),
    ]);
    let candidate_messages = candidate_history
        .active_messages()
        .iter()
        .cloned()
        .map(Into::into)
        .collect::<rustx_model::selected_input::SelectedModelInput>();
    let unconstrained = rustx::context::planning::summary_prefix(
        &planner,
        &candidate_messages,
        "",
        &[],
        CompactionBudgets::new(1, 1, 1_000_000),
        &rustx::context::CompactionConstraints::default(),
        &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
    )
    .await
    .expect("unrestricted historical prefix");
    assert_eq!(
        unconstrained, 3,
        "unrestricted retirement crosses fresh inbound"
    );
    let fresh =
        rustx::runtime::inbound::FreshInboundTurn::new(vec![MessageId::new("msg-inbound-1")])
            .unwrap();
    let protected = rustx::context::planning::summary_prefix(
        &planner,
        &candidate_messages,
        "",
        &[],
        CompactionBudgets::new(1, 1, 1_000_000),
        &rustx::context::CompactionConstraints {
            fresh_inbound: Some(&fresh),
            ..Default::default()
        },
        &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
    )
    .await
    .expect("fresh input leaves earlier retirement");
    assert_eq!(protected, 1);

    let model = fake_model(vec![
        vec![FakeStep::Emit(started()), FakeStep::Emit(overflow_event())],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let invocations = Arc::new(AtomicUsize::new(0));
    let invocations_for_contributor = Arc::clone(&invocations);
    let mut assembly = ContextAssembly::new();
    assembly
        .register_extension(
            "fresh-overflow.test",
            Some("package-generation-1".to_owned()),
            Arc::new(move |_: &rustx::context::ContributorInputSnapshot| {
                invocations_for_contributor.fetch_add(1, Ordering::SeqCst);
                Ok(vec![ContextProposal::UserMessage(UserMessageProposal {
                    content: vec![UserContentBlock::Text(TextBlock {
                        text: "accepted once".to_owned(),
                    })],
                })])
            }),
        )
        .expect("register overflow contributor");
    let runtime = runtime_with_assembly(
        700,
        0,
        5,
        weighted(100, 10, 0),
        FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]),
        assembly,
        Some(rustx::context::AgentStatusEngine::new(
            rustx::context::AgentStatusConfig::default(),
            Arc::new(FixedClock(fixed_time())),
        )),
    );
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let evaluations = Arc::new(AtomicUsize::new(0));
    let result = common::durable_agent_result(
        AgentExecution::new(
            fresh_request(
                "attempt-1",
                vec![
                    user("old", "old history"),
                    fresh_user("msg-inbound-1", "fresh inbound"),
                ],
                &model,
            ),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access().with_pre_step_policy(Arc::new(
                CountingPreStepPolicy {
                    evaluations: Arc::clone(&evaluations),
                },
            )),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(model.requests().len(), 2);
    assert_eq!(invocations.load(Ordering::SeqCst), 1);
    assert_eq!(
        evaluations.load(Ordering::SeqCst),
        1,
        "an overflow retry is not a new model-step admission: the pre-step \
         policy is not re-evaluated"
    );
    assert_eq!(result.snapshot_history().len(), 2);
    assert_reminder_activation_refresh(
        &result.snapshot_history()[0],
        &result.snapshot_history()[1],
        &model.requests()[1],
    );
    assert_ne!(
        result.snapshot_history()[0].history_cut.activation,
        result.snapshot_history()[1].history_cut.activation,
        "successful overflow compaction activates a new historical projection"
    );
    let retry = &model.requests()[1];
    assert!(
        retry.messages.iter().any(|message| {
            matches!(
                message.as_canonical(),
                Some(MessageBlock::User(user)) if user.id == MessageId::new("msg-inbound-1")
            )
        }),
        "the retry still presents pending fresh inbound"
    );
    assert!(
        result
            .active_ids()
            .contains(&MessageId::new("msg-inbound-1")),
        "fresh inbound remains active until the successful retry observes it"
    );
    assert_eq!(
        result
            .messages()
            .iter()
            .filter(|message| {
                matches!(
                    message,
                    MessageBlock::User(user)
                        if matches!(
                            &user.kind,
                            InboundKind::Context(
                                rustx_transcript::message::types::ContextKind::AgentStatus(_)
                            )
                        )
                )
            })
            .count(),
        2,
        "each window commits its own Agent Status"
    );
    assert_eq!(
        result
            .messages()
            .iter()
            .filter(|message| {
                matches!(
                    message,
                    MessageBlock::User(user)
                        if user.kind == InboundKind::Context(
                            rustx_transcript::message::types::ContextKind::ExtensionEnvironment
                        )
                )
            })
            .count(),
        1,
        "dynamic extension context is committed once"
    );
    for (request, snapshot) in model.requests().iter().zip(result.snapshot_history()) {
        assert_eq!(
            snapshot
                .reconstruct_from_canonical(result.messages())
                .expect("reconstruct overflow request"),
            *request
        );
    }
}

#[tokio::test]
async fn overflow_retry_exhausted_after_one_retry() {
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "first")),
            FakeStep::Emit(overflow_event()),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "second")),
            FakeStep::Emit(overflow_event()),
        ],
    ]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer =
        FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]);
    let runtime = runtime_with(500, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    let started = result
        .event_history
        .iter()
        .filter(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
        .count();
    assert_eq!(started, 2, "exactly two provider requests");
    let retries = result
        .event_history
        .iter()
        .filter(|event| matches!(event, RuntimeEvent::ModelRetryScheduled { .. }))
        .count();
    assert_eq!(retries, 1, "exactly one retry");
    let compactions = result
        .event_history
        .iter()
        .filter(|event| matches!(event, RuntimeEvent::CompactionStarted { .. }))
        .count();
    assert_eq!(compactions, 1, "no second overflow compaction");

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Failed {
            error: AttemptFailure::Model {
                error: overflow_error(),
            },
        },
    );
    assert!(matches!(
        result.event_history.last(),
        Some(RuntimeEvent::AttemptFailed {
            error: AttemptFailure::Model { .. },
            ..
        })
    ));
}

#[tokio::test]
async fn overflow_retry_keeps_failed_partial_out_of_model_input() {
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "PROVISIONAL")),
            FakeStep::Emit(overflow_event()),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "RETRY")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer =
        FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]);
    let runtime = runtime_with(500, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    let [
        MessageBlock::User(_),
        MessageBlock::Assistant(partial),
        MessageBlock::User(_),
        MessageBlock::Assistant(assistant),
    ] = result.messages()
    else {
        panic!("expected the input, aborted reply, retry reminder and accepted reply");
    };
    assert!(partial.aborted);
    assert!(
        matches!(partial.content.as_slice(), [AssistantContentBlock::Text(text)]
        if text.text == "PROVISIONAL")
    );
    assert!(!assistant.aborted);
    assert_eq!(
        assistant.id,
        retry_message_id(1),
        "the committed message carries the retry identity"
    );
    assert!(
        matches!(assistant.content.as_slice(), [AssistantContentBlock::Text(text)]
        if text.text == "RETRY")
    );
    let retry = support::audit::reconstructed_request_text(&model);
    assert!(!retry.contains("PROVISIONAL"));
}

#[tokio::test]
async fn overflow_retry_keeps_failed_tool_proposal_out_of_execution() {
    let scripted = scripted_call();
    let mut first = vec![FakeStep::Emit(started())];
    first.extend(
        tool_call_events(0, &scripted)
            .into_iter()
            .map(FakeStep::Emit),
    );
    first.push(FakeStep::Emit(overflow_event()));
    let model = fake_model(vec![
        first,
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "plain answer")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = tool_registry_with_alpha();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer =
        FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]);
    let runtime = runtime_with(500, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert!(
        result.event_history.iter().all(|event| {
            !matches!(
                event,
                RuntimeEvent::ToolExecutionStarted { .. }
                    | RuntimeEvent::ToolExecutionCompleted { .. }
            )
        }),
        "the failed request's tool call is never executed"
    );
    assert!(
        result
            .messages()
            .iter()
            .all(|message| !matches!(message, MessageBlock::Tool(_))),
        "no tool message is committed for the failed request's call"
    );
    let [
        MessageBlock::User(_),
        MessageBlock::Assistant(partial),
        MessageBlock::User(_),
        MessageBlock::Assistant(assistant),
    ] = result.messages()
    else {
        panic!("expected the input, aborted reply, retry reminder and accepted reply");
    };
    assert!(partial.aborted);
    assert!(matches!(
        partial.content.as_slice(),
        [AssistantContentBlock::ToolCall(_)]
    ));
    assert!(!assistant.aborted);
    assert_eq!(assistant.id, retry_message_id(1));
    assert!(
        matches!(assistant.content.as_slice(), [AssistantContentBlock::Text(text)]
        if text.text == "plain answer")
    );
    assert!(!support::audit::reconstructed_request_text(&model).contains(scripted.id));
}

#[tokio::test]
async fn overflow_retry_budget_is_per_model_turn() {
    let scripted = scripted_call();
    let model = fake_model(vec![
        vec![FakeStep::Emit(started()), FakeStep::Emit(overflow_event())],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &scripted)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &scripted)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &scripted)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![FakeStep::Emit(started()), FakeStep::Emit(overflow_event())],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "done")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = tool_registry_with_alpha();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer = FakeContextSummarizer::new(vec![
        FakeSummaryStep::Return("summary-1".to_owned()),
        FakeSummaryStep::Return("summary-2".to_owned()),
    ]);
    let runtime = runtime_with(500, 0, 0, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    let requests = model.requests();
    assert_eq!(
        requests.len(),
        4,
        "two invocations per turn: request + retry"
    );
    let retries = result
        .event_history
        .iter()
        .filter(|event| matches!(event, RuntimeEvent::ModelRetryScheduled { .. }))
        .count();
    assert_eq!(retries, 2, "each turn gets exactly one retry");
    let compactions = result
        .event_history
        .iter()
        .filter(|event| matches!(event, RuntimeEvent::CompactionStarted { .. }))
        .count();
    assert_eq!(compactions, 2, "one compaction per overflow");
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(
        result
            .messages()
            .iter()
            .map(message_id_of)
            .collect::<Vec<_>>(),
        vec![
            "msg-user-1".to_owned(),
            "rustx-context-attempt-1-turn-1-1".to_owned(),
            retry_message_id(1).as_str().to_owned(),
            "attempt-1-tool-1-0".to_owned(),
            "rustx-context-attempt-1-turn-2-4".to_owned(),
            retry_message_id(2).as_str().to_owned(),
        ],
        "compaction preserves canonical history without summary commits"
    );
    assert_eq!(result.conversation.compaction_generation(), 2);
}

#[tokio::test]
async fn invalid_summary_fails_without_commit_or_retry() {
    for bad_summary in ["", "   "] {
        let model = fake_model(vec![vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(overflow_event()),
        ]]);
        let tools = ToolRegistry::new();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let summarizer =
            FakeContextSummarizer::new(vec![FakeSummaryStep::Return(bad_summary.to_owned())]);
        let runtime = runtime_with(500, 0, 5, weighted(100, 10, 0), summarizer);
        let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
        let capability = common::capability_lease(tools, &tool_runtime).await;
        let result = common::durable_agent_result(
            AgentExecution::new(
                request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
                capability.into_lease(),
                &cancellation,
                crate::scripted_suites::support::default_execution_policy(),
                runtime,
                &tool_runtime,
                rustx::agent::AttemptLifecycle::full_access(),
            )
            .expect("conversation identity matches the tool runtime")
            .run()
            .await,
            tool_runtime.durable_store().as_ref(),
        );

        assert_single_terminal(&result.event_history);
        assert_outcome(
            &result,
            &AttemptOutcome::Failed {
                error: AttemptFailure::Model {
                    error: overflow_error(),
                },
            },
        );
        assert!(
            result
                .event_history
                .iter()
                .any(|event| matches!(event, RuntimeEvent::CompactionFailed { .. })),
            "the invalid summary is a compaction failure"
        );
        assert!(
            result
                .event_history
                .iter()
                .all(|event| !matches!(event, RuntimeEvent::CompactionCompleted { .. })),
            "no compaction may be committed"
        );
        assert!(
            result
                .event_history
                .iter()
                .all(|event| !matches!(event, RuntimeEvent::ModelRetryScheduled { .. })),
            "no overflow retry may follow an invalid summary"
        );
        assert_no_compaction_committed(&result);
        assert_eq!(
            model.requests().len(),
            1,
            "exactly the overflowing request, no retry request"
        );
    }
}

#[tokio::test]
async fn compaction_failure_after_overflow_preserves_the_overflow() {
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text_delta(0, "provisional")),
        FakeStep::Emit(overflow_event()),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer = FakeContextSummarizer::new(vec![FakeSummaryStep::Fail(ContextError::new(
        ContextErrorKind::SummaryFailed,
        "summary generation refused",
    ))]);
    let runtime = runtime_with(500, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    let expected_tail = vec![
        RuntimeEvent::ModelRequestFailed {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: AttemptId::new("attempt-1"),
                    turn: rustx::runtime::identity::TurnId::new("1"),
                    retry_number: 0,
                },
            },
            request_id: RequestId::new("request:9:attempt-1:1:1:0"),
            error: overflow_error(),
            usage: None,
            generation: None,
        },
        RuntimeEvent::AssistantMessageCommitted {
            message_id: MessageId::new("attempt-1-agent-1"),
            aborted: true,
        },
        compaction_event(&result, true),
        RuntimeEvent::CompactionFailed {
            operation_id: operation(&result),
            error: "summary generation refused".to_owned(),
        },
        RuntimeEvent::AttemptFailed {
            attempt_id: AttemptId::new("attempt-1"),
            error: AttemptFailure::Model {
                error: overflow_error(),
            },
        },
    ];
    assert_eq!(
        &result.event_history[result.event_history.len() - expected_tail.len()..],
        &expected_tail
    );
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Failed {
            error: AttemptFailure::Model {
                error: overflow_error(),
            },
        },
    );
    assert_no_compaction_committed(&result);
}

#[tokio::test]
async fn expired_proactive_compaction_budget_preserves_later_overflow() {
    let clock = Arc::new(rustx_transcript::runtime::monotonic::ManualMonotonicClock::new());
    let (release, released) = model_release();
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::ParkUntilReleased(released),
        FakeStep::Emit(overflow_event()),
    ]]);
    let mut parked = model.parked();
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            parked.wait_for(|parked| *parked),
        )
        .await
        .expect("primary request must park")
        .unwrap();
        controller_clock.advance(crate::context::compaction_budget::COMPACTION_MAX_DEADLINE_MILLIS);
        release.send(true).unwrap();
    });
    let summarizer = FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary".into())]);
    let mut policy = crate::scripted_suites::support::default_execution_policy();
    policy.monotonic_clock = clock;
    policy.model_timeout_policy = rustx_model::deadline::ModelTimeoutPolicy::new(
        std::time::Duration::from_secs(14_400),
        std::time::Duration::from_secs(14_400),
    );
    let mut assembly = ContextAssembly::new();
    assembly
        .register_extension(
            "deadline.context",
            Some("1".into()),
            Arc::new(|_: &rustx::context::ContributorInputSnapshot| {
                Ok(vec![ContextProposal::UserMessage(UserMessageProposal {
                    content: vec![UserContentBlock::Text(TextBlock {
                        text: "staged context".into(),
                    })],
                })])
            }),
        )
        .unwrap();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            fresh_request(
                "attempt-1",
                vec![
                    user("old-1", "old"),
                    user("old-2", "older"),
                    fresh_user("msg-inbound-1", "fresh instruction"),
                ],
                &model,
            ),
            capability.into_lease(),
            &cancellation,
            policy,
            runtime_with_assembly(
                410,
                0,
                0,
                weighted(100, 10, 0),
                summarizer.clone(),
                assembly,
                None,
            ),
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .unwrap()
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );
    assert_single_terminal(&result.event_history);
    assert_eq!(
        result.outcome,
        AttemptOutcome::Failed {
            error: AttemptFailure::Model {
                error: overflow_error(),
            },
        }
    );
    controller.await.unwrap();
    assert_eq!(model.requests().len(), 1, "no overflow retry starts");
    assert_eq!(
        summarizer.requests().len(),
        1,
        "only proactive Summary starts"
    );
    let started: Vec<_> = result
        .event_history
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::CompactionStarted { operation_id, .. } => Some(operation_id),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 2);
    assert_ne!(started[0], started[1]);
    assert!(result.event_history.iter().any(|event| matches!(
        event,
        RuntimeEvent::CompactionCompleted { operation_id, .. } if operation_id == started[0]
    )));
    assert!(result.event_history.iter().any(|event| matches!(
        event,
        RuntimeEvent::CompactionFailed { operation_id, error }
            if operation_id == started[1] && error.contains("deadline")
    )));
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRetryScheduled { .. }))
    );
}

#[tokio::test]
async fn summary_model_cannot_fit_leaves_execution_uncommitted() {
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(overflow_event()),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer = Arc::new(FakeContextSummarizer::new(vec![FakeSummaryStep::Return(
        "must not run".to_owned(),
    )]));
    let runtime = ContextRuntime::with_scripted_summarizer(
        engine(
            500,
            0,
            0,
            Arc::new(ScriptedEstimator::new(10, 10, 0).with_override("msg-user-1", 150)),
        ),
        summarizer.clone(),
        None,
        CompactionBudgets::new(1, 1, 9),
    );
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    assert!(
        summarizer.requests().is_empty(),
        "the impossible summary is never invoked"
    );
    assert_eq!(
        model.requests().len(),
        1,
        "no overflow retry follows CannotFit"
    );
    assert!(result.event_history.iter().any(|event| matches!(
        event,
        RuntimeEvent::CompactionFailed { error, .. } if error.contains("summary input capacity")
            && error.contains("no positive compaction source range")
            && error.contains("summary input limit estimate=9")
    )));
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRetryScheduled { .. }))
    );
    assert_no_compaction_committed(&result);
}

#[tokio::test]
async fn a_rejected_summary_request_replans_against_a_smaller_budget() {
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "provisional")),
            FakeStep::Emit(overflow_event()),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "retry ok")),
            FakeStep::Emit(done_with_usage(ModelFinishReason::Stop, 4)),
        ],
    ]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer = Arc::new(FakeContextSummarizer::new(vec![
        FakeSummaryStep::Fail(rustx::context::summarizer::summary_execution_failed(
            coded_overflow_error(),
        )),
        FakeSummaryStep::Return("summary-1".to_owned()),
        FakeSummaryStep::Return("summary-2".to_owned()),
    ]));
    let runtime = ContextRuntime::with_scripted_summarizer(
        engine(500, 0, 5, weighted(100, 10, 0)),
        summarizer.clone(),
        None,
        CompactionBudgets::new(1, 1, 1_000_000),
    );
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request(
                "attempt-1",
                vec![user("msg-user-1", &"x".repeat(12_000))],
                0,
                &model,
            ),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    assert_eq!(
        summarizer.requests().len(),
        3,
        "the rejected summary request is replanned, not abandoned"
    );
    let calls = summarizer.requests();
    let rejected = &calls[0].fragment.as_ref().unwrap().ranges[0];
    let first = &calls[1].fragment.as_ref().unwrap().ranges[0];
    let second = &calls[2].fragment.as_ref().unwrap().ranges[0];
    assert_eq!(first.byte_start, rejected.byte_start);
    assert!(first.byte_end < rejected.byte_end);
    assert_eq!(second.byte_start, first.byte_end);
    assert_eq!(second.byte_end, rejected.byte_end);
    assert!(
        result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. })),
        "the replanned compaction commits: {:?}",
        result.event_history
    );
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionFailed { .. })),
        "a recovered rejection is not a compaction failure"
    );
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
}

#[tokio::test]
async fn failing_status_module_is_quarantined_not_preparation_failure() {
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text_delta(0, "ok")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let seam = rustx::context::AgentStatusTestSeam::new();
    seam.fail_evaluate_once(rustx_transcript::message::types::AgentStatusModuleId::Time);
    let status_engine = rustx::context::AgentStatusEngine::new(
        rustx::context::AgentStatusConfig::default(),
        Arc::new(FixedClock(fixed_time())),
    )
    .with_test_seam(seam.clone());
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            fresh_request(
                "attempt-1",
                vec![fresh_user("msg-inbound-1", "deploy it")],
                &model,
            ),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            rustx::context::ContextRuntime::with_scripted_summarizer(
                engine(10_000_000, 0, 0, weighted(10, 10, 10)),
                Arc::new(FakeContextSummarizer::new(Vec::new())),
                Some(status_engine),
                CompactionBudgets::new(1, 1, 1_000_000),
            ),
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    assert_eq!(
        model.requests().len(),
        1,
        "status failure does not block the model request"
    );
    assert!(matches!(result.outcome, AttemptOutcome::Completed { .. }));
    assert_eq!(
        seam.capture_count(rustx_transcript::message::types::AgentStatusModuleId::Time),
        1
    );
    assert_eq!(
        seam.evaluate_count(rustx_transcript::message::types::AgentStatusModuleId::Time),
        1
    );
    assert!(
        result
            .conversation
            .active_messages()
            .iter()
            .all(|message| !matches!(
                message,
                MessageBlock::User(user)
                    if matches!(
                        &user.kind,
                        InboundKind::Context(ContextKind::AgentStatus(_))
                    )
            ))
    );
    let terminals: Vec<&RuntimeEvent> = result
        .event_history
        .iter()
        .filter(|event| matches!(event, RuntimeEvent::AttemptCompleted { .. }))
        .collect();
    assert_eq!(terminals.len(), 1, "exactly one terminal event");
    assert_eq!(
        result.event_history.last(),
        Some(terminals[0]),
        "the terminal event is last"
    );
    assert!(
        result
            .event_history
            .iter()
            .all(|event| !matches!(event, RuntimeEvent::CompactionStarted { .. })),
        "module failure never starts a compaction pipeline"
    );
    assert!(matches!(
        terminals[0],
        RuntimeEvent::AttemptCompleted { .. }
    ));
    assert!(
        result
            .event_history
            .iter()
            .all(|event| !matches!(event, RuntimeEvent::CompactionStarted { .. })),
        "module failure never creates an alternate compaction"
    );
}

#[tokio::test]
async fn proactive_compaction_failure_continues_with_the_frozen_request() {
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text_delta(0, "ok")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer = Arc::new(FakeContextSummarizer::new(vec![FakeSummaryStep::Fail(
        ContextError::new(
            ContextErrorKind::SummaryFailed,
            "summary generation refused",
        ),
    )]));
    let initial = vec![
        user("msg-old-1", "old"),
        user("msg-old-2", "older"),
        fresh_user("msg-inbound-1", "fresh instruction"),
    ];
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            fresh_request("attempt-1", initial, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            ContextRuntime::with_scripted_summarizer(
                engine(330, 0, 0, weighted(100, 10, 0)),
                summarizer.clone(),
                None,
                CompactionBudgets::new(1, 1, 1_000_000),
            ),
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    assert_eq!(
        model.requests().len(),
        1,
        "the still-admissible frozen request proceeds through the normal start gate"
    );
    assert!(
        result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionStarted { .. })),
        "a proactive compaction pipeline must actually start"
    );
    assert!(
        result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionFailed { .. })),
        "the compaction failure event carries the diagnostic"
    );
    assert_eq!(summarizer.requests().len(), 1);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert!(model.requests()[0].messages.iter().any(|message| {
        message
            .canonical_id()
            .is_some_and(|id| id.as_str() == "msg-inbound-1")
    }));
    assert_no_compaction_committed(&result);
}

#[tokio::test]
async fn no_progress_compaction_fails_without_retry() {
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text_delta(0, "provisional")),
        FakeStep::Emit(overflow_event()),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer = FakeContextSummarizer::new(vec![
        FakeSummaryStep::Return("x".repeat(400)),
        FakeSummaryStep::Return("x".repeat(400)),
    ]);
    let runtime = runtime_with(500, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    assert!(
        result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionFailed { .. }))
    );
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRetryScheduled { .. })),
        "no overflow retry after a failed compaction"
    );
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. })),
        "no compaction completion without progress"
    );
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Failed {
            error: AttemptFailure::Model {
                error: overflow_error(),
            },
        },
    );
    assert_no_compaction_committed(&result);
}

#[tokio::test]
async fn cancellation_observed_by_compaction_budget_preserves_the_attempt_reason() {
    use rustx_transcript::runtime::monotonic::{ManualMonotonicClock, MonotonicClock};
    #[derive(Debug)]
    struct CancelOnBudgetClock {
        cancellation: AgentCancellation,
        clock: ManualMonotonicClock,
        reads: AtomicUsize,
    }
    impl MonotonicClock for CancelOnBudgetClock {
        fn now_millis(&self) -> u64 {
            if self.reads.fetch_add(1, Ordering::SeqCst) == 0 {
                self.cancellation.cancel();
            }
            self.clock.now_millis()
        }
        fn wait_until_millis(&self, deadline: u64) -> futures_util::future::BoxFuture<'static, ()> {
            self.clock.wait_until_millis(deadline)
        }
    }
    for reason in [
        CancellationReason::UserRequested,
        CancellationReason::RuntimeShutdown,
    ] {
        let cancellation = AgentCancellation::new(reason);
        let clock = Arc::new(CancelOnBudgetClock {
            cancellation: cancellation.clone(),
            clock: ManualMonotonicClock::new(),
            reads: AtomicUsize::new(0),
        });
        let model = fake_model(Vec::new());
        let summarizer = FakeContextSummarizer::new(Vec::new());
        let context = runtime_with(50, 0, 0, weighted(100, 10, 0), summarizer.clone());
        let mut policy = crate::scripted_suites::support::default_execution_policy();
        policy.monotonic_clock = clock.clone();
        let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
        let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
        let result = common::durable_agent_result(
            AgentExecution::new(
                request(
                    "cancel-budget-precheck",
                    vec![user("history", "history")],
                    1,
                    &model,
                ),
                capability.into_lease(),
                &cancellation,
                policy,
                context,
                &tool_runtime,
                rustx::agent::AttemptLifecycle::full_access(),
            )
            .unwrap()
            .run()
            .await,
            tool_runtime.durable_store().as_ref(),
        );
        assert_eq!(clock.reads.load(Ordering::SeqCst), 1);
        assert_eq!(result.outcome, AttemptOutcome::Cancelled { reason });
        assert_single_terminal(&result.event_history);
        assert!(
            matches!(result.event_history.last(), Some(RuntimeEvent::AttemptCancelled { reason: observed, .. }) if *observed == reason)
        );
        assert!(!result.event_history.iter().any(|event| matches!(
            event,
            RuntimeEvent::AttemptFailed { .. }
                | RuntimeEvent::CompactionStarted { .. }
                | RuntimeEvent::CompactionFailed { .. }
                | RuntimeEvent::ModelRequestStarted { .. }
                | RuntimeEvent::AuxiliaryCallStarted { .. }
        )));
        assert_eq!(
            model.requests(),
            [] as [rustx_model::types::ModelRequest; 0]
        );
        assert_eq!(
            summarizer.requests(),
            [] as [crate::context::summarizer::SummaryRequest; 0]
        );
        assert_no_compaction_committed(&result);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn cancellation_winning_summary_admission_is_not_a_compaction_failure() {
    #[derive(Clone, Copy)]
    enum Pressure {
        None,
        Capacity,
        Lifecycle,
    }
    for (pressure, cancel_attempt) in [
        (Pressure::None, true),
        (Pressure::Capacity, true),
        (Pressure::Lifecycle, true),
        (Pressure::Lifecycle, false),
    ] {
        for (reason, overflow) in [
            (CancellationReason::UserRequested, false),
            (CancellationReason::UserRequested, true),
            (CancellationReason::RuntimeShutdown, false),
            (CancellationReason::RuntimeShutdown, true),
        ] {
            let model = fake_model(if overflow {
                vec![vec![
                    FakeStep::Emit(started()),
                    FakeStep::Emit(overflow_event()),
                ]]
            } else {
                Vec::new()
            });
            let cancellation = AgentCancellation::new(reason);
            let policy = crate::scripted_suites::support::default_execution_policy();
            let request = request(
                "cancel-summary-admission",
                vec![user("history", "history")],
                1,
                &model,
            );
            let mut context = runtime_with(
                if overflow { 5_000 } else { 50 },
                0,
                0,
                weighted(100, 10, 0),
                FakeContextSummarizer::new(Vec::new()),
            );
            context.summarizer = Arc::new(rustx::context::ModelBackedSummarizer::new(
                request.model.summary_invocation().clone(),
                policy.model_timeout_policy,
                policy.monotonic_clock.clone(),
            ));
            let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
            let capacity = rustx_transcript::runtime::auxiliary::capacity::ProcessCapacity::new();
            let lifecycle = rustx_transcript::runtime::types::ConversationLifecycle::new();
            assert!(lifecycle.activate());
            let backend = crate::runtime::auxiliary::executor::AuxiliaryExecutor::new(
                tool_runtime.durable_store().clone(),
                Arc::new(rustx_transcript::runtime::types::SystemClock),
                policy.monotonic_clock.clone(),
                lifecycle.clone(),
                Arc::new(rustx_transcript::runtime::types::DurabilityGate::new()),
                capacity.conversation(),
            )
            .unwrap();
            context
                .summarizer
                .bind_backend(Arc::new(backend), context.resource_revision.get());
            let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
            let mut execution = AgentExecution::new(
                request,
                capability.into_lease(),
                &cancellation,
                policy,
                context,
                &tool_runtime,
                rustx::agent::AttemptLifecycle::full_access(),
            )
            .unwrap();
            let gate = Arc::new(crate::runtime::driver::Gate::default());
            let _release = gate.arm_scoped();
            execution.install_compaction_admission_gate(gate.clone());
            let cancel = cancellation.clone();
            let (finished, settled) = std::sync::mpsc::channel();
            let controller = tokio::task::spawn_blocking(move || {
                gate.wait_entered();
                let mut held = Vec::new();
                if matches!(pressure, Pressure::Capacity) {
                    for _ in 0..8 {
                        let domain = capacity.conversation();
                        for _ in 0..4 {
                            held.push(domain.reserve_compaction().unwrap());
                        }
                    }
                }
                let resume = || {
                    if cancel_attempt {
                        cancel.cancel();
                    }
                    gate.release();
                };
                if matches!(pressure, Pressure::Lifecycle) {
                    lifecycle
                        .with_running_commit(|| {
                            resume();
                            settled
                                .recv_timeout(std::time::Duration::from_secs(10))
                                .unwrap();
                        })
                        .unwrap();
                } else {
                    resume();
                }
                held
            });
            let execution_result = execution.run().await;
            let _ = finished.send(());
            let _held = controller.await.unwrap();
            let result = common::durable_agent_result(
                execution_result,
                tool_runtime.durable_store().as_ref(),
            );
            if cancel_attempt {
                assert_eq!(result.outcome, AttemptOutcome::Cancelled { reason });
            } else {
                assert!(matches!(result.outcome, AttemptOutcome::Failed { .. }));
                assert!(
                    result.event_history.iter().any(|event| matches!(
                        event, RuntimeEvent::CompactionFailed { error, .. }
                            if error.contains("native lifecycle ownership boundary is busy")
                    )),
                    "active lifecycle contention still reports Busy without waiting"
                );
            }
            assert!(
                result
                    .event_history
                    .iter()
                    .any(|event| matches!(event, RuntimeEvent::CompactionStarted { .. }))
            );
            if cancel_attempt {
                assert!(!result.event_history.iter().any(|event| matches!(
                    event,
                    RuntimeEvent::CompactionFailed { .. } | RuntimeEvent::AttemptFailed { .. }
                )));
                assert!(matches!(
                    result.event_history.last(),
                    Some(RuntimeEvent::AttemptCancelled { .. })
                ));
            }
            assert_eq!(
                model.requests().len(),
                usize::from(overflow),
                "cancellation prevents Summary dispatch and any subsequent primary dispatch"
            );
            assert_no_compaction_committed(&result);
            let journal = tool_runtime.durable_store().read_events(None, 32).unwrap();
            assert!(
                !journal.events.iter().any(|event| matches!(
                    event.event,
                    RuntimeEvent::AuxiliaryCallStarted { .. }
                        | RuntimeEvent::ModelRequestStarted {
                            owner: rustx_model::snapshot::ModelRequestOwner::Auxiliary { .. },
                            ..
                        }
                )),
                "cancelled admission creates no Summary Call or Request start"
            );
        }
    }
}

#[tokio::test]
async fn cancel_before_proactive_compaction() {
    let scripted = scripted_call();
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(tool_call_events(0, &scripted)[0].clone()),
        FakeStep::Emit(tool_call_events(0, &scripted)[1].clone()),
        FakeStep::Emit(tool_call_events(0, &scripted)[2].clone()),
        FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
    ]]);
    let (tool, _release) =
        FakeTool::parking(common::tool("alpha", "tool-alpha"), success_result("ok"));
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer = FakeContextSummarizer::new(vec![FakeSummaryStep::Return("s".to_owned())]);
    let runtime = runtime_with(200, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let execution = AgentExecution::new(
        request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
        capability.into_lease(),
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime,
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    let controller_cancellation = cancellation.clone();
    let mut emitted = model.emitted();
    let controller = tokio::spawn(async move {
        loop {
            if *emitted.borrow() >= 5 {
                break;
            }
            if emitted.changed().await.is_err() {
                break;
            }
        }
        controller_cancellation.cancel();
    });
    let result =
        common::durable_agent_result(execution.run().await, tool_runtime.durable_store().as_ref());
    controller.await.expect("controller task");
    assert_single_terminal(&result.event_history);
    assert!(matches!(
        result.event_history.last(),
        Some(RuntimeEvent::AttemptCancelled { .. })
    ));
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionStarted { .. })),
        "no compaction may begin after cancellation"
    );
    assert_no_compaction_committed(&result);
}

#[tokio::test]
async fn cancel_while_summary_generation_is_pending() {
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text_delta(0, "provisional")),
        FakeStep::Emit(overflow_event()),
    ]]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer = FakeContextSummarizer::new(vec![FakeSummaryStep::ParkUntilCancelled]);
    let parked = summarizer.parked();
    let runtime = runtime_with(500, 0, 5, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let execution = AgentExecution::new(
        request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
        capability.into_lease(),
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime,
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    let mut parked = parked;
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            parked.wait_for(|value| *value),
        )
        .await
        .expect("summary park must not stall")
        .expect("summarizer parked");
        controller_cancellation.cancel();
    });
    let result =
        common::durable_agent_result(execution.run().await, tool_runtime.durable_store().as_ref());
    controller.await.expect("controller task");
    assert_single_terminal(&result.event_history);
    assert!(matches!(
        result.event_history.last(),
        Some(RuntimeEvent::AttemptCancelled { .. })
    ));
    assert!(
        !result.event_history.iter().any(|event| matches!(
            event,
            RuntimeEvent::CompactionCompleted { .. } | RuntimeEvent::CompactionFailed { .. }
        )),
        "no post-cancel compaction facts"
    );
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRetryScheduled { .. })),
        "no retry after cancellation"
    );
    let started_requests = result
        .event_history
        .iter()
        .filter(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
        .count();
    assert_eq!(
        started_requests, 1,
        "no new model request after cancellation"
    );
    assert_no_compaction_committed(&result);
}

#[tokio::test]
async fn continuation_is_preserved_without_compaction() {
    for state in [anthropic_state(), stored_state(), stateless_state()] {
        let (result, requests) = run_continuation_case(
            true,
            state.clone(),
            10_000,
            FakeContextSummarizer::new(vec![FakeSummaryStep::Return("s".to_owned())]),
        )
        .await;
        assert_single_terminal(&result.event_history);
        assert!(
            !result
                .event_history
                .iter()
                .any(|event| matches!(event, RuntimeEvent::CompactionStarted { .. })),
            "no compaction below the threshold"
        );
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].continuation,
            Some(state),
            "the opaque continuation must be preserved byte-for-byte"
        );
    }
}

#[tokio::test]
async fn continuation_is_invalidated_by_compaction() {
    for state in [anthropic_state(), stored_state(), stateless_state()] {
        let summarizer =
            FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]);
        let (result, requests) = run_continuation_case(true, state.clone(), 200, summarizer).await;
        assert_single_terminal(&result.event_history);
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].continuation, None,
            "a changed projection must never pair with the old opaque continuation"
        );
        assert!(requests[1].messages.iter().any(|message| matches!(
            message,
            ModelInputMessage::Derived(derived) if derived.transformations.contains(&rustx_model::projected::SemanticTransformation::Summary)
        )));
        assert!(
            !requests[1].messages.iter().any(|message| matches!(
                message.as_canonical(),
                Some(MessageBlock::Assistant(assistant)) if assistant.id == assistant_message_id(1)
            )),
            "the continuation-owning Assistant message may not remain literal"
        );
    }
}

#[tokio::test]
async fn no_continuation_is_fabricated() {
    let (result, requests) = run_continuation_case(
        false,
        anthropic_state(),
        10_000,
        FakeContextSummarizer::new(vec![FakeSummaryStep::Return("s".to_owned())]),
    )
    .await;
    assert_single_terminal(&result.event_history);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].continuation, None);
    assert_eq!(requests[1].continuation, None);
}

#[tokio::test]
async fn model_backed_summarizer_does_not_contaminate_the_execution() {
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "provisional")),
            FakeStep::Emit(overflow_event()),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, VALID_SUMMARY_JSON)),
            FakeStep::Emit(done_with_usage(ModelFinishReason::Stop, 3)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "ok")),
            FakeStep::Emit(done_with_usage(ModelFinishReason::Stop, 2)),
        ],
    ]);
    let tools = ToolRegistry::new();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let snapshot = support::attempt_model_with_window(model.clone(), "fake-model", 100_000, 1_024);
    let runtime = ContextRuntime::for_attempt(
        weighted(100, 10, 0),
        None,
        &snapshot,
        rustx_model::deadline::ModelTimeoutPolicy::default(),
        support::default_monotonic_clock(),
    )
    .expect("runtime");
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let mut attempt_request = request("attempt-1", vec![user("msg-user-1", "hi")], 1, &model);
    attempt_request.model = snapshot;
    let result = common::durable_agent_result(
        AgentExecution::new(
            attempt_request,
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[1].tools,
        [] as [rustx_transcript::tools::types::ModelToolDefinition; 0]
    );
    assert_eq!(requests[1].continuation, None);
    assert_eq!(requests[2].continuation, None);
    assert!(matches!(
        requests[2].messages[0],
        ModelInputMessage::Derived(ref message) if message.transformations.contains(&rustx_model::projected::SemanticTransformation::Summary)
    ));
    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
}

#[tokio::test]
async fn m4_projection_contains_drained_batch_before_request() {
    let (release, parked) = model_release();
    let model = parked_two_turn_model(parked.clone());
    let tools = tool_registry_with_alpha();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let runtime = runtime_with_status(
        10_000,
        0,
        0,
        weighted(100, 10, 0),
        FakeContextSummarizer::new(Vec::new()),
    );
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller = controller_enqueue_a_and_b(&model, &mailbox, release);
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-u0", "start")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionStarted { .. })),
        "no compaction below the threshold"
    );
    let ids: Vec<String> = result.messages().iter().map(block_id).collect();
    assert_eq!(
        ids,
        vec![
            "msg-u0".to_owned(),
            "rustx-context-attempt-1-turn-1-1".to_owned(),
            assistant_message_id(1).to_string(),
            "msg-inbound-a".to_owned(),
            "msg-inbound-b".to_owned(),
            assistant_message_id(2).to_string(),
        ]
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let request_ids: Vec<String> = requests[1]
        .messages
        .iter()
        .filter_map(ModelInputMessage::as_canonical)
        .map(block_id)
        .collect();
    assert_eq!(
        request_ids,
        vec![
            "msg-u0".to_owned(),
            "rustx-context-attempt-1-turn-1-1".to_owned(),
            assistant_message_id(1).to_string(),
            "msg-inbound-a".to_owned(),
            "msg-inbound-b".to_owned(),
        ],
        "the projection was built after the batch drain, never before"
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn m4_compaction_after_drain_preserves_canonical_inbound() {
    let (release, parked) = model_release();
    let model = parked_two_turn_model(parked.clone());
    let tools = tool_registry_with_alpha();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let summarizer = FakeContextSummarizer::new(vec![FakeSummaryStep::Return("S".to_owned())]);
    let runtime = runtime_with_status(410, 0, 0, weighted(100, 10, 0), summarizer);
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller = controller_enqueue_a_and_b(&model, &mailbox, release);
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("msg-u0", "start")], 0, &model),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_eq!(
        result
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::CompactionStarted { .. }))
            .count(),
        1,
        "the drained batch must cross the compaction threshold exactly once"
    );
    let ids: Vec<String> = result.messages().iter().map(block_id).collect();
    assert_eq!(
        ids,
        vec![
            "msg-u0".to_owned(),
            "rustx-context-attempt-1-turn-1-1".to_owned(),
            assistant_message_id(1).to_string(),
            "msg-inbound-a".to_owned(),
            "msg-inbound-b".to_owned(),
            "rustx-context-attempt-1-turn-2-5".to_owned(),
            "rustx-context-attempt-1-turn-2-6".to_owned(),
            assistant_message_id(2).to_string(),
        ],
        "the ledger preserves the drained inbound messages without a Summary message"
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let request_ids: Vec<String> = requests[1]
        .messages
        .iter()
        .filter_map(ModelInputMessage::as_canonical)
        .map(block_id)
        .collect();
    assert_eq!(
        request_ids,
        vec![
            "msg-inbound-a".to_owned(),
            "msg-inbound-b".to_owned(),
            "rustx-context-attempt-1-turn-2-5".to_owned(),
            "rustx-context-attempt-1-turn-2-6".to_owned(),
        ],
        "the continuation request uses the compacted projection with the \
         unobserved fresh inbound preserved literally"
    );
    let status_messages = requests[1]
        .messages
        .iter()
        .filter_map(|message| match message.as_canonical() {
            Some(MessageBlock::User(user))
                if matches!(
                    &user.kind,
                    rustx_transcript::message::types::InboundKind::Context(
                        rustx_transcript::message::types::ContextKind::AgentStatus(_)
                    )
                ) =>
            {
                Some(user)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(status_messages.len(), 1, "one canonical status fact");
    let status_text = match &status_messages[0].content[0] {
        UserContentBlock::Text(text) => &text.text,
        _ => panic!("status context is text"),
    };
    assert!(
        status_text.contains(
            "<system-reminder>\nTimezone: UTC\nCurrent time: 2026-08-07 12:00:00\n</system-reminder>"
        ) && !status_text.contains("Inbound message time"),
        "the rendered status is committed through Context Assembly"
    );
    let serialized = serde_json::to_string(&requests[1].messages).expect("serialize");
    assert!(
        serialized.contains('S'),
        "the summary reaches the projection"
    );
    assert!(
        matches!(
            committed_summary(&result),
            rustx_model::projected::ProjectedMessage::User {
                source: UserSource::Runtime,
                kind: rustx_model::projected::ProjectedUserKind::CompactionContext,
                timestamp: None,
                ..
            }
        ),
        "a compaction summary never carries a fabricated timestamp"
    );
    let ledger_serialized = serde_json::to_string(result.messages()).expect("serialize");
    assert!(
        ledger_serialized.contains("<system-reminder>"),
        "the admitted Agent Status fact must remain in the Message Ledger"
    );
}

#[tokio::test]
async fn m4_drain_retains_continuation_without_compaction() {
    let state = anthropic_state();
    let (release, parked) = model_release();
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(ModelEvent::ContinuationState {
                block_index: ContentBlockIndex::new(0),
                state: state.clone(),
            }),
            FakeStep::Emit(text_delta(1, "doing")),
            FakeStep::ParkUntilReleased(parked.clone()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tools = tool_registry_with_alpha();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let runtime = runtime_with(
        10_000,
        0,
        0,
        weighted(100, 10, 0),
        FakeContextSummarizer::new(Vec::new()),
    );
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let mailbox = tool_runtime.mailbox().clone();
    let controller_mailbox = mailbox.clone();
    let mut model_parked = model.parked();
    let controller = tokio::spawn(async move {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            model_parked.wait_for(|is_parked| *is_parked),
        )
        .await
        .expect("model park must not stall")
        .expect("model parked");
        controller_mailbox
            .enqueue(inbound_user("msg-inbound-a", "continue", UserSource::Human))
            .expect("enqueue inbound message");
        release.send(true).expect("release turn 1");
    });
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            native_request("attempt-1", vec![user("msg-u0", "hi")], &model, &state),
            capability.into_lease(),
            &cancellation,
            crate::scripted_suites::support::default_execution_policy(),
            runtime,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );
    controller.await.expect("controller task");

    assert_single_terminal(&result.event_history);
    assert!(
        !result
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionStarted { .. })),
        "no compaction below the threshold"
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].continuation,
        Some(state),
        "the ordinary inbound drain does not invalidate the continuation"
    );
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|block| matches!(block.as_canonical(), Some(MessageBlock::User(user)) if user.id == MessageId::new("msg-inbound-a"))),
        "the drained message is part of the projection"
    );
}

/// The SQLite hook arms only after COMMIT; the first hot read then fails.
/// Reconciliation must either install the current projection or stop before start.
#[tokio::test]
async fn committed_checkpoint_hot_reconciliation_never_starts_from_stale_input() {
    use rustx_session::sqlite::CompactionFaultOperation;
    for (stage, recovered) in [
        (CompactionFaultOperation::AfterCommitOneHotReadFailure, true),
        (
            CompactionFaultOperation::AfterCommitTwoHotReadFailures,
            false,
        ),
    ] {
        let model = fake_model(vec![vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "answer")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ]]);
        let summarizer = Arc::new(FakeContextSummarizer::new(vec![FakeSummaryStep::Return(
            "new projection".into(),
        )]));
        let context = ContextRuntime::with_scripted_summarizer(
            engine(200, 0, 5, weighted(100, 10, 0)),
            summarizer.clone(),
            None,
            CompactionBudgets::new(1, 1, 1_000_000),
        );
        let sqlite = Arc::new(rustx_session::Session::in_memory(conversation()).unwrap());
        let store = sqlite.clone();
        let tool_runtime = common::tool_runtime_with_store(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
            Some(sqlite.clone()),
        );
        sqlite.arm_compaction_fault_script([stage]);
        let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let result = common::durable_agent_result(
            AgentExecution::new(
                request(
                    "attempt-1",
                    vec![user("old-a", "A"), user("old-b", "B")],
                    1,
                    &model,
                ),
                capability.into_lease(),
                &cancellation,
                crate::scripted_suites::support::default_execution_policy(),
                context,
                &tool_runtime,
                rustx::agent::AttemptLifecycle::full_access(),
            )
            .unwrap()
            .run()
            .await,
            store.as_ref(),
        );
        assert_eq!(
            summarizer.requests().len(),
            1,
            "reconciliation never regenerates a summary"
        );
        assert_eq!(result.projections.len(), 1);
        assert_eq!(
            result
                .event_history
                .iter()
                .filter(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. }))
                .count(),
            1
        );
        assert!(
            !result
                .event_history
                .iter()
                .any(|event| matches!(event, RuntimeEvent::CompactionFailed { .. })),
            "confirmed commit cannot produce contradictory failure"
        );
        assert_eq!(model.requests().len(), usize::from(recovered));
        if recovered {
            assert!(matches!(
                model.requests()[0].messages[0],
                ModelInputMessage::Derived(_)
            ));
            assert_eq!(
                result.snapshot_history()[0].history_cut.checkpoint_id,
                result
                    .projections
                    .last()
                    .map(|p| p.candidate.checkpoint_id.clone())
            );
        } else {
            assert!(result.durable_failure.is_some());
            assert_eq!(result.snapshot_history(), []);
            assert!(
                !result
                    .event_history
                    .iter()
                    .any(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
            );
        }
    }
}

#[tokio::test]
async fn n1_incomplete_search_settles_once_as_runtime_failure_even_after_real_overflow() {
    for overflow in [false, true] {
        let model = fake_model(vec![vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(ModelEvent::Failed {
                error: overflow_error(),
            }),
        ]]);
        let history: Vec<_> = (1..=129)
            .map(|n| user(&format!("M{n}"), "history"))
            .collect();
        let summarizer = Arc::new(FakeContextSummarizer::new(vec![FakeSummaryStep::Return(
            "must not run".into(),
        )]));
        let context = ContextRuntime::with_scripted_summarizer(
            engine(
                if overflow { 100_000 } else { 100 },
                0,
                0,
                Arc::new(rustx_host::tokens::ClosureTokenEstimator::new(
                    |messages, _, _| {
                        if messages
                            .iter()
                            .any(|message| matches!(message, ModelInputMessage::Derived(_)))
                        {
                            200_000
                        } else {
                            1_000
                        }
                    },
                )),
            ),
            summarizer.clone(),
            None,
            CompactionBudgets::new(0, 1, 10),
        );
        let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
        let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let result = common::durable_agent_result(
            AgentExecution::new(
                request("attempt-1", history.clone(), 1, &model),
                capability.into_lease(),
                &cancellation,
                support::default_execution_policy(),
                context,
                &tool_runtime,
                rustx::agent::AttemptLifecycle::full_access(),
            )
            .unwrap()
            .run()
            .await,
            tool_runtime.durable_store().as_ref(),
        );
        assert_eq!(model.requests().len(), usize::from(overflow));
        assert_eq!(
            summarizer.requests(),
            [] as [crate::context::summarizer::SummaryRequest; 0]
        );
        assert_eq!(result.messages(), history);
        assert_single_terminal(&result.event_history);
        let RuntimeEvent::AttemptFailed {
            error:
                AttemptFailure::Runtime {
                    error:
                        rustx_transcript::runtime::types::RuntimeError::ContextCompactionFailed {
                            message,
                        },
                },
            ..
        } = result.event_history.last().unwrap()
        else {
            panic!("incomplete search is a runtime planning failure");
        };
        assert!(message.contains("compaction candidate search incomplete"));
        assert_eq!(
            result
                .event_history
                .iter()
                .filter(|event| matches!(event, RuntimeEvent::CompactionFailed { .. }))
                .count(),
            1
        );
        assert_eq!(
            result
                .event_history
                .iter()
                .filter(|event| matches!(event, RuntimeEvent::ModelRequestStarted { .. }))
                .count(),
            usize::from(overflow)
        );
        assert!(
            tool_runtime
                .durable_store()
                .projection_head()
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn n1_default_middle_candidate_commits_and_freezes_the_subsequent_primary_input() {
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text_delta(0, "done")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let history: Vec<_> = (1..=129)
        .map(|n| {
            let text = if n <= 2 {
                "x".repeat(100_000)
            } else {
                "history".into()
            };
            user(&format!("M{n}"), &text)
        })
        .collect();
    let historical = rustx_model::input::canonical_input(&history);
    let recent =
        rustx_host::tokens::DefaultTokenEstimator.estimate_input(&historical[2..], "", &[]);
    let summarizer = Arc::new(FakeContextSummarizer::new(vec![FakeSummaryStep::Return(
        "Earlier work summarized.".into(),
    )]));
    let context = ContextRuntime::with_scripted_summarizer(
        engine(
            10_000,
            0,
            recent,
            Arc::new(rustx_host::tokens::DefaultTokenEstimator),
        ),
        summarizer.clone(),
        None,
        CompactionBudgets::new(1, 128, 100_000),
    );
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", history.clone(), 1, &model),
            capability.into_lease(),
            &cancellation,
            support::default_execution_policy(),
            context,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .unwrap()
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );
    assert_eq!(summarizer.requests().len(), 1);
    assert_complete_user_fragment(&summarizer.requests()[0], &historical[..2]);
    assert_eq!(model.requests().len(), 1);
    let sent = &model.requests()[0];
    assert_summary_original_sources(tool_runtime.durable_store().as_ref(), sent, &history[..2]);
    assert!(!sent.messages.iter().any(|item| {
        item.canonical_id()
            .is_some_and(|id| ["M1", "M2"].contains(&id.as_str()))
    }));
    for n in 3..=129 {
        assert!(
            sent.messages
                .iter()
                .any(|item| item.canonical_id() == Some(history[n - 1].id()))
        );
    }
    let store = tool_runtime.durable_store();
    assert!(store.projection_head().unwrap().is_some());
    let snapshot = &result.snapshot_history()[0];
    assert_eq!(
        store
            .reconstruct_model_request(&snapshot.request_id)
            .unwrap(),
        *sent
    );
    assert_eq!(&store.load_canonical().unwrap()[..history.len()], history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_single_terminal(&result.event_history);
}

#[tokio::test]
async fn n1_cancellation_during_exact_query_settles_without_summary_commit_or_request() {
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let controller_cancellation = cancellation.clone();
    let queries = Arc::new(AtomicUsize::new(0));
    let counted = queries.clone();
    let estimator = rustx_host::tokens::ClosureTokenEstimator::new(move |messages, _, _| {
        if matches!(messages, [ModelInputMessage::Derived(_)]) {
            counted.fetch_add(1, Ordering::SeqCst);
            controller_cancellation.cancel();
        }
        1000
    });
    let model = fake_model(vec![]);
    let summarizer = Arc::new(FakeContextSummarizer::new(vec![]));
    let context = ContextRuntime::with_scripted_summarizer(
        engine(100, 0, 0, Arc::new(estimator)),
        summarizer.clone(),
        None,
        CompactionBudgets::new(0, 1, 10),
    );
    let history: Vec<_> = (1..=129)
        .map(|n| user(&format!("M{n}"), "history"))
        .collect();
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", history.clone(), 1, &model),
            capability.into_lease(),
            &cancellation,
            support::default_execution_policy(),
            context,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .unwrap()
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );
    assert_eq!(queries.load(Ordering::SeqCst), 1);
    assert_single_terminal(&result.event_history);
    assert!(matches!(
        result.event_history.last(),
        Some(RuntimeEvent::AttemptCancelled { .. })
    ));
    assert_eq!(
        summarizer.requests(),
        [] as [crate::context::summarizer::SummaryRequest; 0]
    );
    assert_eq!(
        model.requests(),
        [] as [rustx_model::types::ModelRequest; 0]
    );
    assert_eq!(result.messages(), history);
    assert!(!result.event_history.iter().any(|event| matches!(
        event,
        RuntimeEvent::ModelRequestStarted { .. }
            | RuntimeEvent::CompactionCompleted { .. }
            | RuntimeEvent::CompactionFailed { .. }
    )));
    let store = tool_runtime.durable_store();
    assert!(store.projection_head().unwrap().is_none());
    let operation = result
        .event_history
        .iter()
        .find_map(|event| match event {
            RuntimeEvent::CompactionStarted { operation_id, .. } => Some(operation_id),
            _ => None,
        })
        .expect("planning operation allocated before its first exact query");
    assert!(
        store
            .projection_receipt(operation, "unused")
            .unwrap()
            .is_none()
    );
}

#[derive(Debug)]
struct ProductionUploadFixture {
    calls: Arc<AtomicUsize>,
    owner: Arc<dyn rustx_model::uploads::UploadProjectionResolver>,
}
impl rustx_model::uploads::UploadProjectionResolver for ProductionUploadFixture {
    fn resolve(
        &self,
        messages: &[ModelInputMessage],
    ) -> Result<rustx_model::uploads::UploadProjection, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.owner.resolve(messages)
    }
}
#[tokio::test]
async fn production_image_compaction_discovers_second_of_129_boundaries() {
    production_media_middle_candidate(true, false).await;
}
#[tokio::test]
async fn production_upload_compaction_discovers_second_of_129_boundaries() {
    production_media_middle_candidate(false, true).await;
}
#[tokio::test]
async fn production_mixed_media_compaction_discovers_second_of_129_boundaries() {
    production_media_middle_candidate(true, true).await;
}
async fn production_media_middle_candidate(image: bool, upload: bool) {
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text_delta(0, "done")),
        FakeStep::Emit(done(ModelFinishReason::Stop)),
    ]]);
    let mut history: Vec<_> = (1..=129)
        .map(|n| {
            let text = if n <= 2 {
                "x".repeat(100_000)
            } else {
                "history".into()
            };
            user(&format!("M{n}"), &text)
        })
        .collect();
    let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    if image {
        let mut bytes = Vec::new();
        png::Encoder::new(&mut bytes, 1, 1)
            .write_header()
            .unwrap()
            .write_image_data(&[0])
            .unwrap();
        let id = tool_runtime.artifacts().put_bounded(&bytes).unwrap();
        let MessageBlock::User(first) = &mut history[0] else {
            unreachable!()
        };
        first.content.push(UserContentBlock::Image(
            rustx_transcript::message::content::ImageReference {
                artifact_id: id,
                alt: None,
            },
        ));
    }
    let session_root = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let upload_owner = if upload {
        use rustx::local_runtime::session::uploads::{SessionUploadResolver, UploadFile};
        use rustx::local_runtime::{
            session::SessionPersistentState, session_controller::SessionController,
        };
        let controller = SessionController::open(session_root.path()).unwrap();
        let session = controller
            .create_session(SessionPersistentState::from_input(
                &rustx::local_runtime::configuration::SessionConfigInput::new(
                    workspace.path().to_path_buf(),
                ),
            ))
            .await
            .unwrap()
            .session;
        let execution = crate::session_execution_support::ExecutionFixture::for_session(
            workspace.path(),
            controller,
            session.id.clone(),
        );
        let files = execution
            .session_controller()
            .upload(
                &session.id,
                None,
                vec![UploadFile {
                    name: "data.txt".into(),
                    data: b"local, Session-owned contents".to_vec().into(),
                }],
            )
            .await
            .unwrap();
        execution.settle().await;
        let MessageBlock::User(first) = &mut history[0] else {
            unreachable!()
        };
        first
            .content
            .push(UserContentBlock::UploadedFile(files[0].file.clone()));
        Some(Arc::new(SessionUploadResolver::for_session(
            session_root.path(),
            session.id,
        ))
            as Arc<dyn rustx_model::uploads::UploadProjectionResolver>)
    } else {
        None
    };
    let media: Vec<_> = match &history[0] {
        MessageBlock::User(u) => u
            .content
            .iter()
            .filter(|b| !matches!(b, UserContentBlock::Text(_)))
            .cloned()
            .collect(),
        _ => unreachable!(),
    };
    let MessageBlock::User(last) = &mut history[128] else {
        unreachable!()
    };
    last.content.extend(media);
    let historical = rustx_model::input::canonical_input(&history);
    let summarizer = Arc::new(FakeContextSummarizer::new(vec![FakeSummaryStep::Return(
        "Earlier work summarized.".into(),
    )]));
    let mut context = ContextRuntime::with_scripted_summarizer(
        engine(
            10_000,
            0,
            0,
            Arc::new(rustx_host::tokens::DefaultTokenEstimator),
        ),
        summarizer.clone(),
        None,
        CompactionBudgets::new(1, 128, 100_000),
    );
    let resolutions = Arc::new(AtomicUsize::new(0));
    if let Some(owner) = upload_owner.clone() {
        context
            .engine
            .set_upload_resolver(Arc::new(ProductionUploadFixture {
                calls: resolutions.clone(),
                owner,
            }));
    }
    let mut oracle = context.engine.clone();
    oracle.set_image_projection(
        tool_runtime.artifacts().clone(),
        if image {
            rustx_model::images::ImageRequestBudget::default()
        } else {
            rustx_model::images::ImageRequestBudget::TEXT_ONLY
        },
    );
    oracle
        .prepare_media(
            &historical.clone().into(),
            &historical.clone().into(),
            &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
        )
        .await
        .unwrap();
    let primary_price = |n| {
        let mut candidate = vec![crate::context::planning::minimum_summary()];
        candidate.extend_from_slice(&historical[n..]);
        oracle.estimate_model_input(&candidate.into(), "", &[])
    };
    assert!(primary_price(1) > 9_999);
    assert!(primary_price(2) <= 9_999);
    let recent = oracle.estimate_model_input(&historical[2..].to_vec().into(), "", &[]);
    let summary_sources = oracle
        .rendered_input(&historical[..2].to_vec().into())
        .unwrap()
        .to_vec();
    context.engine = engine(
        10_000,
        0,
        recent,
        Arc::new(rustx_host::tokens::DefaultTokenEstimator),
    );
    if let Some(owner) = upload_owner {
        context
            .engine
            .set_upload_resolver(Arc::new(ProductionUploadFixture {
                calls: resolutions.clone(),
                owner,
            }));
    }
    resolutions.store(0, Ordering::SeqCst);
    rustx::model::media::take_work();
    let mut execution_request = request("attempt-1", history.clone(), 1, &model);
    if image {
        let mut fixture = FixtureModel::text(
            "fixture/media",
            rustx_declarations::model::protocol::ModelProtocol::OpenAiChatCompletions,
        );
        fixture.extra_input_modalities.push("image");
        execution_request.model = fixture_session_model(
            &[fixture],
            "fixture/media",
            &ScriptedAdapterFactory::new(model.clone()),
        )
        .snapshot()
        .unwrap();
    }
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = common::durable_agent_result(
        AgentExecution::new(
            execution_request,
            capability.into_lease(),
            &cancellation,
            support::default_execution_policy(),
            context,
            &tool_runtime,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .unwrap()
        .run()
        .await,
        tool_runtime.durable_store().as_ref(),
    );
    assert_eq!(
        summarizer.requests().len(),
        1,
        "{:#?}",
        result.event_history
    );
    assert_complete_user_fragment(&summarizer.requests()[0], &summary_sources);
    assert_eq!(model.requests().len(), 1);
    let sent = &model.requests()[0];
    assert_summary_original_sources(tool_runtime.durable_store().as_ref(), sent, &history[..2]);
    assert!(!sent.messages.iter().any(|item| {
        item.canonical_id()
            .is_some_and(|id| ["M1", "M2"].contains(&id.as_str()))
    }));
    for n in 3..=128 {
        assert!(
            sent.messages
                .iter()
                .any(|item| item.canonical_id() == Some(history[n - 1].id()))
        );
    }
    if image {
        assert_eq!(sent.images.len(), 1);
    }
    if upload {
        assert!(sent.messages.iter().any(|m| matches!(m, ModelInputMessage::Derived(d) if d.sources.iter().any(|r| r.message_id.as_str() == "M129") && d.transformations.contains(&rustx_model::projected::SemanticTransformation::UploadRendering))));
        assert!(!sent.messages.iter().any(|m| matches!(m.view(), rustx_model::projected::ModelMessageView::User(blocks) if blocks.iter().any(|b| matches!(b, UserContentBlock::UploadedFile(_))))));
    }
    let store = tool_runtime.durable_store();
    assert!(store.projection_head().unwrap().is_some());
    let snapshot = &result.snapshot_history()[0];
    assert_eq!(
        store
            .reconstruct_model_request(&snapshot.request_id)
            .unwrap(),
        *sent
    );
    let reopened = rustx_session::Session::open(
        conversation(),
        &tool_runtime.storage_root().join("conversation.sqlite"),
    )
    .unwrap();
    assert_eq!(
        reopened
            .reconstruct_model_request(&snapshot.request_id)
            .unwrap(),
        *sent
    );
    assert_eq!(&store.load_canonical().unwrap()[..history.len()], history);
    assert_outcome(
        &result,
        &AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop,
        },
    );
    assert_single_terminal(&result.event_history);
    if upload {
        assert_eq!(resolutions.load(Ordering::SeqCst), 1);
    }
}

#[derive(Debug)]
struct FailedMediaResolver {
    cancellation: Option<AgentCancellation>,
    path: Option<String>,
    calls: Arc<AtomicUsize>,
}
impl rustx_model::uploads::UploadProjectionResolver for FailedMediaResolver {
    fn resolve(
        &self,
        messages: &[ModelInputMessage],
    ) -> Result<rustx_model::uploads::UploadProjection, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(cancel) = &self.cancellation {
            cancel.cancel();
        }
        let path = self.path.as_ref().ok_or("Session upload unavailable")?;
        let mut seen = std::collections::BTreeSet::new();
        Ok(rustx_model::uploads::UploadProjection {
            files: messages
                .iter()
                .filter_map(|m| match m.view() {
                    rustx_model::projected::ModelMessageView::User(c) => Some(c),
                    _ => None,
                })
                .flat_map(|c| c.iter())
                .filter_map(|b| match b {
                    UserContentBlock::UploadedFile(f) if seen.insert(f.clone()) => {
                        Some(rustx_model::uploads::ResolvedUpload {
                            file: f.clone(),
                            path: path.clone(),
                        })
                    }
                    _ => None,
                })
                .collect(),
        })
    }
}
#[tokio::test]
async fn production_media_failures_and_cancelled_resolution_start_no_request_or_checkpoint() {
    for case in [
        "missing-image",
        "corrupt-image",
        "unresolved-upload",
        "relative-upload",
        "cancel",
    ] {
        let model = fake_model(vec![]);
        let summarizer = Arc::new(FakeContextSummarizer::new(vec![]));
        let mut context = ContextRuntime::with_scripted_summarizer(
            engine(
                100,
                0,
                0,
                Arc::new(rustx_host::tokens::DefaultTokenEstimator),
            ),
            summarizer.clone(),
            None,
            CompactionBudgets::new(1, 10, 100_000),
        );
        let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let calls = Arc::new(AtomicUsize::new(0));
        let mut history = vec![user("M1", &"history".repeat(1000)), user("M2", "history")];
        let MessageBlock::User(first) = &mut history[0] else {
            unreachable!()
        };
        if case.contains("image") || case == "cancel" {
            let id = if case == "corrupt-image" {
                tool_runtime.artifacts().put_bounded(b"not PNG").unwrap()
            } else {
                rustx::runtime::ArtifactId::new("artifact_999")
            };
            first.content.push(UserContentBlock::Image(
                rustx_transcript::message::content::ImageReference {
                    artifact_id: id,
                    alt: None,
                },
            ));
        }
        if case.contains("upload") || case == "cancel" {
            first.content.push(UserContentBlock::UploadedFile(
                rustx_transcript::message::content::UploadedFileRef {
                    batch_id: "batch".into(),
                    name: "file.txt".into(),
                },
            ));
            context
                .engine
                .set_upload_resolver(Arc::new(FailedMediaResolver {
                    cancellation: (case == "cancel").then(|| cancellation.clone()),
                    path: match case {
                        "unresolved-upload" => None,
                        "relative-upload" => Some("relative".into()),
                        _ => Some("/session/file.txt".into()),
                    },
                    calls: calls.clone(),
                }));
        }
        let mut execution_request = request("attempt-1", history.clone(), 1, &model);
        let mut fixture = FixtureModel::text(
            "fixture/media",
            rustx_declarations::model::protocol::ModelProtocol::OpenAiChatCompletions,
        );
        fixture.extra_input_modalities.push("image");
        execution_request.model = fixture_session_model(
            &[fixture],
            "fixture/media",
            &ScriptedAdapterFactory::new(model.clone()),
        )
        .snapshot()
        .unwrap();
        let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
        rustx::model::media::take_work();
        let result = common::durable_agent_result(
            AgentExecution::new(
                execution_request,
                capability.into_lease(),
                &cancellation,
                support::default_execution_policy(),
                context,
                &tool_runtime,
                rustx::agent::AttemptLifecycle::full_access(),
            )
            .unwrap()
            .run()
            .await,
            tool_runtime.durable_store().as_ref(),
        );
        assert_single_terminal(&result.event_history);
        assert_eq!(
            summarizer.requests(),
            [] as [crate::context::summarizer::SummaryRequest; 0]
        );
        assert_eq!(
            model.requests(),
            [] as [rustx_model::types::ModelRequest; 0]
        );
        assert_eq!(result.messages(), history);
        assert!(!result.event_history.iter().any(|e| matches!(
            e,
            RuntimeEvent::ModelRequestStarted { .. }
                | RuntimeEvent::CompactionStarted { .. }
                | RuntimeEvent::CompactionCompleted { .. }
        )));
        let store = tool_runtime.durable_store();
        assert!(store.projection_head().unwrap().is_none());
        assert_eq!(
            store
                .projection_timeline(
                    rustx_model::context::checkpoint::ProjectionActivationId(0),
                    64
                )
                .unwrap(),
            [] as [rustx_session::projection::ProjectionRecord; 0]
        );
        if case == "cancel" {
            assert!(matches!(
                result.event_history.last(),
                Some(RuntimeEvent::AttemptCancelled { .. })
            ));
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert_eq!(rustx::model::media::take_work().reads, 0);
        } else {
            assert!(
                matches!(
                    result.event_history.last(),
                    Some(RuntimeEvent::AttemptFailed { .. })
                ),
                "{case}: {:?}",
                result.event_history
            );
        }
    }
}

#[tokio::test]
async fn mandatory_adapter_preflight_rejects_native_history_without_continuation_before_start() {
    use rustx_declarations::model::protocol::ModelProtocol;
    use rustx_transcript::message::types::{AssistantMessageBlock, ReasoningBlock};
    let cases = [
        (
            ModelProtocol::AnthropicMessages,
            ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stored {
                previous_response_id: "foreign-response".into(),
            }),
        ),
        (
            ModelProtocol::AnthropicMessages,
            ProviderContinuationState::Anthropic(AnthropicContinuation {
                opaque: serde_json::json!({"type":"thinking","thinking":"native", "signature":123})
                    .into(),
            }),
        ),
        (
            ModelProtocol::OpenAiResponses,
            ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stateless {
                items: vec![
                    serde_json::json!({"type":"function_call","id":"native", "summary":[]}),
                ]
                .into(),
            }),
        ),
    ];
    for (protocol, native) in cases {
        let model = fake_model(vec![vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "should not dispatch")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ]]);
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let tool_runtime = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
        let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
        let selected_model = fixture_session_model(
            &[FixtureModel::text("fixture/native", protocol)],
            "fixture/native",
            &ScriptedAdapterFactory::new(model.clone()),
        )
        .snapshot()
        .unwrap();
        let history = vec![
            user("M1", "history"),
            MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("M2"),
                content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
                    origin: selected_model.primary().invocation_config().replay_origin(),
                    text: Some("native".into()),
                    provider_state: Some(native),
                })],
            }),
            user("M3", "next"),
        ];
        let mut input = request("attempt-1", history.clone(), 128, &model);
        input.model = selected_model;
        let summarizer = FakeContextSummarizer::new(Vec::new());
        let result = common::durable_agent_result(
            AgentExecution::new(
                input,
                capability.into_lease(),
                &cancellation,
                support::default_execution_policy(),
                runtime_with(100_000, 0, 0, weighted(1, 1, 0), summarizer),
                &tool_runtime,
                rustx::agent::AttemptLifecycle::full_access(),
            )
            .unwrap()
            .run()
            .await,
            tool_runtime.durable_store().as_ref(),
        );
        assert_single_terminal(&result.event_history);
        assert!(
            model.requests().is_empty(),
            "incompatible {protocol:?} dispatched"
        );
        assert!(
            !result
                .event_history
                .iter()
                .any(|e| matches!(e, RuntimeEvent::ModelRequestStarted { .. }))
        );
        assert_eq!(result.snapshot_history(), []);
        assert_eq!(result.messages(), history);
        assert!(matches!(
            result.event_history.last(),
            Some(RuntimeEvent::AttemptFailed { .. })
        ));
    }
}

#[tokio::test]
async fn mandatory_preflight_validates_once_for_frozen_transient_retries() {
    let mut transient = fail(rustx_model::error::ModelErrorKind::Transport, "transient");
    let ModelEvent::Failed { error } = &mut transient else {
        unreachable!()
    };
    error.retry_disposition = rustx_model::error::ModelRetryDisposition::Transient;
    let model = fake_model(vec![
        vec![FakeStep::Emit(transient)],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(text_delta(0, "answer")),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tools = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(ToolRegistry::new(), &tools).await;
    let _ = rustx_host::adapter::validation::take_preflights();
    let result = common::durable_agent_result(
        AgentExecution::new(
            request("attempt-1", vec![user("M1", "request")], 128, &model),
            capability.into_lease(),
            &cancellation,
            support::default_execution_policy(),
            runtime_with(
                100_000,
                0,
                0,
                weighted(1, 1, 0),
                FakeContextSummarizer::new(vec![]),
            ),
            &tools,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .unwrap()
        .run()
        .await,
        tools.durable_store().as_ref(),
    );
    assert_single_terminal(&result.event_history);
    assert_eq!(rustx_host::adapter::validation::take_preflights(), 1);
    assert_eq!(model.requests().len(), 2);
    assert_eq!(model.requests()[0], model.requests()[1]);
    assert_eq!(result.snapshot_history().len(), 2);
    assert_ne!(
        result.snapshot_history()[0].request_id,
        result.snapshot_history()[1].request_id
    );
    assert_eq!(
        result.snapshot_history()[0].semantic_input_fingerprint,
        result.snapshot_history()[1].semantic_input_fingerprint
    );
    assert_eq!(
        result
            .event_history
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::ModelRequestStarted { .. }))
            .count(),
        2
    );
}

#[tokio::test]
async fn mandatory_preflight_rejects_retained_native_history_after_successful_compaction() {
    use rustx_transcript::message::types::{AssistantMessageBlock, ReasoningBlock};
    let model = fake_model(vec![]);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let tools = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let capability = common::capability_lease(ToolRegistry::new(), &tools).await;
    let selected_model = fixture_session_model(
        &[FixtureModel::text(
            "fixture/native",
            rustx_declarations::model::protocol::ModelProtocol::AnthropicMessages,
        )
        .with_max_output_tokens(1)],
        "fixture/native",
        &ScriptedAdapterFactory::new(model.clone()),
    )
    .snapshot()
    .unwrap();
    let history = vec![
        user("M1", "old"),
        user("M2", "middle"),
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("M3"),
            content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: selected_model.primary().invocation_config().replay_origin(),
                text: Some("native".into()),
                provider_state: Some(ProviderContinuationState::OpenAiResponses(
                    OpenAiResponsesContinuation::Stored {
                        previous_response_id: "foreign-response".into(),
                    },
                )),
            })],
        }),
    ];
    let mut input = request("attempt-1", history.clone(), 1, &model);
    input.model = selected_model;
    let summary = Arc::new(FakeContextSummarizer::new(vec![FakeSummaryStep::Return(
        "summary".into(),
    )]));
    let context = ContextRuntime::with_scripted_summarizer(
        engine(200, 0, 10, weighted(100, 10, 0)),
        summary.clone(),
        None,
        CompactionBudgets::new(1, 1, 1_000_000),
    );
    let result = common::durable_agent_result(
        AgentExecution::new(
            input,
            capability.into_lease(),
            &cancellation,
            support::default_execution_policy(),
            context,
            &tools,
            rustx::agent::AttemptLifecycle::full_access(),
        )
        .unwrap()
        .run()
        .await,
        tools.durable_store().as_ref(),
    );
    assert_single_terminal(&result.event_history);
    assert_eq!(summary.requests().len(), 1);
    assert_eq!(result.projections.len(), 1);
    assert_eq!(result.snapshot_history(), []);
    assert_eq!(
        model.requests(),
        [] as [rustx_model::types::ModelRequest; 0]
    );
    assert_eq!(result.messages(), history);
    assert_eq!(
        result
            .event_history
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::CompactionCompleted { .. }))
            .count(),
        1
    );
    assert!(
        !result
            .event_history
            .iter()
            .any(|e| matches!(e, RuntimeEvent::ModelRequestStarted { .. }))
    );
    assert!(matches!(
        result.event_history.last(),
        Some(RuntimeEvent::AttemptFailed { .. })
    ));
}

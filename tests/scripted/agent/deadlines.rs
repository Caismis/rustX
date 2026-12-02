//! Issue #135: deterministic model request response-start and stream-idle
//! deadline regressions.
//!
//! The primary tests drive the real Agent Loop with the in-crate fake model,
//! the durable request-start/outcome path, and the publication coalescer.
//! Every semantic cut is controlled by the runtime manual monotonic clock and
//! explicit synchronization channels; wall-clock time is used only as an
//! outer anti-hang guard.

use super::super::{common, support};

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustx::agent::{
    AgentCancellation, AgentExecution, AgentExecutionObserver, AgentExecutionRequest,
};
use rustx::context::{
    AgentStatusEngine, CompactionBudgets, ContextConfig, ContextEngine, ContextRuntime,
    DefaultTokenEstimator, ModelBackedSummarizer, SummaryRequest,
};
use rustx::conversation::ConversationState;
use rustx::events::types::{AttemptFailure, AttemptOutcome, RuntimeEvent};
use rustx::message::content::TextBlock;
use rustx::message::types::{
    ContentBlockIndex, InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx::model::adapter::ModelStreamItem;
use rustx::model::deadline::{
    ModelDeadlinePhase, ModelProgress, ModelRequestDeadline, ModelTimeoutPolicy,
};
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::model::types::ModelUsage;
use rustx::runtime::continuation::{AnthropicContinuation, ProviderContinuationState};
use rustx::runtime::conversation_runtime::{
    ConversationContextConfig, ConversationRuntime, RuntimeConversationConfig,
};
use rustx::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId, ToolCallId, ToolId};
use rustx::runtime::{ManualMonotonicClock, MonotonicClock};
use rustx::tools::executor::ToolRegistry;
use rustx::tools::types::ToolCallStart;
use support::context::{FakeContextSummarizer, FakeSummaryStep, ScriptedEstimator};
use support::fake::{FakeModel, FakeStep, fake_model, model_release};

const CONVERSATION: &str = "conv_27183d89-efe9-768e-8a3d-58ea962d8013";

fn conversation() -> ConversationId {
    ConversationId::new(CONVERSATION)
}

fn user(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    })
}

fn text_content(text: &str) -> Vec<UserContentBlock> {
    vec![UserContentBlock::Text(TextBlock {
        text: text.to_owned(),
    })]
}

fn request(attempt: &str, model: &Arc<FakeModel>) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-135"),
        conversation_id: conversation(),
        attempt_id: AttemptId::new(attempt),
        conversation: ConversationState::from_messages(vec![user("seed", "hello")])
            .expect("valid fixture conversation"),
        initial_turn_trigger: rustx::runtime::inbound::InitialTurnTrigger::Continuation,
        model: support::attempt_model_with_window(model.clone(), "fake-model", 10_000_000, 512),
    }
}

fn runtime() -> ContextRuntime {
    let engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 10_000_000,
            reserve_tokens: 0,
            keep_recent_tokens: 0,
        },
        Arc::new(ScriptedEstimator::new(10, 10, 10)),
    )
    .expect("valid context configuration");
    ContextRuntime::with_scripted_summarizer(
        engine,
        Arc::new(FakeContextSummarizer::new(Vec::<FakeSummaryStep>::new())),
        Some(AgentStatusEngine::default()),
        CompactionBudgets::new(1, 1, 1_000_000),
    )
}

async fn make_execution<'a>(
    attempt: &str,
    model: &Arc<FakeModel>,
    cancellation: &'a AgentCancellation,
    tool_runtime: &'a rustx::tools::runtime::ConversationToolRuntime,
    policy: ModelTimeoutPolicy,
    clock: Arc<ManualMonotonicClock>,
) -> AgentExecution<'a> {
    let capability = common::capability_lease(ToolRegistry::new(), tool_runtime).await;
    let mut execution = AgentExecution::new(
        request(attempt, model),
        capability.into_lease(),
        cancellation,
        crate::agent::execution::AgentExecutionRuntimePolicy {
            asynchronous: None,
            workspace_changes: None,
            subagent_context: None,
            workflow_output: None,
            model_timeout_policy: policy,
            tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
            monotonic_clock: Arc::clone(&clock) as Arc<dyn MonotonicClock>,
            last_permission_reminder_mode: None,
            permission_task_message: None,
            recovered_permission_task_message: None,
            approval_mode: rustx::runtime::ApprovalMode::FullAccess,
        },
        runtime(),
        tool_runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_publication_policy(
        rustx::publication::CoalescePolicy::default(),
        clock as Arc<dyn MonotonicClock>,
    );
    execution.install_model_timeout_policy(policy);
    execution
}

fn started() -> ModelEvent {
    ModelEvent::Started
}

fn text(text: &str) -> ModelEvent {
    ModelEvent::TextDelta {
        block_index: ContentBlockIndex::new(0),
        text: text.to_owned(),
    }
}

fn reasoning(text: &str) -> ModelEvent {
    ModelEvent::ReasoningDelta {
        block_index: ContentBlockIndex::new(0),
        text: text.to_owned(),
    }
}

fn usage(input_tokens: u64, output_tokens: u64) -> ModelEvent {
    ModelEvent::UsageUpdate {
        usage: ModelUsage {
            input_tokens: Some(input_tokens),
            output_tokens: Some(output_tokens),
            total_tokens: Some(input_tokens + output_tokens),
            details: None,
        },
    }
}

fn continuation() -> ModelEvent {
    ModelEvent::ContinuationState {
        block_index: ContentBlockIndex::new(0),
        state: ProviderContinuationState::Anthropic(AnthropicContinuation {
            opaque: serde_json::json!({"signature": "sig-135"}).into(),
        }),
    }
}

fn completed() -> ModelEvent {
    ModelEvent::Completed {
        finish_reason: ModelFinishReason::Stop,
        usage: None,
    }
}

fn timeout_policy(response_start_ms: u64, stream_idle_ms: u64) -> ModelTimeoutPolicy {
    ModelTimeoutPolicy::new(
        Duration::from_millis(response_start_ms),
        Duration::from_millis(stream_idle_ms),
    )
}

fn summary_invocation(model: &Arc<FakeModel>) -> rustx::model::ResolvedModelInvocation {
    support::attempt_model_with_window(model.clone(), "fake-model", 10_000_000, 128)
        .summary_invocation()
        .clone()
}

/// Builds a real conversation runtime with one explicitly injected test
/// clock. The injection is restricted to the composition-root test seam;
/// runtime admission still constructs the primary and summary consumers from
/// `RuntimeInner` exactly as production does.
async fn runtime_with_manual_clock(
    conversation_id: &str,
    initial_messages: Vec<MessageBlock>,
    scripts: Vec<Vec<FakeStep>>,
    policy: ModelTimeoutPolicy,
    clock: Arc<ManualMonotonicClock>,
) -> (tempfile::TempDir, ConversationRuntime, Arc<FakeModel>) {
    let dir = tempfile::tempdir().expect("temp dir");
    let conversation_id = ConversationId::new(conversation_id);
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let tool_runtime = rustx::tools::runtime::ConversationToolRuntime::from_config(
        conversation_id.clone(),
        rustx::tools::runtime::ConversationRuntimeConfig::new(
            &workspace,
            dir.path().join("artifacts"),
        )
        .with_extensions(rustx::extensions::NativeAgentExtensions::with_agent_status(
            rustx::context::AgentStatusConfig::default(),
        )),
    )
    .expect("tool runtime");
    let capability = rustx::capabilities::CapabilityCoordinator::new(
        rustx::capabilities::CapabilityCoordinatorConfig {
            source_demand: rustx::capabilities::source::ToolSourceDemand::default(),
            conversation_id: conversation_id.clone(),
            workspace: tool_runtime.workspace().clone(),
            base_tool_registry: Arc::new(ToolRegistry::new()),
            extension_tools: tool_runtime.extension_tool_plane(),
            agent_activation: rustx::capabilities::AgentActivation::default(),
            skill_discovery: rustx::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: tool_runtime.environment().clone(),
            environment_store_root: dir.path().join("skill-env"),
        },
    )
    .expect("capability coordinator");
    let candidate = capability
        .prepare_candidate()
        .await
        .expect("capability candidate");
    capability.commit(candidate).expect("capability commit");

    let model = fake_model(scripts);
    let adapter: Arc<dyn rustx::model::ModelAdapter> = model.clone();
    let resources = Arc::new(rustx::runtime::RuntimeResourceSnapshot::new(
        rustx::runtime::RuntimeResourceRevision::new(1),
        Vec::new(),
        None,
        rustx::context::ContextAssembly::new(),
        capability.current_snapshot(),
    ));
    let runtime = ConversationRuntime::with_test_monotonic_clock(
        RuntimeConversationConfig {
            explicit_model: true,
            agent_id: AgentId::new("agent-135-shared-clock"),
            model: support::model::scripted_session_model(adapter),
            // No tool execution in these suites; Full Access avoids Plan Ask
            // stalls if a future script accidentally emits a mutating call.
            approval_mode: rustx::runtime::ApprovalMode::FullAccess,
            model_timeout_policy: policy,
            tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
            context: ConversationContextConfig {
                status_clock: std::sync::Arc::new(rustx::context::SystemClock),
                estimator: Arc::new(DefaultTokenEstimator),
                status_engine: Some(AgentStatusEngine::default()),
            },
            tool_runtime,
            capability,
            resources,
            clock: None,
            initial_messages,
            subagents: None,
            role: crate::runtime::conversation_runtime::ConversationRole::Root,
        },
        Arc::clone(&clock) as Arc<dyn MonotonicClock>,
    )
    .expect("runtime composition");
    (dir, runtime, model)
}

/// Runs one request until its response-start or stream-idle timeout wins,
/// then cancels during the ordinary retry backoff so the test observes the
/// timeout without waiting for a second actual request.
async fn run_first_timeout(
    attempt: &str,
    prefix: Vec<ModelEvent>,
    policy: ModelTimeoutPolicy,
) -> (common::DurableExecutionAudit, Arc<FakeModel>) {
    let (release, release_rx) = model_release();
    let expected_events =
        u32::try_from(prefix.len()).expect("test event prefix length fits in u32");
    let mut script = prefix.into_iter().map(FakeStep::Emit).collect::<Vec<_>>();
    script.push(FakeStep::ParkUntilReleased(release_rx));
    let model = fake_model(vec![script]);
    let cancellation =
        AgentCancellation::new(rustx::runtime::types::CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let clock = Arc::new(ManualMonotonicClock::new());
    let (event_pause, mut reached, event_release) =
        crate::agent::execution::test_sync::ModelStreamItemPause::install();
    let execution = make_execution(
        attempt,
        &model,
        &cancellation,
        &tool_runtime,
        policy,
        clock.clone(),
    )
    .await;
    let mut execution = execution;
    execution.install_model_stream_item_pause(event_pause);
    let controller_clock = clock.clone();
    let controller_cancellation = cancellation.clone();
    let mut exited = model.streams_exited();
    let controller = tokio::spawn(async move {
        for count in 1..=expected_events {
            reached
                .wait_for(|observed| *observed >= count)
                .await
                .expect("model stream item pause remains open");
            event_release
                .send(())
                .expect("release model stream item pause");
        }
        controller_clock.advance(
            u64::try_from(policy.response_start_timeout.as_millis())
                .expect("test response timeout fits in milliseconds"),
        );
        exited
            .wait_for(|count| *count >= 1)
            .await
            .expect("timed-out stream exits");
        controller_cancellation.cancel();
        drop(release);
    });
    let audit = tokio::time::timeout(Duration::from_secs(2), async {
        let mut execution = execution;
        execution.observe(&publication);
        common::durable_agent_result_with_publication(
            Box::pin(execution.run()).await,
            tool_runtime.durable_store().as_ref(),
            &publication,
        )
    })
    .await
    .expect("timeout test must settle without wall-clock waiting");
    controller.await.expect("timeout controller completes");
    (audit, model)
}

fn timeout_failures(
    audit: &common::DurableExecutionAudit,
) -> Vec<(
    rustx::runtime::identity::RequestId,
    ModelUsage,
    rustx::model::ModelErrorKind,
)> {
    audit
        .event_history
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ModelRequestFailed {
                request_id,
                error,
                usage: Some(usage),
                ..
            } => Some((request_id.clone(), usage.clone(), error.kind.clone())),
            RuntimeEvent::ModelRequestFailed {
                request_id, error, ..
            } => Some((
                request_id.clone(),
                ModelUsage {
                    input_tokens: Some(0),
                    output_tokens: Some(0),
                    total_tokens: Some(0),
                    details: None,
                },
                error.kind.clone(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn deadline_classification_is_shared_and_phase_transitions_are_explicit() {
    let policy = timeout_policy(10, 20);
    let generation_events = [
        text("text"),
        reasoning("reasoning"),
        ModelEvent::ToolCallStarted {
            block_index: ContentBlockIndex::new(0),
            call: ToolCallStart {
                id: ToolCallId::new("call-135"),
                tool_id: ToolId::new("tool-135"),
                name: "tool".to_owned(),
            },
        },
    ];
    for event in generation_events {
        assert_eq!(
            ModelProgress::classify(&ModelStreamItem::Event(event.clone())),
            ModelProgress::Generation
        );
        let clock = ManualMonotonicClock::new();
        let mut deadline = ModelRequestDeadline::new(policy, clock.now_millis());
        clock.advance(10);
        deadline.observe(&ModelStreamItem::Event(event), clock.now_millis());
        assert_eq!(deadline.phase(), ModelDeadlinePhase::Streaming);
        assert_eq!(deadline.deadline_millis(), Some(30));
    }
}

#[test]
fn early_usage_and_continuation_do_not_end_response_start_but_later_liveness_resets_idle() {
    let policy = timeout_policy(10, 20);
    let clock = ManualMonotonicClock::new();
    let mut deadline = ModelRequestDeadline::new(policy, clock.now_millis());
    deadline.observe(
        &ModelStreamItem::Event(ModelEvent::Started),
        clock.now_millis(),
    );
    clock.advance(5);
    deadline.observe(&ModelStreamItem::Event(usage(1, 1)), clock.now_millis());
    deadline.observe(&ModelStreamItem::Event(continuation()), clock.now_millis());
    assert_eq!(deadline.phase(), ModelDeadlinePhase::AwaitingGeneration);
    assert_eq!(deadline.deadline_millis(), Some(10));
    deadline.observe(&ModelStreamItem::Event(text("first")), clock.now_millis());
    assert_eq!(deadline.deadline_millis(), Some(25));
    clock.advance(5);
    deadline.observe(&ModelStreamItem::Event(usage(2, 2)), clock.now_millis());
    assert_eq!(deadline.deadline_millis(), Some(30));
    clock.advance(5);
    deadline.observe(&ModelStreamItem::Event(continuation()), clock.now_millis());
    assert_eq!(deadline.deadline_millis(), Some(35));
    clock.advance(5);
    deadline.observe(&ModelStreamItem::Event(text("second")), clock.now_millis());
    assert_eq!(deadline.deadline_millis(), Some(40));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn started_and_silence_reaches_response_start_timeout() {
    let (audit, model) = Box::pin(run_first_timeout(
        "attempt-135-start",
        vec![started()],
        timeout_policy(10, 20),
    ))
    .await;
    assert_eq!(model.requests().len(), 1);
    let failures = timeout_failures(&audit);
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].2, rustx::model::ModelErrorKind::Timeout);
    assert_eq!(failures[0].0, audit.snapshot_history()[0].request_id);
}

/// A stream that never produces qualifying progress terminates through the
/// idle watchdog, and the phase it violated crosses as a **typed liveness**
/// fact owned by the deadline module.
///
/// Liveness is a different contract from generation integrity and generation
/// budget (Issue #203), and the separation is in the type system: a timeout
/// carries `ModelError::timeout_phase` and *no* `ModelError::generation`, it
/// keeps its transient disposition and the existing transport retry budget,
/// and no consumer has to read a diagnostic message to learn which liveness
/// contract expired.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timeout_carries_its_phase_as_a_typed_fact() {
    // No qualifying progress at all: the response-start phase expires.
    let (audit, _) = Box::pin(run_first_timeout(
        "attempt-135-typed-start",
        vec![started(), usage(3, 1)],
        timeout_policy(10, 20),
    ))
    .await;
    let failure = audit
        .event_history
        .iter()
        .find_map(|event| match event {
            RuntimeEvent::ModelRequestFailed { error, .. } => Some(error.clone()),
            _ => None,
        })
        .expect("one durable timeout failure");
    assert_eq!(failure.kind, rustx::model::ModelErrorKind::Timeout);
    assert_eq!(
        failure.timeout_phase,
        Some(rustx::model::ModelTimeoutPhase::ResponseStart)
    );
    assert!(
        failure.generation.is_none(),
        "a transport timeout is not a generation-safety fact"
    );
    assert_eq!(
        failure.retry_disposition,
        rustx::model::ModelRetryDisposition::Transient,
        "transport liveness keeps the existing transient retry architecture"
    );

    // Generation began and then stopped: the stream-idle phase expires.
    let (audit, _) = Box::pin(run_first_timeout(
        "attempt-135-typed-idle",
        vec![started(), text("partial")],
        timeout_policy(100, 10),
    ))
    .await;
    let failure = audit
        .event_history
        .iter()
        .find_map(|event| match event {
            RuntimeEvent::ModelRequestFailed { error, .. } => Some(error.clone()),
            _ => None,
        })
        .expect("one durable timeout failure");
    assert_eq!(
        failure.timeout_phase,
        Some(rustx::model::ModelTimeoutPhase::StreamIdle)
    );
    assert!(failure.generation.is_none());
}

/// A terminal request owns no deadline, so it cannot expire — and there is no
/// conversion that could turn that state into a plausible one.
///
/// The state machine has three phases; only two can expire. Asking a
/// terminal deadline what it is running against yields nothing at all, so
/// `ModelError::timeout` — whose only argument is a phase obtained from
/// exactly that call — has no input to be given. The impossible expiry is
/// unrepresentable rather than defaulted to stream-idle.
#[test]
fn a_terminal_deadline_cannot_produce_a_timeout_fact() {
    let clock = ManualMonotonicClock::new();
    let mut deadline = ModelRequestDeadline::new(timeout_policy(10, 20), clock.now_millis());
    assert_eq!(
        deadline.pending().map(|(phase, _)| phase),
        Some(rustx::model::ModelTimeoutPhase::ResponseStart)
    );
    deadline.observe(&ModelStreamItem::Event(text("partial")), clock.now_millis());
    assert_eq!(
        deadline.pending().map(|(phase, _)| phase),
        Some(rustx::model::ModelTimeoutPhase::StreamIdle)
    );

    deadline.observe(&ModelStreamItem::Event(completed()), clock.now_millis());
    assert_eq!(deadline.phase(), ModelDeadlinePhase::Terminal);
    assert_eq!(
        deadline.pending(),
        None,
        "a terminal request runs against no deadline, so it offers no phase to expire"
    );
    // The pair is the only source of a timeout phase, so the absence above is
    // the absence of any timeout fact at all — not a fallback to one.
    assert_eq!(deadline.deadline_millis(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_usage_and_continuation_still_reach_response_start_timeout() {
    for (attempt, event) in [
        ("attempt-135-usage", usage(3, 1)),
        ("attempt-135-cont", continuation()),
    ] {
        let (audit, model) = Box::pin(run_first_timeout(
            attempt,
            vec![started(), event],
            timeout_policy(10, 20),
        ))
        .await;
        assert_eq!(model.requests().len(), 1);
        assert_eq!(timeout_failures(&audit).len(), 1);
        assert!(matches!(
            audit
                .event_history
                .iter()
                .find(|event| matches!(event, RuntimeEvent::ModelRequestFailed { .. })),
            Some(RuntimeEvent::ModelRequestFailed { error, .. })
                if error.kind == rustx::model::ModelErrorKind::Timeout
        ));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generation_and_liveness_progress_are_applied_by_the_primary_loop() {
    let (audit, model) = Box::pin(run_first_timeout(
        "attempt-135-usage-retained",
        vec![started(), text("partial"), usage(17, 5)],
        timeout_policy(100, 10),
    ))
    .await;
    assert_eq!(model.requests().len(), 1);
    let failures = timeout_failures(&audit);
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].1.input_tokens, Some(17));
    assert_eq!(failures[0].1.output_tokens, Some(5));
    assert_eq!(failures[0].1.total_tokens, Some(22));

    let snapshot = serde_json::to_value(audit.snapshot_history()[0].clone())
        .expect("request snapshot serializes");
    assert!(snapshot.get("modelTimeoutPolicy").is_none());
    assert!(snapshot.get("responseStartTimeout").is_none());
    assert!(snapshot.get("streamIdleTimeout").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_adapter_terminal_after_timeout_cannot_create_a_second_outcome() {
    let (release, release_rx) = model_release();
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::ParkUntilReleased(release_rx),
        FakeStep::Emit(completed()),
    ]]);
    let cancellation =
        AgentCancellation::new(rustx::runtime::types::CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let clock = Arc::new(ManualMonotonicClock::new());
    let (event_pause, mut reached, event_release) =
        crate::agent::execution::test_sync::ModelStreamItemPause::install();
    let mut execution = make_execution(
        "attempt-135-late-terminal",
        &model,
        &cancellation,
        &tool_runtime,
        timeout_policy(10, 20),
        clock.clone(),
    )
    .await;
    execution.install_model_stream_item_pause(event_pause);
    let controller_clock = clock.clone();
    let controller_cancellation = cancellation.clone();
    let mut exited = model.streams_exited();
    let controller = tokio::spawn(async move {
        reached
            .wait_for(|observed| *observed >= 1)
            .await
            .expect("Started is processed");
        event_release.send(()).expect("release Started pause");
        controller_clock.advance(10);
        exited
            .wait_for(|count| *count >= 1)
            .await
            .expect("timed-out stream exits before late release");
        // This is the adapter's late completion opportunity. The primary
        // loop must have dropped the stream, so this cannot become another
        // provider outcome for the same RequestId.
        let _ = release.send_replace(true);
        controller_cancellation.cancel();
    });
    execution.observe(&publication);
    let audit = tokio::time::timeout(Duration::from_secs(2), async {
        common::durable_agent_result_with_publication(
            execution.run().await,
            tool_runtime.durable_store().as_ref(),
            &publication,
        )
    })
    .await
    .expect("late-terminal timeout test must settle");
    controller
        .await
        .expect("late-terminal controller completes");
    assert_eq!(model.requests().len(), 1);
    assert_eq!(model.emitted_count(), 1);
    assert_eq!(timeout_failures(&audit).len(), 1);
}

/// An observer sequence makes the simultaneous publication/timeout cut
/// visible: the committed-for-release frame must be observed before P.
#[derive(Default)]
struct OrderingObserver {
    order: Mutex<Vec<&'static str>>,
}

impl OrderingObserver {
    fn order(&self) -> Vec<&'static str> {
        self.order.lock().expect("ordering observer lock").clone()
    }
}

impl AgentExecutionObserver for OrderingObserver {
    fn observe_event(
        &self,
        _attempt_id: &AttemptId,
        event: &RuntimeEvent,
        _journal_sequence: u64,
        _tool_occurrence: Option<&rustx::events::types::ToolObservationOccurrence>,
        _receipt: Option<&rustx::durable::observation::NativeObservationBatch>,
    ) {
        if matches!(event, RuntimeEvent::ModelRequestFailed { .. }) {
            self.order
                .lock()
                .expect("ordering observer lock")
                .push("failed");
        }
    }

    fn observe_committed(
        &self,
        _attempt_id: &AttemptId,
        _block: &MessageBlock,
        _receipt: &rustx::durable::TranscriptCommitReceipt,
    ) {
    }

    fn observe_status(
        &self,
        _observation: &rustx::agent::AgentStatusObservation,
        _source: Option<&rustx::durable::StatusObservationSource>,
    ) {
    }

    fn observe_publication_opened(
        &self,
        _attempt_id: &AttemptId,
        _start: &rustx::publication::PublicationStreamStart,
    ) {
    }

    fn observe_publication(
        &self,
        _attempt_id: &AttemptId,
        _frame: &rustx::publication::PublicationFrame,
        _receipt: &rustx::publication::PublicationFrameReceipt,
    ) {
        self.order
            .lock()
            .expect("ordering observer lock")
            .push("frame");
    }

    fn observe_publication_settled(
        &self,
        _attempt_id: &AttemptId,
        _audit: &rustx::publication::PublicationAudit,
        _receipt: &rustx::durable::PublicationAuditReceipt,
    ) {
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publication_flush_wins_before_timeout_at_the_same_cut_and_does_not_reset_idle() {
    let (_release, release_rx) = model_release();
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text("partial")),
        FakeStep::ParkUntilReleased(release_rx),
    ]]);
    let cancellation =
        AgentCancellation::new(rustx::runtime::types::CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let clock = Arc::new(ManualMonotonicClock::new());
    let (event_pause, mut reached, event_release) =
        crate::agent::execution::test_sync::ModelStreamItemPause::install();
    let (arbitration_pause, mut arbitration_reached, arbitration_release) =
        crate::agent::execution::test_sync::ModelArbitrationPause::install(2);
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let mut execution = AgentExecution::new(
        request("attempt-135-publication", &model),
        capability.into_lease(),
        &cancellation,
        crate::agent::execution::AgentExecutionRuntimePolicy {
            asynchronous: None,
            workspace_changes: None,
            subagent_context: None,
            workflow_output: None,
            model_timeout_policy: timeout_policy(100, 5),
            tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
            monotonic_clock: Arc::clone(&clock) as Arc<dyn MonotonicClock>,
            last_permission_reminder_mode: None,
            permission_task_message: None,
            recovered_permission_task_message: None,
            approval_mode: rustx::runtime::ApprovalMode::FullAccess,
        },
        runtime(),
        &tool_runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_publication_policy(
        rustx::publication::CoalescePolicy {
            max_bytes: 1_000,
            max_latency_millis: 5,
        },
        clock.clone() as Arc<dyn MonotonicClock>,
    );
    execution.install_model_timeout_policy(timeout_policy(100, 5));
    execution.install_model_stream_item_pause(event_pause);
    execution.install_model_arbitration_pause(arbitration_pause);
    let observer = OrderingObserver::default();
    let controller_clock = clock.clone();
    let controller_cancellation = cancellation.clone();
    let mut exited = model.streams_exited();
    let controller = tokio::spawn(async move {
        for count in 1..=2 {
            reached
                .wait_for(|observed| *observed >= count)
                .await
                .expect("model stream item pause remains open");
            event_release
                .send(())
                .expect("release model stream item pause");
        }
        arbitration_reached
            .wait_for(|entered| *entered)
            .await
            .expect("publication arbitration pause remains open");
        // Text is fully published into the coalescer before this release.
        // Both its oldest-payload deadline and stream-idle deadline are now
        // ready at the same manual-clock cut.
        controller_clock.advance(5);
        arbitration_release
            .send(())
            .expect("release publication arbitration pause");
        exited
            .wait_for(|count| *count >= 1)
            .await
            .expect("timed-out stream exits");
        controller_cancellation.cancel();
    });
    let audit = tokio::time::timeout(Duration::from_secs(2), async {
        execution.observe(&observer);
        common::durable_agent_result(execution.run().await, tool_runtime.durable_store().as_ref())
    })
    .await
    .expect("publication timeout must settle");
    controller.await.expect("publication controller completes");
    assert_eq!(observer.order(), vec!["frame", "failed"]);
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ModelRequestFailed { .. }))
            .count(),
        1
    );
    assert!(audit.event_history.iter().any(|event| matches!(
        event,
        RuntimeEvent::ModelRequestFailed { error, .. }
            if error.kind == rustx::model::ModelErrorKind::Timeout
    )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_progress_wins_when_ready_with_response_timeout() {
    let (provider_release, provider_release_rx) = model_release();
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::ParkUntilReleased(provider_release_rx),
        FakeStep::Progress(rustx::model::ModelStreamProgress::Generation),
        FakeStep::Emit(completed()),
    ]]);
    let cancellation =
        AgentCancellation::new(rustx::runtime::types::CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let clock = Arc::new(ManualMonotonicClock::new());
    let (event_pause, mut reached, event_release) =
        crate::agent::execution::test_sync::ModelStreamItemPause::install();
    let (arbitration_pause, mut arbitration_reached, arbitration_release) =
        crate::agent::execution::test_sync::ModelArbitrationPause::install(1);
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let mut execution = AgentExecution::new(
        request("attempt-135-provider-cut", &model),
        capability.into_lease(),
        &cancellation,
        crate::agent::execution::AgentExecutionRuntimePolicy {
            asynchronous: None,
            workspace_changes: None,
            subagent_context: None,
            workflow_output: None,
            model_timeout_policy: timeout_policy(10, 100),
            tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
            monotonic_clock: Arc::clone(&clock) as Arc<dyn MonotonicClock>,
            last_permission_reminder_mode: None,
            permission_task_message: None,
            recovered_permission_task_message: None,
            approval_mode: rustx::runtime::ApprovalMode::FullAccess,
        },
        runtime(),
        &tool_runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_publication_policy(
        rustx::publication::CoalescePolicy::default(),
        clock.clone() as Arc<dyn MonotonicClock>,
    );
    execution.install_model_timeout_policy(timeout_policy(10, 100));
    execution.install_model_stream_item_pause(event_pause);
    execution.install_model_arbitration_pause(arbitration_pause);
    let controller = tokio::spawn(async move {
        reached
            .wait_for(|observed| *observed >= 1)
            .await
            .expect("Started is processed");
        event_release.send(()).expect("release Started pause");
        arbitration_reached
            .wait_for(|entered| *entered)
            .await
            .expect("provider arbitration pause remains open");
        // These operations happen without an await between them. The
        // provider release and response-start wake become ready before the
        // biased arbitration is released and polled.
        provider_release
            .send(true)
            .expect("release provider progress");
        clock.advance(10);
        arbitration_release
            .send(())
            .expect("release provider arbitration pause");
        reached
            .wait_for(|observed| *observed >= 2)
            .await
            .expect("generation event wins and is processed");
        event_release.send(()).expect("release generation pause");
        reached
            .wait_for(|observed| *observed >= 3)
            .await
            .expect("completed event is processed");
        event_release.send(()).expect("release completed pause");
    });
    let observer = common::RecordingPublicationObserver::default();
    execution.observe(&observer);
    let audit = tokio::time::timeout(Duration::from_secs(2), async {
        common::durable_agent_result(execution.run().await, tool_runtime.durable_store().as_ref())
    })
    .await
    .expect("provider-cut test must settle");
    controller.await.expect("provider-cut controller completes");
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));
    assert_eq!(model.requests().len(), 1);
    assert!(
        !audit
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestFailed { .. }))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_wins_same_cut_and_retains_cancellation_provenance() {
    let (_release, release_rx) = model_release();
    let model = fake_model(vec![vec![
        FakeStep::Emit(started()),
        FakeStep::ParkUntilReleased(release_rx),
    ]]);
    let cancellation =
        AgentCancellation::new(rustx::runtime::types::CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let clock = Arc::new(ManualMonotonicClock::new());
    let (event_pause, mut reached, event_release) =
        crate::agent::execution::test_sync::ModelStreamItemPause::install();
    let (arbitration_pause, mut arbitration_reached, arbitration_release) =
        crate::agent::execution::test_sync::ModelArbitrationPause::install(1);
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let mut execution = AgentExecution::new(
        request("attempt-135-cancellation-cut", &model),
        capability.into_lease(),
        &cancellation,
        crate::agent::execution::AgentExecutionRuntimePolicy {
            asynchronous: None,
            workspace_changes: None,
            subagent_context: None,
            workflow_output: None,
            model_timeout_policy: timeout_policy(10, 20),
            tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
            monotonic_clock: Arc::clone(&clock) as Arc<dyn MonotonicClock>,
            last_permission_reminder_mode: None,
            permission_task_message: None,
            recovered_permission_task_message: None,
            approval_mode: rustx::runtime::ApprovalMode::FullAccess,
        },
        runtime(),
        &tool_runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_publication_policy(
        rustx::publication::CoalescePolicy::default(),
        clock.clone() as Arc<dyn MonotonicClock>,
    );
    execution.install_model_timeout_policy(timeout_policy(10, 20));
    execution.install_model_stream_item_pause(event_pause);
    execution.install_model_arbitration_pause(arbitration_pause);
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        reached
            .wait_for(|observed| *observed >= 1)
            .await
            .expect("Started is processed");
        event_release.send(()).expect("release Started pause");
        arbitration_reached
            .wait_for(|entered| *entered)
            .await
            .expect("cancellation arbitration pause remains open");
        // Both cancellation and the response-start deadline are ready before
        // the biased arbitration is released and polled.
        clock.advance(10);
        controller_cancellation.cancel();
        arbitration_release
            .send(())
            .expect("release cancellation arbitration pause");
    });
    let observer = common::RecordingPublicationObserver::default();
    execution.observe(&observer);
    let audit = tokio::time::timeout(Duration::from_secs(2), async {
        common::durable_agent_result(execution.run().await, tool_runtime.durable_store().as_ref())
    })
    .await
    .expect("cancellation-cut test must settle");
    controller.await.expect("cancellation controller completes");
    assert!(cancellation.is_cancelled());
    assert!(matches!(audit.outcome, AttemptOutcome::Cancelled { .. }));
    assert!(
        !audit
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestFailed { .. }))
    );
    assert!(
        !audit
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRetryScheduled { .. }))
    );
}

// Exact attempt cardinality belongs here: manual clock advances follow
// loop-owned stream/backoff frontiers. A real HTTP fixture's recorded bodies
// cannot count retries when client deadlines may interrupt body transfer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_runtime_timeouts_use_the_bounded_generic_retry_budget_without_cancellation() {
    use crate::agent::execution::test_sync::RetryBackoffPause;

    let mut releases = Vec::new();
    let mut scripts = Vec::new();
    for _ in 0..4 {
        let (release, release_rx) = model_release();
        releases.push(release);
        scripts.push(vec![
            FakeStep::Emit(started()),
            FakeStep::ParkUntilReleased(release_rx),
        ]);
    }
    let model = fake_model(scripts);
    let cancellation =
        AgentCancellation::new(rustx::runtime::types::CancellationReason::UserRequested);
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let publication = common::RecordingPublicationObserver::default();
    let clock = Arc::new(ManualMonotonicClock::new());
    let (pause, mut retry_reached, retry_release) = RetryBackoffPause::install();
    let (event_pause, mut event_reached, event_release) =
        crate::agent::execution::test_sync::ModelStreamItemPause::install();
    let mut execution = make_execution(
        "attempt-135-budget",
        &model,
        &cancellation,
        &tool_runtime,
        timeout_policy(10, 20),
        clock.clone(),
    )
    .await;
    execution.install_retry_backoff_pause(pause);
    execution.install_model_stream_item_pause(event_pause);
    let controller_clock = clock.clone();
    let mut exited = model.streams_exited();
    let controller = tokio::spawn(async move {
        for request_number in 1..=4_u64 {
            // ModelStreamItemPause is after the primary loop has observed Started
            // and applied its deadline state. The fake provider's emitted
            // counter is intentionally not used as a consumption frontier.
            event_reached
                .wait_for(|count| {
                    *count
                        >= u32::try_from(request_number).expect("test request number fits in u32")
                })
                .await
                .expect("request Started is processed");
            event_release.send(()).expect("release request Started");
            controller_clock.advance(10);
            exited
                .wait_for(|count| *count >= request_number)
                .await
                .expect("timed-out request stream exits");
            if request_number < 4 {
                retry_reached
                    .wait_for(|count| {
                        *count
                            >= u32::try_from(request_number)
                                .expect("test request number fits in u32")
                    })
                    .await
                    .expect("retry backoff remains observable");
                retry_release.send(()).expect("release retry backoff");
                controller_clock.advance(2_000 * (1_u64 << (request_number - 1)));
            }
        }
        drop(releases);
    });
    execution.observe(&publication);
    let audit = tokio::time::timeout(Duration::from_secs(2), async {
        common::durable_agent_result_with_publication(
            execution.run().await,
            tool_runtime.durable_store().as_ref(),
            &publication,
        )
    })
    .await
    .expect("bounded timeout retries must settle");
    controller.await.expect("retry controller completes");
    assert!(
        !cancellation.is_cancelled(),
        "timeouts must not use AgentCancellation"
    );
    assert_eq!(model.requests().len(), 4);
    assert_eq!(timeout_failures(&audit).len(), 4);
    for event in &audit.event_history {
        if let RuntimeEvent::ModelRequestFailed { error, .. } = event {
            assert_eq!(error.kind, rustx::model::ModelErrorKind::Timeout);
            assert_eq!(
                error.timeout_phase,
                Some(rustx::model::ModelTimeoutPhase::ResponseStart)
            );
            assert_eq!(
                error.retry_disposition,
                rustx::model::ModelRetryDisposition::Transient
            );
        }
    }
    let retries: Vec<_> = audit
        .event_history
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ModelRetryScheduled { retry_number, .. } => Some(*retry_number),
            _ => None,
        })
        .collect();
    assert_eq!(retries, vec![1, 2, 3]);
    assert!(matches!(
        audit.outcome,
        AttemptOutcome::Failed {
            error: AttemptFailure::Model { ref error }
        } if error.kind == rustx::model::ModelErrorKind::Timeout
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_backed_summarizer_uses_the_same_deadlines_across_bounded_auxiliary_retries() {
    for (partial, expected) in [
        (false, "response-start deadline"),
        (true, "stream-idle deadline"),
    ] {
        let mut releases = Vec::new();
        let scripts = (0..3)
            .map(|_| {
                let (release, release_rx) = model_release();
                releases.push(release);
                let mut script = vec![FakeStep::Emit(started())];
                if partial {
                    script.push(FakeStep::Emit(text("partial")));
                }
                script.push(FakeStep::ParkUntilReleased(release_rx));
                script
            })
            .collect();
        let model = fake_model(scripts);
        let invocation = summary_invocation(&model);
        let clock = Arc::new(ManualMonotonicClock::new());
        let summarizer = ModelBackedSummarizer::new(
            invocation,
            timeout_policy(10, 10),
            clock.clone() as Arc<dyn MonotonicClock>,
        );
        let mut parked = model.parked();
        let mut opened = model.streams_started();
        let mut exited = model.streams_exited();
        let advance_clock = clock.clone();
        let controller = tokio::spawn(async move {
            for (ordinal, release) in releases.into_iter().enumerate() {
                let count = u64::try_from(ordinal + 1).unwrap();
                opened
                    .wait_for(|opened| *opened >= count)
                    .await
                    .expect("retry opens a fresh summary stream");
                // Stream entry resets parked before publishing its count.
                // The next true proves all prior items reached the fold.
                parked
                    .wait_for(|is_parked| *is_parked)
                    .await
                    .expect("summary provider park remains observable");
                advance_clock.advance(20);
                exited
                    .wait_for(|exited| *exited >= count)
                    .await
                    .expect("timed-out summary stream exits");
                drop(release);
                if ordinal < 2 {
                    advance_clock.advance(2_000 << ordinal);
                }
            }
        });
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            summarizer.summarize(
                SummaryRequest {
                    retired: (vec![user("retired", "old")])
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                    ..Default::default()
                },
                rustx::runtime::CancellationSignal::new(),
            ),
        )
        .await
        .expect("summary timeout must be deterministic")
        .expect_err("summary must fail on timeout");
        controller.await.expect("summary controller completes");
        assert_eq!(
            error.kind,
            rustx::context::ContextErrorKind::AuxiliaryDeadlineExceeded
        );
        assert!(error.message.contains(expected));
        assert_eq!(model.requests().len(), 3, "auxiliary retries are bounded");
    }
}

/// The model-backed summarizer is a shared consumer of the model plane, so
/// it carries the same generation-safety guard as the primary path — and maps
/// the result through its own summary-failure boundary rather than entering
/// execution retry. Unlike transient deadlines, generation rejection never retries.
///
/// A degenerate or truncated summary is the dangerous case: compaction
/// *replaces* retired history, so committing a repetition loop or a sentence
/// that stops mid-word would destroy the conversation it was meant to
/// preserve.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_backed_summarizer_discards_a_degenerate_or_truncated_summary() {
    let mut degenerate = vec![FakeStep::Emit(started())];
    for _ in 0..200 {
        degenerate.push(FakeStep::Emit(text("SUMMARYLOOP ")));
    }
    degenerate.push(FakeStep::Emit(completed()));
    let truncated = vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text("## Goal\n\nthe summary stops mid-")),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Length,
            usage: None,
        }),
    ];

    for (script, expected_kind, expected) in [
        (
            degenerate,
            rustx::context::ContextErrorKind::SummaryFailed,
            "degenerated",
        ),
        (
            truncated,
            rustx::context::ContextErrorKind::SummaryOutputExhausted,
            "total output was exhausted",
        ),
    ] {
        let model = fake_model(vec![script]);
        let summarizer = ModelBackedSummarizer::new(
            summary_invocation(&model),
            timeout_policy(1_000, 1_000),
            Arc::new(ManualMonotonicClock::new()) as Arc<dyn MonotonicClock>,
        );
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            summarizer.summarize(
                SummaryRequest {
                    retired: (vec![user("retired", "old")])
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                    ..Default::default()
                },
                rustx::runtime::CancellationSignal::new(),
            ),
        )
        .await
        .expect("the summary must settle without wall-clock waiting")
        .expect_err("a discarded summary generation is a compaction failure");
        assert_eq!(error.kind, expected_kind);
        assert!(
            error.message.contains(expected),
            "unexpected summary failure: {}",
            error.message
        );
        assert_eq!(model.requests().len(), 1, "summarizer has no generic retry");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_composition_shares_one_clock_between_primary_and_summarizer() {
    let policy = timeout_policy(10, 10);
    let clock = Arc::new(ManualMonotonicClock::new());
    let (summary_release, summary_release_rx) = model_release();
    let (primary_release, primary_release_rx) = model_release();
    let (_dir, runtime, model) = runtime_with_manual_clock(
        "conv_35c3f1ab-0dbc-72bb-9aec-9cef7db19762",
        vec![user("retired", &"old history ".repeat(512))],
        vec![
            vec![
                FakeStep::Emit(started()),
                FakeStep::ParkUntilReleased(summary_release_rx),
            ],
            vec![
                FakeStep::Emit(started()),
                FakeStep::ParkUntilReleased(primary_release_rx),
            ],
        ],
        policy,
        clock.clone(),
    )
    .await;
    runtime.activate();

    // Manual compaction is the real runtime/context admission path. The
    // parked next pull proves the summarizer consumed Started before the
    // single runtime-owned clock is advanced.
    let summary_runtime = runtime.clone();
    let summary_task =
        tokio::spawn(async move { summary_runtime.compact_context(None, None).await });
    let mut parked = model.parked();
    tokio::time::timeout(
        Duration::from_secs(2),
        parked.wait_for(|is_parked| *is_parked),
    )
    .await
    .expect("summary provider reaches its parked next pull")
    .expect("summary parked watch remains open");
    clock.advance(10);
    let mut summary_exited = model.streams_exited();
    tokio::time::timeout(
        Duration::from_secs(2),
        summary_exited.wait_for(|count| *count >= 1),
    )
    .await
    .expect("the shared clock drives the summary request deadline")
    .expect("summary stream-exit watch remains open");
    // The request timeout permits a bounded retry. Expire the original
    // auxiliary owner deadline while it settles/backoffs, using the same
    // clock; this must not consume the following primary fixture stream.
    clock.advance(rustx::context::compaction_budget::COMPACTION_MAX_DEADLINE_MILLIS);
    let summary_error = tokio::time::timeout(Duration::from_secs(2), summary_task)
        .await
        .expect("summary deadline must settle")
        .expect("summary task joins")
        .expect_err("summary must time out");
    assert!(matches!(
        summary_error,
        rustx::runtime::conversation_runtime::ManualCompactionError::Context(error)
            if error.kind == rustx::context::ContextErrorKind::AuxiliaryDeadlineExceeded
    ));
    drop(summary_release);

    // The same runtime now admits a normal primary attempt. FakeModel resets
    // its parked watch when this second stream is opened, so this is the
    // primary provider's parked next pull rather than the summary's stale
    // parked state.
    runtime
        .submit_inbound(text_content("run the primary turn"))
        .await
        .expect("primary inbound accepted");
    // The stream-open count proves the second adapter invocation has opened,
    // which also means the stale summary `parked` value was reset. The next
    // `true` is therefore the primary provider's parked next pull.
    let mut streams_started = model.streams_started();
    tokio::time::timeout(
        Duration::from_secs(2),
        streams_started.wait_for(|count| *count >= 2),
    )
    .await
    .expect("primary provider invocation opens")
    .expect("stream-start watch remains open");
    tokio::time::timeout(
        Duration::from_secs(2),
        parked.wait_for(|is_parked| *is_parked),
    )
    .await
    .expect("primary provider reaches its parked next pull")
    .expect("primary parked watch remains open");
    clock.advance(10);
    let mut exited = model.streams_exited();
    tokio::time::timeout(Duration::from_secs(2), exited.wait_for(|count| *count >= 2))
        .await
        .expect("the shared clock drives the primary deadline")
        .expect("stream-exit watch remains open");
    drop(primary_release);

    // The primary timeout is transient under Issue #134. Shutdown cancels
    // the admitted attempt during its ordinary retry backoff so this test
    // observes the first timeout without introducing a second clock.
    tokio::time::timeout(Duration::from_secs(2), runtime.shutdown())
        .await
        .expect("primary shutdown must settle")
        .expect("runtime shutdown");
    let events = runtime
        .tool_runtime()
        .durable_store()
        .read_events(None, 256)
        .expect("runtime event journal")
        .events;
    assert_eq!(model.requests().len(), 2, "summary plus primary only");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event.event,
                RuntimeEvent::ModelRequestFailed {
                    owner: rustx::model::ModelRequestOwner::Agent { .. },
                    ref error, ..
                } if error.kind == rustx::model::ModelErrorKind::Timeout
            ))
            .count(),
        1,
        "runtime admission's primary branch records one timeout outcome"
    );
}

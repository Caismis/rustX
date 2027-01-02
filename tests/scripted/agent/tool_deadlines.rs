use super::super::{common, support};

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;

use rustx::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId, ToolCallId};
use rustx_events::types::{AttemptOutcome, RuntimeEvent};
use rustx_model::event::ModelEvent;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    ContentBlockIndex, MessageBlock, ToolMessageBlock, UserContentBlock, UserMessageBlock,
    UserSource,
};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::monotonic::{ManualMonotonicClock, MonotonicClock};
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::deadline::{
    ToolCancellationCause, ToolDeadlineKind, ToolExecutionDeadlinePolicy, ToolSettlementCertainty,
};
use rustx_transcript::tools::types::{
    ToolCancellationPhase, ToolExecutionPolicy, ToolExecutionResult, ToolExecutionStatus,
    ToolInvocation, ToolProgress,
};
use support::fake::{
    FakeModel, FakeStep, FakeTool, ScriptedCall, await_started, fake_model, success_result,
    tool_call_events,
};
use tokio::sync::watch;
use {
    rustx::agent::{AgentExecution, AgentExecutionRequest},
    rustx_host::cancellation::AgentCancellation,
};
use {
    rustx::tools::executor::{ToolExecutionContext, ToolExecutor, ToolRegistry},
    rustx_host::tools::{ToolExecutionHandle, ToolSettlement},
};

const CONVERSATION: &str = "conv_e3e186f5-725f-77bf-bd58-e3706c883e2b";
const GUARD: Duration = Duration::from_secs(5);

fn request(model: &Arc<FakeModel>) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-204"),
        conversation_id: ConversationId::new(CONVERSATION),
        attempt_id: AttemptId::new("attempt-204"),
        conversation: rustx_session::working_set::WorkingSet::from_messages(vec![
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("msg-user-204"),
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "Run the tool".to_owned(),
                })],
                source: UserSource::Human,
                kind: rustx_transcript::message::types::InboundKind::Message,
                timestamp: None,
            }),
        ])
        .expect("valid fixture conversation"),
        initial_turn_trigger: rustx::runtime::inbound::InitialTurnTrigger::Continuation,
        model: support::attempt_model(model.clone(), "fake-model"),
    }
}

fn context_runtime(
    model: &Arc<FakeModel>,
    clock: Arc<dyn MonotonicClock>,
) -> rustx::context::ContextRuntime {
    let snapshot = support::attempt_model(model.clone(), "fake-model");
    rustx::context::ContextRuntime::for_attempt(
        Arc::new(rustx_host::tokens::DefaultTokenEstimator),
        Some(rustx::context::AgentStatusEngine::default()),
        &snapshot,
        rustx_model::deadline::ModelTimeoutPolicy::default(),
        clock,
    )
    .expect("valid context runtime")
}

fn execution_policy(
    tool_deadline_policy: ToolExecutionDeadlinePolicy,
    clock: Arc<dyn MonotonicClock>,
) -> crate::agent::execution::AgentExecutionRuntimePolicy {
    crate::agent::execution::AgentExecutionRuntimePolicy {
        asynchronous: None,
        workspace_changes: None,
        model_timeout_policy: rustx_model::deadline::ModelTimeoutPolicy::default(),
        tool_deadline_policy,
        monotonic_clock: clock as Arc<dyn MonotonicClock>,
        subagent_context: None,
        role: crate::runtime::ConversationRole::Root,
        last_permission_reminder_mode: None,
        permission_task_message: None,
        approval_mode:
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
    }
}

fn deadline_policy(hard_ms: u64, idle_ms: Option<u64>) -> ToolExecutionDeadlinePolicy {
    ToolExecutionDeadlinePolicy::new(
        Duration::from_millis(hard_ms),
        idle_ms.map(Duration::from_millis),
    )
}

fn call(id: &'static str, tool_id: &'static str, name: &'static str) -> ScriptedCall {
    ScriptedCall {
        id,
        tool_id,
        name,
        arguments: serde_json::json!({}),
    }
}

fn tool_turn_then_stop(calls: &[ScriptedCall]) -> Vec<Vec<FakeStep>> {
    let mut first = vec![FakeStep::Emit(ModelEvent::Started)];
    for (index, scripted) in calls.iter().enumerate() {
        for event in tool_call_events(
            u32::try_from(index).expect("the scripted batch is small"),
            scripted,
        ) {
            first.push(FakeStep::Emit(event));
        }
    }
    first.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    vec![
        first,
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "done".to_owned(),
            }),
            FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ],
    ]
}

#[derive(Clone, Copy)]
enum ProbeCancelSettlement {
    Cancelled,
    OutcomeUnknown,
    Completed,
}

#[tokio::test]
async fn native_agent_cancellation_preserves_attempt_provenance() {
    let model = fake_model(tool_turn_then_stop(&[call(
        "call-user",
        "tool-user",
        "user",
    )]));
    let mut tools = ToolRegistry::new();
    let probe = register_probe(
        &mut tools,
        "user",
        "tool-user",
        success_result("not reached"),
        &[],
        ProbeCancelSettlement::Cancelled,
        true,
    );
    let mut started = probe.started;
    let mut observed = probe.cancel_observed;
    let settle = probe.settle_gate.unwrap();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let owner = cancellation.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "user tool").await;
        assert!(owner.request_cancel(CancellationReason::UserRequested));
        observed.wait_for(|seen| *seen).await.unwrap();
        settle.send_replace(true);
    });
    let audit = run(
        &model,
        tools,
        deadline_policy(20_000, None),
        Arc::new(ManualMonotonicClock::new()),
        &cancellation,
    )
    .await;
    controller.await.unwrap();
    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1);
    assert!(matches!(
        messages[0].result.status,
        ToolExecutionStatus::Cancelled {
            reason: CancellationReason::UserRequested,
            ..
        }
    ));
    let causes = audit
        .event_history
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ToolExecutionCancellationRequested { cause, .. } => Some(*cause),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        causes,
        vec![ToolCancellationCause::Attempt(
            CancellationReason::UserRequested
        )]
    );
}

struct DeadlineProbeTool {
    result: ToolExecutionResult,
    phase_messages: Vec<String>,
    gates: Vec<watch::Sender<bool>>,
    on_cancel: ProbeCancelSettlement,
    settle_gate: Option<watch::Sender<bool>>,
    started: watch::Sender<bool>,
    reported: watch::Sender<u32>,
    cancel_observed: watch::Sender<bool>,
}

struct ProbeHandles {
    started: watch::Receiver<bool>,
    reported: watch::Receiver<u32>,
    cancel_observed: watch::Receiver<bool>,
    gates: Vec<watch::Sender<bool>>,
    settle_gate: Option<watch::Sender<bool>>,
}

impl DeadlineProbeTool {
    fn cancel_settlement(&self) -> ToolExecutionResult {
        self.cancel_observed.send_replace(true);
        match self.on_cancel {
            ProbeCancelSettlement::Cancelled => ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Cancelled {
                    reason: CancellationReason::UserRequested,
                    phase: ToolCancellationPhase::DuringExecution,
                },
                content: Vec::new(),
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            },
            ProbeCancelSettlement::OutcomeUnknown => ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::OutcomeUnknown {
                    detail: "request crossed the external-effect frontier; remote termination \
                             could not be confirmed"
                        .to_owned(),
                },
                content: Vec::new(),
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            },
            ProbeCancelSettlement::Completed => self.result.clone(),
        }
    }
}

impl ToolExecutor for DeadlineProbeTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                self.started.send_replace(true);
                let mut cancelled = None;
                for (index, gate) in self.gates.iter().enumerate() {
                    let mut released = gate.subscribe();
                    tokio::select! {
                        biased;
                        () = context.cancellation.cancelled() => {
                            cancelled = Some(self.cancel_settlement());
                            break;
                        }
                        ok = released.wait_for(|is_released| *is_released) => {
                            ok.expect("probe release gate stays open");
                            if let Some(message) = self.phase_messages.get(index) {
                                context.progress.report(ToolProgress {
                                    message: Some(message.clone()),
                                    completed: None,
                                    total: None,
                                });
                                self.reported.send_modify(|count| *count += 1);
                            }
                        }
                    }
                }
                let outcome = cancelled.unwrap_or_else(|| self.result.clone());
                if let Some(settle_gate) = &self.settle_gate {
                    let mut released = settle_gate.subscribe();
                    released
                        .wait_for(|is_released| *is_released)
                        .await
                        .expect("probe settle gate stays open");
                }
                outcome
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::Meaningful
    }
}

struct UncooperativeTool {
    result: ToolExecutionResult,
    release: watch::Sender<bool>,
    started: watch::Sender<bool>,
    cancel_observed: watch::Sender<bool>,
    operation_dropped: Arc<AtomicBool>,
}

struct OperationDropGuard(Arc<AtomicBool>);

impl Drop for OperationDropGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl UncooperativeTool {
    #[allow(clippy::type_complexity)]
    fn register(
        registry: &mut ToolRegistry,
        name: &str,
        tool_id: &str,
        result: ToolExecutionResult,
    ) -> (
        watch::Receiver<bool>,
        watch::Receiver<bool>,
        watch::Sender<bool>,
        Arc<AtomicBool>,
    ) {
        let operation_dropped = Arc::new(AtomicBool::new(false));
        let tool = Self {
            result,
            release: watch::Sender::new(false),
            started: watch::Sender::new(false),
            cancel_observed: watch::Sender::new(false),
            operation_dropped: operation_dropped.clone(),
        };
        let handles = (
            tool.started.subscribe(),
            tool.cancel_observed.subscribe(),
            tool.release.clone(),
            operation_dropped,
        );
        registry
            .register(
                common::tool_policies(name, tool_id, ToolExecutionPolicy::ForegroundOnly),
                Arc::new(tool),
            )
            .expect("uncooperative tool registration");
        handles
    }
}

impl ToolExecutor for UncooperativeTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        let drop_guard = OperationDropGuard(self.operation_dropped.clone());
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let _drop_guard = drop_guard;
                self.started.send_replace(true);
                let mut released = self.release.subscribe();
                tokio::select! {
                    biased;
                    () = context.cancellation.cancelled() => {
                        self.cancel_observed.send_replace(true);
                    }
                    ok = released.wait_for(|is_released| *is_released) => {
                        ok.expect("release gate stays open");
                        return self.result.clone();
                    }
                }
                std::future::pending::<()>().await;
                unreachable!("the uncooperative execution never settles")
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

#[allow(clippy::too_many_arguments)]
fn register_probe(
    registry: &mut ToolRegistry,
    name: &str,
    tool_id: &str,
    result: ToolExecutionResult,
    phase_messages: &[&str],
    on_cancel: ProbeCancelSettlement,
    with_settle_gate: bool,
) -> ProbeHandles {
    let gates: Vec<watch::Sender<bool>> = (0..=phase_messages.len())
        .map(|_| watch::channel(false).0)
        .collect();
    let settle_gate = with_settle_gate.then(|| watch::channel(false).0);
    let probe = DeadlineProbeTool {
        result,
        phase_messages: phase_messages
            .iter()
            .map(|message| (*message).to_owned())
            .collect(),
        gates: gates.clone(),
        on_cancel,
        settle_gate: settle_gate.clone(),
        started: watch::Sender::new(false),
        reported: watch::Sender::new(0),
        cancel_observed: watch::Sender::new(false),
    };
    let handles = ProbeHandles {
        started: probe.started.subscribe(),
        reported: probe.reported.subscribe(),
        cancel_observed: probe.cancel_observed.subscribe(),
        gates,
        settle_gate,
    };
    registry
        .register(
            common::tool_policies(name, tool_id, ToolExecutionPolicy::ForegroundOnly),
            Arc::new(probe),
        )
        .expect("probe tool registration");
    handles
}

struct DetachedSettlementTool {
    started: watch::Sender<bool>,
    cancel_observed: watch::Sender<bool>,
    confirm_gate: watch::Sender<bool>,
    completion_resolved: watch::Sender<bool>,
}

struct DetachedSettlementHandles {
    started: watch::Receiver<bool>,
    cancel_observed: watch::Receiver<bool>,
    confirm_gate: watch::Sender<bool>,
    completion_resolved: watch::Receiver<bool>,
}

impl DetachedSettlementTool {
    fn register(
        registry: &mut ToolRegistry,
        name: &str,
        tool_id: &str,
    ) -> DetachedSettlementHandles {
        let tool = Self {
            started: watch::Sender::new(false),
            cancel_observed: watch::Sender::new(false),
            confirm_gate: watch::Sender::new(false),
            completion_resolved: watch::Sender::new(false),
        };
        let handles = DetachedSettlementHandles {
            started: tool.started.subscribe(),
            cancel_observed: tool.cancel_observed.subscribe(),
            confirm_gate: tool.confirm_gate.clone(),
            completion_resolved: tool.completion_resolved.subscribe(),
        };
        registry
            .register(
                common::tool_policies(name, tool_id, ToolExecutionPolicy::ForegroundOnly),
                Arc::new(tool),
            )
            .expect("detached settlement tool registration");
        handles
    }
}

impl ToolExecutor for DetachedSettlementTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        self.started.send_replace(true);
        let completion_resolved = self.completion_resolved.clone();
        let completion: BoxFuture<'a, ToolExecutionResult> = Box::pin(async move {
            std::future::pending::<()>().await;
            completion_resolved.send_replace(true);
            unreachable!("the parked completion plane never resolves");
        });
        let cancel_observed = self.cancel_observed.clone();
        let confirm_gate = self.confirm_gate.clone();
        let settlement: BoxFuture<'a, ToolSettlement> = Box::pin(async move {
            context.cancellation.cancelled().await;
            cancel_observed.send_replace(true);
            let mut released = confirm_gate.subscribe();
            released
                .wait_for(|is_released| *is_released)
                .await
                .expect("confirm gate stays open");
            ToolSettlement::Confirmed(ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Cancelled {
                    reason: context.cancellation.reason(),
                    phase: ToolCancellationPhase::DuringExecution,
                },
                content: Vec::new(),
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            })
        });
        ToolExecutionHandle::new(completion, settlement)
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

struct RemoteFrontierTool {
    started: watch::Sender<bool>,
    frontier_crossed: watch::Sender<bool>,
    cancel_observed: watch::Sender<bool>,
    settle_gate: watch::Sender<bool>,
    completion_resolved: watch::Sender<bool>,
}

struct RemoteFrontierHandles {
    started: watch::Receiver<bool>,
    frontier_crossed: watch::Receiver<bool>,
    cancel_observed: watch::Receiver<bool>,
    settle_gate: watch::Sender<bool>,
    completion_resolved: watch::Receiver<bool>,
}

impl RemoteFrontierTool {
    fn register(registry: &mut ToolRegistry, name: &str, tool_id: &str) -> RemoteFrontierHandles {
        let tool = Self {
            started: watch::Sender::new(false),
            frontier_crossed: watch::Sender::new(false),
            cancel_observed: watch::Sender::new(false),
            settle_gate: watch::Sender::new(false),
            completion_resolved: watch::Sender::new(false),
        };
        let handles = RemoteFrontierHandles {
            started: tool.started.subscribe(),
            frontier_crossed: tool.frontier_crossed.subscribe(),
            cancel_observed: tool.cancel_observed.subscribe(),
            settle_gate: tool.settle_gate.clone(),
            completion_resolved: tool.completion_resolved.subscribe(),
        };
        registry
            .register(
                common::tool_policies(name, tool_id, ToolExecutionPolicy::ForegroundOnly),
                Arc::new(tool),
            )
            .expect("remote frontier tool registration");
        handles
    }
}

impl ToolExecutor for RemoteFrontierTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        self.started.send_replace(true);
        self.frontier_crossed.send_replace(true);
        let completion_resolved = self.completion_resolved.clone();
        let completion: BoxFuture<'a, ToolExecutionResult> = Box::pin(async move {
            std::future::pending::<()>().await;
            completion_resolved.send_replace(true);
            unreachable!("the parked completion plane never resolves");
        });
        let cancel_observed = self.cancel_observed.clone();
        let settle_gate = self.settle_gate.clone();
        let settlement: BoxFuture<'a, ToolSettlement> = Box::pin(async move {
            context.cancellation.cancelled().await;
            cancel_observed.send_replace(true);
            let mut released = settle_gate.subscribe();
            released
                .wait_for(|is_released| *is_released)
                .await
                .expect("settle gate stays open");
            ToolSettlement::Unconfirmed {
                detail: "the dispatched operation crossed the external-effect frontier; remote \
                         terminality cannot be proven"
                    .to_owned(),
            }
        });
        ToolExecutionHandle::new(completion, settlement)
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

async fn run(
    model: &Arc<FakeModel>,
    tools: ToolRegistry,
    policy: ToolExecutionDeadlinePolicy,
    clock: Arc<dyn MonotonicClock>,
    cancellation: &AgentCancellation,
) -> common::DurableExecutionAudit {
    let tool_runtime = common::tool_runtime(CONVERSATION);
    let store = tool_runtime.durable_store();
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let execution = AgentExecution::new(
        request(model),
        capability.into_lease(),
        cancellation,
        execution_policy(policy, clock.clone()),
        context_runtime(model, clock.clone()),
        &tool_runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime");
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(GUARD, execution.run()).await;
    if result.is_err() {
        eprintln!(
            "Issue #204 execution timeout: elapsed_us={} clock_ms={} model_requests={} model_streams_exited={} attempt_cancelled={}",
            started.elapsed().as_micros(),
            clock.now_millis(),
            *model.streams_started().borrow(),
            model.streams_exited_count(),
            cancellation.is_cancelled(),
        );
        diagnose_deadline_journal(store.as_ref());
    }
    let result = result.expect("Issue #204 execution must settle without wall-clock waiting");
    common::durable_agent_result(result, store.as_ref())
}

fn diagnose_deadline_journal(store: &rustx_session::Session) {
    let frontier = store.presentation_frontier();
    let tail = frontier.as_ref().ok().map(|through| {
        store
            .read_events(Some(through.saturating_sub(1)), 1)
            .map(|page| {
                page.events.first().map(|envelope| {
                    let kind = match &envelope.event {
                        RuntimeEvent::ToolExecutionStarted { .. } => "tool_started",
                        RuntimeEvent::ToolExecutionDeadlineFired { .. } => "tool_deadline",
                        RuntimeEvent::ToolExecutionCancellationRequested { .. } => {
                            "tool_cancel_requested"
                        }
                        RuntimeEvent::ToolExecutionSettlementObserved { .. } => "tool_settled",
                        RuntimeEvent::ToolExecutionSettlementControlFailed { .. } => {
                            "tool_settlement_failed"
                        }
                        RuntimeEvent::ToolExecutionCompleted { .. } => "tool_completed",
                        RuntimeEvent::ToolMessageCommitted { .. } => "canonical_tool",
                        RuntimeEvent::TurnStarted => "turn_started",
                        RuntimeEvent::ModelRequestStarted { .. } => "request_started",
                        RuntimeEvent::ModelRequestCompleted { .. } => "request_completed",
                        RuntimeEvent::ModelRequestFailed { .. } => "request_failed",
                        RuntimeEvent::AssistantMessageCommitted { .. } => "canonical_assistant",
                        RuntimeEvent::TurnCompleted => "turn_completed",
                        RuntimeEvent::AttemptCompleted { .. } => "attempt_completed",
                        RuntimeEvent::AttemptFailed { .. } => "attempt_failed",
                        RuntimeEvent::AttemptCancelled { .. } => "attempt_cancelled",
                        _ => "other",
                    };
                    (envelope.sequence, kind)
                })
            })
    });
    eprintln!("Issue #204 original Journal: frontier={frontier:?} tail={tail:?}");
}

fn tool_messages(audit: &common::DurableExecutionAudit) -> Vec<ToolMessageBlock> {
    audit
        .result
        .messages()
        .into_iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool),
            _ => None,
        })
        .collect()
}

fn fact_sequence(audit: &common::DurableExecutionAudit, call_id: &str) -> Vec<String> {
    fact_sequence_of(&audit.event_history, call_id)
}

fn fact_sequence_of(events: &[RuntimeEvent], call_id: &str) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ToolExecutionStarted { tool_call_id, .. }
                if tool_call_id.as_str() == call_id =>
            {
                Some("started".to_owned())
            }
            RuntimeEvent::ToolExecutionProgress { tool_call_id, .. }
                if tool_call_id.as_str() == call_id =>
            {
                Some("progress".to_owned())
            }
            RuntimeEvent::ToolExecutionDeadlineFired {
                tool_call_id, kind, ..
            } if tool_call_id.as_str() == call_id => Some(match kind {
                ToolDeadlineKind::Hard => "deadline:hard".to_owned(),
                ToolDeadlineKind::Idle => "deadline:idle".to_owned(),
            }),
            RuntimeEvent::ToolExecutionCancellationRequested {
                tool_call_id,
                cause,
                ..
            } if tool_call_id.as_str() == call_id => Some(match cause {
                ToolCancellationCause::Attempt(_) => "cancellation-requested:attempt".to_owned(),
                ToolCancellationCause::Deadline(ToolDeadlineKind::Hard) => {
                    "cancellation-requested:deadline:hard".to_owned()
                }
                ToolCancellationCause::Deadline(ToolDeadlineKind::Idle) => {
                    "cancellation-requested:deadline:idle".to_owned()
                }
            }),
            RuntimeEvent::ToolExecutionSettlementObserved {
                tool_call_id,
                certainty,
                ..
            } if tool_call_id.as_str() == call_id => Some(match certainty {
                ToolSettlementCertainty::Confirmed => "settlement:confirmed".to_owned(),
                ToolSettlementCertainty::Unconfirmed => "settlement:unconfirmed".to_owned(),
            }),
            RuntimeEvent::ToolExecutionSettlementControlFailed { tool_call_id, .. }
                if tool_call_id.as_str() == call_id =>
            {
                Some("settlement-control-failed".to_owned())
            }
            RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
                if tool_call_id.as_str() == call_id =>
            {
                Some("completed".to_owned())
            }
            _ => None,
        })
        .collect()
}

fn deadline_kinds(audit: &common::DurableExecutionAudit, call_id: &str) -> Vec<ToolDeadlineKind> {
    audit
        .event_history
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ToolExecutionDeadlineFired {
                tool_call_id, kind, ..
            } if tool_call_id.as_str() == call_id => Some(*kind),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_hard_deadline_bounds_a_hung_executor() {
    let scripted = call("call-hung", "tool-hung", "hung");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let (tool, _release) = FakeTool::parking(
        common::tool("hung", "tool-hung"),
        success_result("not reached"),
    );
    let mut started = tool.started();
    let calls = tool.calls();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "hung tool").await;
        controller_clock.advance(60_000);
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(60_000, None),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("deadline controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1, "exactly one canonical tool result");
    assert!(
        matches!(messages[0].result.status, ToolExecutionStatus::TimedOut),
        "executor-proven cancellation after the hard deadline is the proven timeout: {:?}",
        messages[0].result.status
    );
    assert_eq!(calls.borrow().len(), 1, "one executor invocation");
    assert_eq!(
        fact_sequence(&audit, "call-hung"),
        vec![
            "started",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:confirmed",
            "completed"
        ],
        "intent, cancellation request, and proven settlement land between start          and the terminal completion fact"
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::ToolExecutionCancellationRequested { tool_call_id, .. }
                    if tool_call_id.as_str() == "call-hung"
            ))
            .count(),
        1,
        "exactly one cancellation-request fact per cancelled call"
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::ToolExecutionSettlementObserved { tool_call_id, .. }
                    if tool_call_id.as_str() == "call-hung"
            ))
            .count(),
        1,
        "exactly one settlement-observation fact per cancelled call"
    );
    assert!(matches!(
        audit.result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_progress_refreshes_idle_liveness() {
    let scripted = call("call-progress", "tool-progress", "progressive");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let probe = register_probe(
        &mut tools,
        "progressive",
        "tool-progress",
        success_result("not reached"),
        &["phase one"],
        ProbeCancelSettlement::Cancelled,
        false,
    );
    let mut started = probe.started;
    let mut reported = probe.reported;
    let gates = probe.gates;

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "progress tool").await;
        controller_clock.advance(9_000);
        gates[0].send_replace(true);
        reported
            .wait_for(|count| *count == 1)
            .await
            .expect("progress observation channel stays open");
        controller_clock.advance(6_000);
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(15_000, Some(10_000)),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("idle refresh controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1);
    assert!(matches!(
        messages[0].result.status,
        ToolExecutionStatus::TimedOut
    ));
    assert_eq!(
        deadline_kinds(&audit, "call-progress"),
        vec![ToolDeadlineKind::Hard],
        "the refreshed idle watchdog must not fire at the stale window"
    );
    assert_eq!(
        fact_sequence(&audit, "call-progress"),
        vec![
            "started",
            "progress",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:confirmed",
            "completed"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_progress_never_extends_the_hard_deadline() {
    let scripted = call("call-chatty", "tool-chatty", "chatty");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let probe = register_probe(
        &mut tools,
        "chatty",
        "tool-chatty",
        success_result("not reached"),
        &["phase one", "phase two"],
        ProbeCancelSettlement::Cancelled,
        false,
    );
    let mut started = probe.started;
    let mut reported = probe.reported;
    let gates = probe.gates;

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "chatty tool").await;
        controller_clock.advance(9_000);
        gates[0].send_replace(true);
        reported
            .wait_for(|count| *count == 1)
            .await
            .expect("first progress observation");
        controller_clock.advance(8_000);
        gates[1].send_replace(true);
        reported
            .wait_for(|count| *count == 2)
            .await
            .expect("second progress observation");
        controller_clock.advance(8_000);
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(25_000, Some(10_000)),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("chatty controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1);
    assert!(
        matches!(messages[0].result.status, ToolExecutionStatus::TimedOut),
        "the immutable hard deadline wins despite continuous progress: {:?}",
        messages[0].result.status
    );
    assert_eq!(
        fact_sequence(&audit, "call-chatty"),
        vec![
            "started",
            "progress",
            "progress",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:confirmed",
            "completed"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_idle_deadline_cancels_a_silent_execution() {
    let scripted = call("call-silent", "tool-silent", "silent");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let probe = register_probe(
        &mut tools,
        "silent",
        "tool-silent",
        success_result("not reached"),
        &[],
        ProbeCancelSettlement::Cancelled,
        false,
    );
    let mut started = probe.started;

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "silent tool").await;
        controller_clock.advance(10_000);
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(100_000, Some(10_000)),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("idle controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1);
    assert!(matches!(
        messages[0].result.status,
        ToolExecutionStatus::TimedOut
    ));
    assert_eq!(
        fact_sequence(&audit, "call-silent"),
        vec![
            "started",
            "deadline:idle",
            "cancellation-requested:deadline:idle",
            "settlement:confirmed",
            "completed"
        ],
        "the idle deadline is the one cancellation cause"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_simultaneous_hard_and_idle_have_one_winner() {
    let scripted = call("call-tie", "tool-tie", "tied");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let probe = register_probe(
        &mut tools,
        "tied",
        "tool-tie",
        success_result("not reached"),
        &[],
        ProbeCancelSettlement::Cancelled,
        false,
    );
    let _probe = probe;
    let clock = Arc::new(BetweenDeadlinePollsClock::default());
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(10_000, Some(10_000)),
        clock.clone(),
        &cancellation,
    )
    .await;
    assert!(clock.crossed.load(std::sync::atomic::Ordering::SeqCst));

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1, "no duplicate settlement");
    assert!(matches!(
        messages[0].result.status,
        ToolExecutionStatus::TimedOut
    ));
    assert_eq!(
        fact_sequence(&audit, "call-tie"),
        vec![
            "started",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:confirmed",
            "completed"
        ],
        "the hard deadline is the documented simultaneous-eligibility winner"
    );
}

#[derive(Debug, Default)]
struct BetweenDeadlinePollsClock {
    clock: Arc<ManualMonotonicClock>,
    crossed: Arc<std::sync::atomic::AtomicBool>,
}

impl MonotonicClock for BetweenDeadlinePollsClock {
    fn now_millis(&self) -> u64 {
        self.clock.now_millis()
    }

    fn wait_until_millis(&self, deadline: u64) -> futures_util::future::BoxFuture<'static, ()> {
        let mut wait = self.clock.wait_until_millis(deadline);
        let clock = self.clock.clone();
        let crossed = self.crossed.clone();
        Box::pin(std::future::poll_fn(move |cx| {
            let ready = wait.as_mut().poll(cx);
            if deadline == 10_000
                && ready.is_pending()
                && !crossed.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                assert_eq!(clock.now_millis(), 0);
                clock.advance(10_000);
            }
            ready
        }))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_unconfirmed_external_termination_is_outcome_unknown() {
    let scripted = call("call-remote", "tool-remote", "remote");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let probe = register_probe(
        &mut tools,
        "remote",
        "tool-remote",
        success_result("not reached"),
        &[],
        ProbeCancelSettlement::OutcomeUnknown,
        false,
    );
    let mut started = probe.started;
    let mut cancel_observed = probe.cancel_observed;

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "remote tool").await;
        controller_clock.advance(20_000);
        cancel_observed
            .wait_for(|observed| *observed)
            .await
            .expect("cancellation observation channel stays open");
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(20_000, None),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("outcome-unknown controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1);
    let ToolExecutionStatus::OutcomeUnknown { detail } = &messages[0].result.status else {
        panic!(
            "post-frontier unconfirmed termination is never TimedOut: {:?}",
            messages[0].result.status
        );
    };
    assert!(detail.contains("could not be confirmed"));
    assert_eq!(
        fact_sequence(&audit, "call-remote"),
        vec![
            "started",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:unconfirmed",
            "completed"
        ],
        "the intent and the unconfirmed settlement fact are journaled even          when the outcome stays unknown"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_executor_proven_completion_survives_deadline_intent() {
    let scripted = call("call-race", "tool-race", "racing");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let probe = register_probe(
        &mut tools,
        "racing",
        "tool-race",
        success_result("real completion"),
        &[],
        ProbeCancelSettlement::Completed,
        false,
    );
    let mut started = probe.started;
    let mut cancel_observed = probe.cancel_observed;

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "racing tool").await;
        controller_clock.advance(20_000);
        cancel_observed
            .wait_for(|observed| *observed)
            .await
            .expect("cancellation observation channel stays open");
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(20_000, None),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("race controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].result.as_ref(),
        &success_result("real completion"),
        "a deadline winner never overwrites an executor-proven completion"
    );
    assert_eq!(
        deadline_kinds(&audit, "call-race"),
        vec![ToolDeadlineKind::Hard]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_physical_completion_winner_never_fires_a_deadline() {
    let scripted = call("call-fast", "tool-fast", "fast");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let probe = register_probe(
        &mut tools,
        "fast",
        "tool-fast",
        success_result("immediate"),
        &[],
        ProbeCancelSettlement::Cancelled,
        false,
    );
    let mut started = probe.started;
    let gates = probe.gates;
    let (pause, mut pause_reached, pause_release) =
        crate::agent::execution::test_sync::ToolPhysicalSettlementPause::install();

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "fast tool").await;
        gates[0].send_replace(true);
        pause_reached
            .wait_for(|reached| *reached)
            .await
            .expect("physical settlement pause channel stays open");
        controller_clock.advance(10_000);
        pause_release
            .send(())
            .expect("physical settlement pause remains installed");
    });

    let tool_runtime = common::tool_runtime(CONVERSATION);
    let store = tool_runtime.durable_store();
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let mut execution = AgentExecution::new(
        request(&model),
        capability.into_lease(),
        &cancellation,
        execution_policy(deadline_policy(5_000, None), clock.clone()),
        context_runtime(&model, clock),
        &tool_runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_tool_physical_settlement_pause(pause);
    let result = tokio::time::timeout(GUARD, execution.run())
        .await
        .expect("Issue #204 execution must settle without wall-clock waiting");
    let audit = common::durable_agent_result(result, store.as_ref());
    controller.await.expect("physical winner controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].result.as_ref(), &success_result("immediate"));
    assert!(
        deadline_kinds(&audit, "call-fast").is_empty(),
        "a completed execution never emits deadline intent"
    );
    assert_eq!(
        fact_sequence(&audit, "call-fast"),
        vec!["started", "completed"]
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::ToolExecutionCancellationRequested { tool_call_id, .. }
                    if tool_call_id.as_str() == "call-fast"
            ))
            .count(),
        0,
        "a physical-completion winner requests no cancellation"
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::ToolExecutionSettlementObserved { tool_call_id, .. }
                    if tool_call_id.as_str() == "call-fast"
            ))
            .count(),
        0,
        "a physical-completion winner drives no settlement-control-plane phase"
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
                    if tool_call_id.as_str() == "call-fast"
            ))
            .count(),
        1,
        "exactly one terminal fact for the completed call"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_repeated_cancellation_intent_settles_exactly_once() {
    let scripted = call("call-repeat", "tool-repeat", "repeated");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let probe = register_probe(
        &mut tools,
        "repeated",
        "tool-repeat",
        success_result("not reached"),
        &[],
        ProbeCancelSettlement::OutcomeUnknown,
        true,
    );
    let mut started = probe.started;
    let mut cancel_observed = probe.cancel_observed;
    let settle_gate = probe.settle_gate.expect("settle gate installed");

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let controller_cancellation = cancellation.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "repeated tool").await;
        controller_clock.advance(20_000);
        cancel_observed
            .wait_for(|observed| *observed)
            .await
            .expect("cancellation observation channel stays open");
        assert!(controller_cancellation.request_cancel(CancellationReason::UserRequested));
        controller_clock.advance(5_000);
        settle_gate.send_replace(true);
    });
    let audit = run(
        &model,
        tools,
        deadline_policy(20_000, None),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("repeated intent controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1, "exactly one canonical tool result");
    let ToolExecutionStatus::OutcomeUnknown { detail } = &messages[0].result.status else {
        panic!(
            "the executor-proven unknown outcome survives repeated intent: {:?}",
            messages[0].result.status
        );
    };
    assert!(
        detail.contains("could not be confirmed"),
        "the outcome is the executor's own evidence, not the confirmation window's expiry: {detail}"
    );
    assert_eq!(
        fact_sequence(&audit, "call-repeat"),
        vec![
            "started",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:unconfirmed",
            "completed"
        ],
        "one intent fact, one cancellation request, one settlement fact, and          one terminal fact, however many signals repeat"
    );
    assert_eq!(
        model.requests().len(),
        1,
        "the cancelled attempt has no next turn"
    );
    assert!(matches!(
        audit.result.outcome,
        AttemptOutcome::Cancelled {
            reason: CancellationReason::UserRequested
        }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_batch_siblings_settle_exactly_once_in_model_order() {
    let slow = call("call-slow", "tool-slow", "slow");
    let fast = call("call-fast-sibling", "tool-fast-sibling", "fast_sibling");
    let model = fake_model(tool_turn_then_stop(&[slow, fast]));
    let mut tools = ToolRegistry::new();
    let probe = register_probe(
        &mut tools,
        "slow",
        "tool-slow",
        success_result("slow not reached"),
        &[],
        ProbeCancelSettlement::Cancelled,
        false,
    );
    let mut started = probe.started;
    FakeTool::new(
        common::tool_policies(
            "fast_sibling",
            "tool-fast-sibling",
            ToolExecutionPolicy::ForegroundOnly,
        ),
        success_result("sibling done"),
    )
    .register(&mut tools);
    let (pause, mut pause_reached, pause_release) =
        crate::agent::execution::test_sync::ToolPhysicalSettlementPause::install();

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "slow sibling").await;
        pause_reached
            .wait_for(|reached| *reached)
            .await
            .expect("physical settlement pause channel stays open");
        controller_clock.advance(10_000);
        pause_release
            .send(())
            .expect("physical settlement pause remains installed");
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);

    let tool_runtime = common::tool_runtime(CONVERSATION);
    let store = tool_runtime.durable_store();
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let mut execution = AgentExecution::new(
        request(&model),
        capability.into_lease(),
        &cancellation,
        execution_policy(deadline_policy(10_000, None), clock.clone()),
        context_runtime(&model, clock),
        &tool_runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_tool_physical_settlement_pause(pause);
    let result = tokio::time::timeout(GUARD, execution.run())
        .await
        .expect("Issue #204 execution must settle without wall-clock waiting");
    let audit = common::durable_agent_result(result, store.as_ref());
    controller.await.expect("batch controller");

    let messages = tool_messages(&audit);
    assert_eq!(
        messages.len(),
        2,
        "every accepted sibling settles exactly once"
    );
    assert_eq!(messages[0].tool_call_id, ToolCallId::new("call-slow"));
    assert_eq!(
        messages[1].tool_call_id,
        ToolCallId::new("call-fast-sibling"),
        "canonical result order remains the model call order"
    );
    assert!(matches!(
        messages[0].result.status,
        ToolExecutionStatus::TimedOut
    ));
    assert_eq!(messages[1].result.as_ref(), &success_result("sibling done"));
    assert_eq!(
        fact_sequence(&audit, "call-slow"),
        vec![
            "started",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:confirmed",
            "completed"
        ]
    );
    assert_eq!(
        fact_sequence(&audit, "call-fast-sibling"),
        vec!["started", "completed"],
        "the sibling carries no deadline intent"
    );
    assert!(matches!(
        audit.result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_admitted_executions_obey_their_own_frozen_policy() {
    let scripted = call("call-frozen", "tool-frozen", "frozen");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let (tool, release) = FakeTool::parking(
        common::tool("frozen", "tool-frozen"),
        success_result("released"),
    );
    let mut started = tool.started();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);

    let clock_p1 = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock_p1.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "frozen tool").await;
        controller_clock.advance(10);
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit_p1 = run(
        &model,
        tools,
        deadline_policy(10, None),
        clock_p1,
        &cancellation,
    )
    .await;
    controller.await.expect("P1 controller");
    let messages = tool_messages(&audit_p1);
    assert_eq!(messages.len(), 1);
    assert!(matches!(
        messages[0].result.status,
        ToolExecutionStatus::TimedOut
    ));

    let scripted = call("call-frozen-2", "tool-frozen", "frozen");
    let model_p2 = fake_model(tool_turn_then_stop(&[scripted]));
    let (tool_p2, release_p2) = FakeTool::parking(
        common::tool("frozen", "tool-frozen"),
        success_result("released"),
    );
    let mut started_p2 = tool_p2.started();
    let mut registry_p2 = ToolRegistry::new();
    tool_p2.register(&mut registry_p2);
    drop(release);
    let clock_p2 = Arc::new(ManualMonotonicClock::new());
    let controller = tokio::spawn(async move {
        await_started(&mut started_p2, "frozen tool P2").await;
        release_p2.send_replace(true);
    });
    let cancellation_p2 = AgentCancellation::new(CancellationReason::UserRequested);
    let audit_p2 = run(
        &model_p2,
        registry_p2,
        deadline_policy(3_600_000, None),
        clock_p2,
        &cancellation_p2,
    )
    .await;
    controller.await.expect("P2 controller");
    let messages = tool_messages(&audit_p2);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].result.as_ref(), &success_result("released"));
    assert_eq!(
        deadline_kinds(&audit_p2, "call-frozen-2"),
        [] as [ToolDeadlineKind; 0]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_uncooperative_executor_settles_outcome_unknown_in_finite_time() {
    let scripted = call("call-stuck", "tool-stuck", "stuck");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let (mut started, mut cancel_observed, release, operation_dropped) =
        UncooperativeTool::register(
            &mut tools,
            "stuck",
            "tool-stuck",
            success_result("must never be committed"),
        );

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "stuck tool").await;
        controller_clock.advance(20_000);
        cancel_observed
            .wait_for(|observed| *observed)
            .await
            .expect("cancellation observation channel stays open");
        controller_clock.advance(30_000);
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(20_000, None),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("uncooperative controller");
    release.send_replace(true);

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1, "exactly one canonical tool result");
    let ToolExecutionStatus::OutcomeUnknown { detail } = &messages[0].result.status else {
        panic!(
            "an unprovable settlement is OutcomeUnknown, never TimedOut: {:?}",
            messages[0].result.status
        );
    };
    assert!(
        detail.contains("settlement control plane did not return"),
        "the lifecycle's own guard evidence of the contract violation: {detail}"
    );
    assert_eq!(
        fact_sequence(&audit, "call-stuck"),
        vec![
            "started",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement-control-failed",
            "completed"
        ],
        "one intent fact, one cancellation request, one typed control-plane failure, and \
         exactly one terminal fact"
    );
    assert!(
        !audit.event_history.iter().any(|event| matches!(
            event,
            RuntimeEvent::ToolExecutionSettlementObserved { tool_call_id, .. }
                if tool_call_id.as_str() == "call-stuck"
        )),
        "no settlement was ever observed: the executor's authority never returned"
    );
    let control_failures: Vec<&str> = audit
        .event_history
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ToolExecutionSettlementControlFailed {
                tool_call_id,
                reason,
                ..
            } if tool_call_id.as_str() == "call-stuck" => Some(reason.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        control_failures.len(),
        1,
        "exactly one typed settlement control-plane failure fact"
    );
    assert!(
        control_failures[0].contains("settlement control plane did not return"),
        "the lifecycle's contract-violation record: {}",
        control_failures[0]
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
                    if tool_call_id.as_str() == "call-stuck"
            ))
            .count(),
        1,
        "terminal ToolExecutionCompleted exactly once — no late duplicate"
    );
    assert!(
        operation_dropped.load(Ordering::Acquire),
        "the guard path dropped the handle, consuming the executor's remaining local ownership"
    );
    assert_eq!(
        model.requests().len(),
        2,
        "the hung executor never blocked the Agent Loop: the second turn ran"
    );
    assert!(matches!(
        audit.result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_settlement_authority_confirms_without_physical_completion() {
    let scripted = call("call-split-confirm", "tool-split-confirm", "split_confirm");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let handles =
        DetachedSettlementTool::register(&mut tools, "split_confirm", "tool-split-confirm");
    let mut started = handles.started;
    let mut cancel_observed = handles.cancel_observed;
    let confirm_gate = handles.confirm_gate;
    let completion_resolved = handles.completion_resolved;

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller_completion = completion_resolved.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "split-confirm tool").await;
        controller_clock.advance(60_000);
        cancel_observed
            .wait_for(|observed| *observed)
            .await
            .expect("cancellation observation channel stays open");
        assert!(
            !*controller_completion.borrow(),
            "the physical completion plane never resolved"
        );
        confirm_gate.send_replace(true);
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(60_000, None),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("split-confirm controller");

    assert!(
        !*completion_resolved.borrow(),
        "the completion plane stayed parked across the whole settlement"
    );
    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1, "exactly one canonical tool result");
    assert!(
        matches!(messages[0].result.status, ToolExecutionStatus::TimedOut),
        "executor-confirmed cancellation settlement after the hard deadline is the proven \
         timeout: {:?}",
        messages[0].result.status
    );
    assert_eq!(
        fact_sequence(&audit, "call-split-confirm"),
        vec![
            "started",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:confirmed",
            "completed"
        ],
        "settlement-authority evidence lands between the cancellation request and the          terminal fact"
    );
    assert!(matches!(
        audit.result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_remote_frontier_settlement_settles_unconfirmed() {
    let scripted = call("call-detached", "tool-detached", "detached");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let handles = RemoteFrontierTool::register(&mut tools, "detached", "tool-detached");
    let mut started = handles.started;
    let mut cancel_observed = handles.cancel_observed;
    let settle_gate = handles.settle_gate.clone();
    let completion_resolved = handles.completion_resolved.clone();

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "detached tool").await;
        controller_clock.advance(20_000);
        cancel_observed
            .wait_for(|observed| *observed)
            .await
            .expect("cancellation observation channel stays open");
        settle_gate.send_replace(true);
    });

    let tool_runtime = common::tool_runtime(CONVERSATION);
    let store = tool_runtime.durable_store();
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let execution = AgentExecution::new(
        request(&model),
        capability.into_lease(),
        &cancellation,
        execution_policy(deadline_policy(20_000, None), clock.clone()),
        context_runtime(&model, clock),
        &tool_runtime,
        support::full_access_lifecycle(),
    )
    .expect("conversation identity matches the tool runtime");
    let result = tokio::time::timeout(GUARD, execution.run())
        .await
        .expect("Issue #204 execution must settle without wall-clock waiting");
    let audit = common::durable_agent_result(result, store.as_ref());
    controller.await.expect("detached controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1, "exactly one canonical tool result");
    let ToolExecutionStatus::OutcomeUnknown { detail } = &messages[0].result.status else {
        panic!(
            "unconfirmed post-frontier settlement is OutcomeUnknown, never TimedOut: {:?}",
            messages[0].result.status
        );
    };
    assert!(
        detail.contains("external-effect frontier"),
        "the executor's own unconfirmed frontier evidence: {detail}"
    );
    assert_eq!(
        fact_sequence(&audit, "call-detached"),
        vec![
            "started",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:unconfirmed",
            "completed"
        ],
        "one intent, one cancellation request, one unconfirmed settlement, one terminal fact"
    );
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
                    if tool_call_id.as_str() == "call-detached"
            ))
            .count(),
        1,
        "terminal ToolExecutionCompleted exactly once"
    );
    assert_eq!(
        model.requests().len(),
        2,
        "the loop stayed live: the second model turn ran"
    );
    assert!(
        !*completion_resolved.borrow(),
        "the completion plane never resolved"
    );
    let later = common::read_event_history(store.as_ref(), &audit.result.attempt_id);
    assert_eq!(
        fact_sequence_of(&later, "call-detached"),
        vec![
            "started",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:unconfirmed",
            "completed"
        ],
        "the settled terminal state is absorbing"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_unconfirmed_remote_settlement_journals_typed_facts() {
    let scripted = call(
        "call-remote-detached",
        "tool-remote-detached",
        "remote_detached",
    );
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let mut tools = ToolRegistry::new();
    let handles =
        RemoteFrontierTool::register(&mut tools, "remote_detached", "tool-remote-detached");
    let mut started = handles.started;
    let mut frontier_crossed = handles.frontier_crossed;
    let mut cancel_observed = handles.cancel_observed;
    let settle_gate = handles.settle_gate.clone();

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "remote-detached tool").await;
        frontier_crossed
            .wait_for(|crossed| *crossed)
            .await
            .expect("frontier observation channel stays open");
        controller_clock.advance(20_000);
        cancel_observed
            .wait_for(|observed| *observed)
            .await
            .expect("cancellation observation channel stays open");
        settle_gate.send_replace(true);
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(20_000, None),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("remote-detached controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1, "exactly one canonical tool result");
    let ToolExecutionStatus::OutcomeUnknown { detail } = &messages[0].result.status else {
        panic!(
            "unconfirmed post-frontier settlement is OutcomeUnknown, never TimedOut: {:?}",
            messages[0].result.status
        );
    };
    assert!(
        detail.contains("external-effect frontier"),
        "the executor's own unconfirmed frontier evidence: {detail}"
    );

    let facts: Vec<&RuntimeEvent> = audit
        .event_history
        .iter()
        .filter(|event| match event {
            RuntimeEvent::ToolExecutionStarted { tool_call_id, .. }
            | RuntimeEvent::ToolExecutionDeadlineFired { tool_call_id, .. }
            | RuntimeEvent::ToolExecutionCancellationRequested { tool_call_id, .. }
            | RuntimeEvent::ToolExecutionSettlementObserved { tool_call_id, .. }
            | RuntimeEvent::ToolExecutionSettlementControlFailed { tool_call_id, .. }
            | RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. } => {
                tool_call_id.as_str() == "call-remote-detached"
            }
            _ => false,
        })
        .collect();
    assert_eq!(
        facts.len(),
        5,
        "start, intent, cancellation request, settlement observation, terminal — exactly once, \
         and never a settlement control-plane failure on the executor-evidence path"
    );
    assert!(matches!(
        facts[0],
        RuntimeEvent::ToolExecutionStarted { .. }
    ));
    assert!(matches!(
        facts[1],
        RuntimeEvent::ToolExecutionDeadlineFired {
            kind: ToolDeadlineKind::Hard,
            ..
        }
    ));
    assert!(matches!(
        facts[2],
        RuntimeEvent::ToolExecutionCancellationRequested {
            cause: ToolCancellationCause::Deadline(ToolDeadlineKind::Hard),
            ..
        }
    ));
    assert!(matches!(
        facts[3],
        RuntimeEvent::ToolExecutionSettlementObserved {
            certainty: ToolSettlementCertainty::Unconfirmed,
            ..
        }
    ));
    assert!(matches!(
        facts[4],
        RuntimeEvent::ToolExecutionCompleted { result, .. }
            if matches!(result.status, ToolExecutionStatus::OutcomeUnknown { .. })
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue204_idle_liveness_is_gated_by_progress_capability() {
    let scripted = call("call-quiet", "tool-quiet", "quiet");
    let model = fake_model(tool_turn_then_stop(&[scripted]));
    let (tool, release) = FakeTool::parking(
        common::tool("quiet", "tool-quiet"),
        success_result("quiet done"),
    );
    let mut started = tool.started();
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);

    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started, "quiet tool").await;
        controller_clock.advance(50_000);
        release.send_replace(true);
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(100_000, Some(10_000)),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("capability gate controller");

    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].result.as_ref(),
        &success_result("quiet done"),
        "a no-progress-capability executor is never idle-cancelled"
    );
    assert!(
        deadline_kinds(&audit, "call-quiet").is_empty(),
        "no idle intent fired for an executor without progress capability"
    );
    assert_eq!(
        fact_sequence(&audit, "call-quiet"),
        vec!["started", "completed"]
    );
}

struct ConformancePanicTool {
    construction: bool,
    reclaimed: Arc<AtomicBool>,
}

impl ToolExecutor for ConformancePanicTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        assert!(!self.construction, "scripted construction panic");
        let reclaimed = self.reclaimed.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                struct Owner(Arc<AtomicBool>);
                impl Drop for Owner {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _owner = Owner(reclaimed);
                panic!("scripted operation panic");
            }),
            context.cancellation,
        )
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

#[tokio::test]
async fn issue206_executor_panic_cannot_orphan_parallel_siblings() {
    for construction in [true, false] {
        let model = fake_model(tool_turn_then_stop(&[
            call("call-panic", "tool-panic", "panic_probe"),
            call("call-failure", "tool-failure", "failure_probe"),
            call("call-success", "tool-success", "success_probe"),
        ]));
        let mut tools = ToolRegistry::new();
        let reclaimed = Arc::new(AtomicBool::new(false));
        tools
            .register(
                common::tool_policies(
                    "panic_probe",
                    "tool-panic",
                    ToolExecutionPolicy::ForegroundOnly,
                ),
                Arc::new(ConformancePanicTool {
                    construction,
                    reclaimed: reclaimed.clone(),
                }),
            )
            .expect("register panic probe");
        let mut failure = success_result("business failure");
        failure.status = ToolExecutionStatus::Failed {
            error: "cancelled interrupted aborted timeout timed out are diagnostic text".to_owned(),
        };
        for (name, id, result) in [
            ("failure_probe", "tool-failure", failure.clone()),
            (
                "success_probe",
                "tool-success",
                success_result("sibling completed"),
            ),
        ] {
            FakeTool::new(
                common::tool_policies(name, id, ToolExecutionPolicy::ForegroundOnly),
                result,
            )
            .register(&mut tools);
        }
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let audit = run(
            &model,
            tools,
            deadline_policy(10_000, None),
            Arc::new(ManualMonotonicClock::new()),
            &cancellation,
        )
        .await;
        let messages = tool_messages(&audit);
        assert_eq!(messages.len(), 3);
        if construction {
            assert!(matches!(
                messages[0].result.status,
                ToolExecutionStatus::Failed { .. }
            ));
        } else {
            assert!(matches!(
                messages[0].result.status,
                ToolExecutionStatus::OutcomeUnknown { .. }
            ));
            assert!(
                reclaimed.load(Ordering::SeqCst),
                "private operation ownership reclaimed before commit"
            );
        }
        assert_eq!(messages[1].result.as_ref(), &failure);
        assert!(matches!(
            messages[2].result.status,
            ToolExecutionStatus::Success
        ));
        for id in ["call-panic", "call-failure", "call-success"] {
            assert_eq!(fact_sequence(&audit, id), vec!["started", "completed"]);
        }
        assert!(matches!(
            audit.result.outcome,
            AttemptOutcome::Completed { .. }
        ));
        assert_eq!(
            model.requests().len(),
            2,
            "typed results reach model continuation"
        );
    }
}

struct CancellationPanicTool {
    started: watch::Sender<bool>,
    reclaimed: Arc<AtomicBool>,
}

impl ToolExecutor for CancellationPanicTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                struct Owner(Arc<AtomicBool>);
                impl Drop for Owner {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _owner = Owner(self.reclaimed.clone());
                self.started.send_replace(true);
                context.cancellation.cancelled().await;
                panic!("scripted panic while settling");
            }),
            cancellation,
        )
    }
    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

#[tokio::test]
async fn issue206_settlement_panic_never_manufactures_confirmed_timeout() {
    let model = fake_model(tool_turn_then_stop(&[call(
        "call-panic",
        "tool-panic",
        "panic_probe",
    )]));
    let mut tools = ToolRegistry::new();
    let (started, mut started_rx) = watch::channel(false);
    let reclaimed = Arc::new(AtomicBool::new(false));
    tools
        .register(
            common::tool_policies(
                "panic_probe",
                "tool-panic",
                ToolExecutionPolicy::ForegroundOnly,
            ),
            Arc::new(CancellationPanicTool {
                started,
                reclaimed: reclaimed.clone(),
            }),
        )
        .expect("register");
    let clock = Arc::new(ManualMonotonicClock::new());
    let controller_clock = clock.clone();
    let controller = tokio::spawn(async move {
        await_started(&mut started_rx, "operation admitted").await;
        controller_clock.advance(10_000);
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let audit = run(
        &model,
        tools,
        deadline_policy(10_000, None),
        clock,
        &cancellation,
    )
    .await;
    controller.await.expect("controller");
    assert!(reclaimed.load(Ordering::SeqCst));
    let messages = tool_messages(&audit);
    assert_eq!(messages.len(), 1);
    assert!(matches!(
        messages[0].result.status,
        ToolExecutionStatus::OutcomeUnknown { .. }
    ));
    assert_eq!(
        fact_sequence(&audit, "call-panic"),
        vec![
            "started",
            "deadline:hard",
            "cancellation-requested:deadline:hard",
            "settlement:unconfirmed",
            "completed",
        ]
    );
}

#![allow(clippy::similar_names)]

use super::super::{common, support};
fn runtime(model: &std::sync::Arc<FakeModel>) -> rustx::context::ContextRuntime {
    support::context_runtime_with_status(model, Some(rustx::context::AgentStatusEngine::default()))
}
use support::request;

use std::sync::Arc;
use std::time::Duration;

use rustx::agent::{AgentCancellation, AgentExecution, AgentExecutionResult};
use rustx::events::types::{AttemptOutcome, RuntimeEvent};
use rustx::events::{RecordingEventSink, RuntimeEventSink};
use rustx::message::types::{MessageBlock, ToolMessageBlock};
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::runtime::identity::{ConversationId, ToolCallId, ToolExecutionId, ToolId};
use rustx::runtime::inbound::ConversationInboundMailbox;
use rustx::runtime::types::CancellationReason;
use rustx::tools::ToolProgressCapability;
use rustx::tools::artifacts::ArtifactStore;
use rustx::tools::background::{
    BackgroundDispatchOutcome, BackgroundExecutionSnapshot, BackgroundLifecycle,
    BackgroundResources, ConversationBackgroundRegistry,
};
use rustx::tools::executor::{
    ToolExecutionContext, ToolExecutionHandle, ToolExecutor, ToolRegistry,
};
use rustx::tools::runtime::ConversationToolRuntime;
use rustx::tools::types::{
    ToolCall, ToolExecutionPolicy, ToolExecutionResult, ToolExecutionStatus, ToolInvocation,
    ToolInvocationMode, ToolProgress, ToolResultContent,
};
use rustx::tools::workspace::Workspace;
use support::fake::{
    FakeModel, FakeStep, FakeTool, ScriptedCall, fake_model, success_result, tool_call_events,
};

#[derive(Debug, Clone, Copy)]
struct FixedRuntimeClock(chrono::DateTime<chrono::Utc>);

impl rustx::runtime::RuntimeClock for FixedRuntimeClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.0
    }
}

fn utc(rfc3339: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .expect("fixed timestamp")
        .with_timezone(&chrono::Utc)
}

struct ControlledExecutor {
    started: tokio::sync::watch::Sender<bool>,
    release: Option<tokio::sync::watch::Sender<bool>>,
    result: ToolExecutionResult,
    progress: Vec<ToolProgress>,
}

impl ControlledExecutor {
    fn instant(result: ToolExecutionResult) -> (Self, tokio::sync::watch::Receiver<bool>) {
        let (started, started_rx) = tokio::sync::watch::channel(false);
        (
            Self {
                started,
                release: None,
                result,
                progress: Vec::new(),
            },
            started_rx,
        )
    }

    fn parking(
        result: ToolExecutionResult,
    ) -> (
        Self,
        tokio::sync::watch::Receiver<bool>,
        tokio::sync::watch::Sender<bool>,
    ) {
        let (started, started_rx) = tokio::sync::watch::channel(false);
        let (release, _release_rx) = tokio::sync::watch::channel(false);
        (
            Self {
                started,
                release: Some(release.clone()),
                result,
                progress: Vec::new(),
            },
            started_rx,
            release,
        )
    }

    fn with_progress(mut self, progress: Vec<ToolProgress>) -> Self {
        self.progress = progress;
        self
    }
}

impl ToolExecutor for ControlledExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let _ = invocation;
        let started = self.started.clone();
        let mut release = self
            .release
            .as_ref()
            .map(tokio::sync::watch::Sender::subscribe);
        let result = self.result.clone();
        let progress = self.progress.clone();
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                started.send_replace(true);
                for item in progress {
                    context.progress.report(item);
                }
                if let Some(release) = release.as_mut() {
                    tokio::select! {
                        biased;
                        () = context.cancellation.cancelled() => {
                            return ToolExecutionResult {
                                todo_effects: Vec::new(),
                                deliveries: Vec::new(),
                                status: ToolExecutionStatus::Cancelled {
                                    reason: CancellationReason::UserRequested,
                                    phase: rustx::tools::types::ToolCancellationPhase::DuringExecution,
                                },
                                content: Vec::new(),
                                duration_ms: 0,
                                exit_code: None,
                                artifacts: Vec::new(),
                                truncation: None,
                                workflow: None,
                                managed_output: None,
                            };
                        }
                        released = release.wait_for(|released| *released) => {
                            released.expect("controlled executor release channel stays open");
                        }
                    }
                }
                result
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

fn background_invocation(tool: &str) -> ToolInvocation {
    ToolInvocation {
        id: rustx::tools::types::ToolInvocationId::Agent {
            call_id: ToolCallId::new("call-1"),
        },
        tool_id: ToolId::new(format!("tool-{tool}")),
        tool_name: tool.to_owned(),
        mode: ToolInvocationMode::Background,
        arguments: serde_json::json!({}),
    }
}

struct BackgroundFixture {
    _dir: tempfile::TempDir,
    registry: ConversationBackgroundRegistry,
    mailbox: ConversationInboundMailbox,
    sink: Option<RecordingEventSink>,
}

fn background_fixture(conversation_id: &str) -> BackgroundFixture {
    background_fixture_with_sink(conversation_id, true)
}

fn background_fixture_with_sink(conversation_id: &str, with_sink: bool) -> BackgroundFixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace_root = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    let artifacts = dir.path().join("artifacts");
    let conversation = ConversationId::new(conversation_id);
    let mailbox = ConversationInboundMailbox::new(conversation.clone());
    let sink = with_sink.then(RecordingEventSink::new);
    let resources = BackgroundResources {
        mailbox: mailbox.clone(),
        workspace: Workspace::new(&workspace_root).expect("workspace"),
        artifacts: ArtifactStore::new(conversation.clone(), &artifacts).expect("artifacts"),
        tool_output: rustx::tools::managed_output::ManagedToolOutput::new(
            conversation.clone(),
            artifacts.join("tool-output"),
        )
        .expect("managed tool output"),
        clock: Arc::new(FixedRuntimeClock(utc("2026-08-09T12:00:00Z"))),
        event_sink: sink
            .clone()
            .map(|sink| Arc::new(sink) as Arc<dyn RuntimeEventSink>),
    };
    BackgroundFixture {
        _dir: dir,
        registry: ConversationBackgroundRegistry::new(conversation, resources),
        mailbox,
        sink,
    }
}

fn success() -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Success,
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

fn cancelled() -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Cancelled {
            reason: CancellationReason::UserRequested,
            phase: rustx::tools::types::ToolCancellationPhase::DuringExecution,
        },
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

async fn dispatch_to_terminal(fixture: &BackgroundFixture) -> ToolExecutionId {
    let (executor, started) = ControlledExecutor::instant(success());
    let mut started = started;
    let registry = fixture.registry.clone();
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &(Arc::new(executor) as Arc<dyn rustx::tools::executor::ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let outcome = registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .expect("dispatch commits");
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
        panic!("accepted");
    };
    await_background_started(&mut started, "runner started").await;
    execution_id
}

#[tokio::test]
async fn execution_ids_are_unique_and_order_uses_admission_metadata() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let mut admitted = Vec::new();
    for _ in 0..3 {
        let id = dispatch_to_terminal(&fixture).await;
        let uuid = uuid::Uuid::parse_str(id.as_str().strip_prefix("exec_").unwrap()).unwrap();
        assert_eq!(uuid.get_version_num(), 7);
        assert!(!admitted.contains(&id));
        admitted.push(id);
    }
    assert_eq!(
        fixture
            .registry
            .all_snapshots()
            .into_iter()
            .map(|s| s.execution_id)
            .collect::<Vec<_>>(),
        admitted
    );
}

#[tokio::test]
async fn runner_cannot_begin_before_commit_gate() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let (executor, mut started) = ControlledExecutor::instant(success());
    let registry = fixture.registry.clone();
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &(Arc::new(executor) as Arc<dyn rustx::tools::executor::ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    assert!(
        !*started.borrow(),
        "the runner must not begin before the commit gate"
    );
    let outcome = registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .expect("dispatch commits");
    assert!(matches!(
        outcome,
        BackgroundDispatchOutcome::Accepted { .. }
    ));
    await_background_started(&mut started, "runner started only after the commit gate").await;
}

#[tokio::test]
async fn cancellation_before_ownership_commit_rolls_back() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let (executor, mut started) = ControlledExecutor::instant(success());
    let registry = fixture.registry.clone();
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &(Arc::new(executor) as Arc<dyn rustx::tools::executor::ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let attempt_cancellation = rustx::runtime::CancellationSignal::new();
    attempt_cancellation.cancel();
    let outcome = registry
        .commit_dispatch(prepared, &attempt_cancellation)
        .expect("dispatch commits");
    assert_eq!(
        outcome,
        BackgroundDispatchOutcome::RolledBack,
        "attempt cancellation before the commit means no accepted result"
    );
    let started_outcome = tokio::time::timeout(
        Duration::from_millis(200),
        started.wait_for(|started| *started),
    )
    .await;
    assert!(
        !matches!(started_outcome, Ok(Ok(_))),
        "the rolled-back runner must never begin"
    );
    assert_eq!(
        fixture.registry.all_snapshots().len(),
        0,
        "no detached execution exists"
    );
}

#[tokio::test]
async fn ownership_commit_wins_over_later_attempt_cancellation() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let (executor, mut started, _release) = ControlledExecutor::parking(success());
    let registry = fixture.registry.clone();
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &(Arc::new(executor) as Arc<dyn rustx::tools::executor::ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let attempt_cancellation = rustx::runtime::CancellationSignal::new();
    let outcome = registry
        .commit_dispatch(prepared, &attempt_cancellation)
        .expect("dispatch commits");
    let BackgroundDispatchOutcome::Accepted {
        execution_id,
        job_id,
        result,
    } = outcome
    else {
        panic!("accepted");
    };
    attempt_cancellation.cancel();
    await_background_started(&mut started, "conversation-owned runner still starts").await;
    let snapshot = registry.snapshot(&execution_id).expect("snapshot");
    assert_eq!(snapshot.state, BackgroundLifecycle::Running);
    let accepted = match &result.content[0] {
        ToolResultContent::Json { value } => value.clone(),
        other => panic!("expected JSON, got {other:?}"),
    };
    assert_eq!(
        accepted["job_id"],
        serde_json::json!(job_id),
        "the creation result returns the Job identity"
    );
    assert!(
        accepted.get("execution_id").is_none(),
        "the result uses its domain-specific Job ID"
    );
    assert_eq!(accepted["status"], "starting");
    assert_eq!(accepted["background_reason"], "requested");
    let output_path = accepted["full_output_path"].as_str().unwrap();
    assert!(std::path::Path::new(output_path).is_absolute());
    assert!(output_path.ends_with(".output"), "{output_path}");
    assert!(std::path::Path::new(output_path).exists());
    let note = accepted["note"].as_str().unwrap();
    assert!(note.contains("job_output("));
    assert!(note.contains("job_kill("));
}

#[tokio::test]
async fn natural_completion_wins_over_later_cancel() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let execution_id = dispatch_to_terminal(&fixture).await;
    let terminal = fixture.registry.snapshot(&execution_id).expect("snapshot");
    assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
    let batch = fixture
        .mailbox
        .select_pending_batch()
        .expect("select")
        .expect("one batch");
    assert_eq!(batch.items().len(), 1);
    assert_eq!(
        batch.items()[0].message().id.as_str(),
        format!("background-{execution_id}-terminal"),
        "deterministic terminal message identity"
    );
    let _ = fixture
        .mailbox
        .adopt_pending_batch(&batch, None)
        .expect("adopt");
    let after_cancel = fixture
        .registry
        .cancel(&execution_id)
        .expect("cancel returns the snapshot");
    assert_eq!(after_cancel, terminal);
    assert!(
        fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .is_none(),
        "no second publication"
    );
}

#[tokio::test]
async fn cancel_before_completion_wins_settlement() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let (executor, mut started, _release) = ControlledExecutor::parking(success());
    let registry = fixture.registry.clone();
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &(Arc::new(executor) as Arc<dyn rustx::tools::executor::ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let outcome = registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .expect("dispatch commits");
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
        panic!("accepted");
    };
    await_background_started(&mut started, "runner started").await;
    let cancelling = registry.cancel(&execution_id).expect("cancel");
    assert_eq!(cancelling.state, BackgroundLifecycle::Cancelling);
    let settled = wait_for_state(&registry, &execution_id, BackgroundLifecycle::Cancelled).await;
    assert_eq!(settled.state, BackgroundLifecycle::Cancelled);
    let batch = fixture
        .mailbox
        .select_pending_batch()
        .expect("select")
        .expect("one batch");
    assert_eq!(batch.items().len(), 1);
}

#[tokio::test]
async fn repeated_cancel_is_idempotent() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let (executor, mut started, _release) = ControlledExecutor::parking(success());
    let registry = fixture.registry.clone();
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &(Arc::new(executor) as Arc<dyn rustx::tools::executor::ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let outcome = registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .expect("dispatch commits");
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
        panic!("accepted");
    };
    await_background_started(&mut started, "runner started").await;
    let first = registry.cancel(&execution_id).expect("first cancel");
    assert_eq!(first.state, BackgroundLifecycle::Cancelling);
    let second = registry.cancel(&execution_id).expect("second cancel");
    assert_eq!(second.state, BackgroundLifecycle::Cancelling);
    let third = registry.cancel(&execution_id).expect("third cancel");
    assert_eq!(third.state, BackgroundLifecycle::Cancelling);
    wait_for_state(&registry, &execution_id, BackgroundLifecycle::Cancelled).await;
    let terminal = registry.cancel(&execution_id).expect("cancel terminal");
    assert_eq!(terminal.state, BackgroundLifecycle::Cancelled);
}

#[tokio::test]
async fn starting_can_be_cancelled() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let (executor, started, _release) = ControlledExecutor::parking(success());
    let registry = fixture.registry.clone();
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &(Arc::new(executor) as Arc<dyn rustx::tools::executor::ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let outcome = registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .expect("dispatch commits");
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
        panic!("accepted");
    };
    let snapshot = registry.cancel(&execution_id).expect("cancel");
    assert_eq!(snapshot.state, BackgroundLifecycle::Cancelling);
    let terminal = tokio::time::timeout(
        Duration::from_secs(5),
        registry.wait_until_terminal(&execution_id),
    )
    .await
    .expect("unstarted cancellation settles")
    .expect("terminal");
    assert!(
        !*started.borrow(),
        "cancellation never polls the physical operation"
    );
    assert_eq!(
        terminal.result.expect("result").status,
        ToolExecutionStatus::Cancelled {
            reason: CancellationReason::UserRequested,
            phase: rustx::tools::types::ToolCancellationPhase::BeforeStart,
        }
    );
}

#[tokio::test]
async fn one_terminal_transition_and_one_publication_only() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let execution_id = dispatch_to_terminal(&fixture).await;
    let terminal = fixture.registry.snapshot(&execution_id).expect("snapshot");
    assert_eq!(terminal.state, BackgroundLifecycle::Succeeded);
    fixture.registry.finish(&execution_id, &success());
    fixture.registry.finish(&execution_id, &cancelled());
    let batch = fixture
        .mailbox
        .select_pending_batch()
        .expect("select")
        .expect("one batch");
    assert_eq!(batch.items().len(), 1);
    assert_eq!(
        batch.items()[0].message().id.as_str(),
        format!("background-{execution_id}-terminal")
    );
    let _ = fixture
        .mailbox
        .adopt_pending_batch(&batch, None)
        .expect("adopt");
    assert!(
        fixture
            .mailbox
            .select_pending_batch()
            .expect("select")
            .is_none(),
        "no second publication under duplicate settlement"
    );
}

#[tokio::test]
async fn background_progress_updates_the_latest_snapshot() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let (executor, mut started, release) = ControlledExecutor::parking(success());
    let executor = executor.with_progress(vec![
        ToolProgress {
            message: Some("compiling workspace".to_owned()),
            completed: None,
            total: None,
        },
        ToolProgress {
            message: Some("linking".to_owned()),
            completed: Some(2.0),
            total: Some(3.0),
        },
    ]);
    let registry = fixture.registry.clone();
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &(Arc::new(executor) as Arc<dyn rustx::tools::executor::ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let outcome = registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .expect("dispatch commits");
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
        panic!("accepted");
    };
    await_background_started(&mut started, "runner started").await;
    let snapshot = registry.snapshot(&execution_id).expect("snapshot");
    assert_eq!(
        snapshot.progress,
        Some(ToolProgress {
            message: Some("linking".to_owned()),
            completed: Some(2.0),
            total: Some(3.0),
        }),
        "only the latest bounded progress snapshot is retained"
    );
    let progress_events = fixture
        .sink
        .as_ref()
        .expect("sink attached")
        .events()
        .into_iter()
        .filter(|event| matches!(event, RuntimeEvent::ToolExecutionProgress { .. }))
        .collect::<Vec<_>>();
    assert_eq!(progress_events.len(), 2);
    assert!(matches!(
        &progress_events[0],
        RuntimeEvent::ToolExecutionProgress {
            tool_call_id,
            tool_id,
            execution_id: Some(reported),
            progress,
        } if tool_call_id.as_str() == "call-1"
            && tool_id.as_str() == "tool-bash"
            && reported == &execution_id
            && progress.message.as_deref() == Some("compiling workspace")
    ));
    release.send_replace(true);
    wait_for_state(&registry, &execution_id, BackgroundLifecycle::Succeeded).await;
}

#[tokio::test]
async fn terminal_records_remain_queryable() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let execution_id = dispatch_to_terminal(&fixture).await;
    for _ in 0..3 {
        let snapshot = fixture
            .registry
            .snapshot(&execution_id)
            .expect("terminal record queryable");
        assert_eq!(snapshot.state, BackgroundLifecycle::Succeeded);
        assert_eq!(snapshot.result.as_deref(), Some(&success()));
    }
}

#[tokio::test]
async fn cross_conversation_isolation() {
    let fixture_a = background_fixture("conv_bf9033a7-86e2-71aa-8314-b791ebfdbfec");
    let fixture_b = background_fixture("conv_449370cc-308b-7409-84bd-ff539142e4fb");
    let execution_id = dispatch_to_terminal(&fixture_a).await;
    assert!(
        fixture_b.registry.snapshot(&execution_id).is_none(),
        "another conversation cannot inspect the id"
    );
    assert!(
        fixture_b.registry.cancel(&execution_id).is_none(),
        "another conversation cannot cancel the id"
    );
    assert_eq!(
        fixture_b.registry.all_snapshots().len(),
        0,
        "no records leak across conversations"
    );
}

async fn wait_for_state(
    registry: &ConversationBackgroundRegistry,
    execution_id: &ToolExecutionId,
    state: BackgroundLifecycle,
) -> BackgroundExecutionSnapshot {
    let snapshot = tokio::time::timeout(
        Duration::from_secs(20),
        registry.wait_until_terminal(execution_id),
    )
    .await
    .expect("terminal transition deadlock guard")
    .expect("execution remains owned");
    assert_eq!(snapshot.state, state);
    snapshot
}

async fn await_background_started(
    started: &mut tokio::sync::watch::Receiver<bool>,
    description: &'static str,
) {
    tokio::time::timeout(
        Duration::from_mins(2),
        started.wait_for(|is_started| *is_started),
    )
    .await
    .unwrap_or_else(|_| panic!("{description}: start wait exceeded liveness guard"))
    .expect("background start channel stays open");
}

fn started() -> ModelEvent {
    ModelEvent::Started
}

fn done(reason: ModelFinishReason) -> ModelEvent {
    ModelEvent::Completed {
        finish_reason: reason,
        usage: None,
    }
}

fn scripted(id: &str, tool_id: &str, name: &str, arguments: serde_json::Value) -> ScriptedCall {
    ScriptedCall {
        id: Box::leak(id.to_owned().into_boxed_str()),
        tool_id: Box::leak(tool_id.to_owned().into_boxed_str()),
        name: Box::leak(name.to_owned().into_boxed_str()),
        arguments,
    }
}

async fn run_with_mailbox(
    model: &std::sync::Arc<FakeModel>,
    tools: ToolRegistry,
    cancellation: &AgentCancellation,
    tool_runtime: &ConversationToolRuntime,
) -> common::DurableExecutionAudit {
    let store = tool_runtime.durable_store();
    let capability = common::capability_lease(tools, tool_runtime).await;
    let result = AgentExecution::new(
        request(model),
        capability.into_lease(),
        cancellation,
        support::default_execution_policy(),
        runtime(model),
        tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime")
    .run()
    .await;
    common::durable_agent_result(result, store.as_ref())
}

fn tool_messages(result: &AgentExecutionResult) -> Vec<ToolMessageBlock> {
    result
        .messages()
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn background_completion_after_attempt_terminal_does_not_alter_the_attempt() {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace_root = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    let tool_runtime = ConversationToolRuntime::new(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &workspace_root,
        dir.path().join("artifacts"),
    )
    .expect("tool runtime");
    let mailbox = tool_runtime.mailbox().clone();

    let call = scripted("call-1", "tool-bg", "bg", serde_json::json!({}));
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                text: "done".to_owned(),
            }),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let (tool, release_bg) = FakeTool::parking(
        common::tool_policies("bg", "tool-bg", ToolExecutionPolicy::BackgroundOnly),
        success_result("bg"),
    );
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        run_with_mailbox(&model, tools, &cancellation, &tool_runtime),
    )
    .await
    .expect("attempt terminates without the detached terminal");

    assert!(matches!(
        result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
    let messages = tool_messages(&result);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].result.status, ToolExecutionStatus::Success);
    let accepted = match &messages[0].result.content[0] {
        ToolResultContent::Json { value } => value.clone(),
        other => panic!("expected JSON, got {other:?}"),
    };
    let execution_id = tool_runtime.background().all_snapshots()[0]
        .execution_id
        .clone();
    assert_eq!(accepted["job_id"], "1000");
    let committed_count = result.messages().len();
    let terminal_events = result
        .event_history
        .iter()
        .filter(|event| matches!(event, RuntimeEvent::AttemptCompleted { .. }))
        .count();

    release_bg.send_replace(true);
    let settled = wait_for_state(
        tool_runtime.background(),
        &execution_id,
        BackgroundLifecycle::Succeeded,
    )
    .await;
    assert_eq!(settled.state, BackgroundLifecycle::Succeeded);
    let batch = mailbox
        .select_pending_batch()
        .expect("select")
        .expect("terminal batch");
    assert_eq!(batch.items().len(), 1);
    assert_eq!(
        batch.items()[0].message().id.as_str(),
        format!("background-{execution_id}-terminal")
    );
    assert_eq!(
        result.messages().len(),
        committed_count,
        "the settled attempt is never altered by the background completion"
    );
    assert_eq!(
        result
            .event_history
            .iter()
            .filter(|event| { matches!(event, RuntimeEvent::AttemptCompleted { .. }) })
            .count(),
        terminal_events,
        "no second terminal event is added to the settled attempt"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn terminal_inbound_before_snapshot_joins_the_batch() {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace_root = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    let tool_runtime = ConversationToolRuntime::new(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &workspace_root,
        dir.path().join("artifacts"),
    )
    .expect("tool runtime");
    let call_fg = scripted("call-fg", "tool-fg", "fg", serde_json::json!({}));
    let call_bg = scripted("call-bg", "tool-bg", "bg", serde_json::json!({}));
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call_fg)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call_fg)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call_fg)[2].clone()),
            FakeStep::Emit(tool_call_events(1, &call_bg)[0].clone()),
            FakeStep::Emit(tool_call_events(1, &call_bg)[1].clone()),
            FakeStep::Emit(tool_call_events(1, &call_bg)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                text: "done".to_owned(),
            }),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let (tool_fg, release_fg) = FakeTool::parking(
        common::tool_policies("fg", "tool-fg", ToolExecutionPolicy::ForegroundOnly),
        success_result("fg"),
    );
    let (tool_bg, release_bg) = FakeTool::parking(
        common::tool_policies("bg", "tool-bg", ToolExecutionPolicy::BackgroundOnly),
        success_result("bg"),
    );
    let mut bg_started = tool_bg.started();
    let mut tools = ToolRegistry::new();
    tool_fg.register(&mut tools);
    tool_bg.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);

    let controller_registry = tool_runtime.background().clone();
    let controller = tokio::spawn(async move {
        await_background_started(&mut bg_started, "bg started").await;
        release_bg.send_replace(true);
        let execution_id = controller_registry
            .all_snapshots()
            .into_iter()
            .next()
            .unwrap()
            .execution_id;
        wait_for_state(
            &controller_registry,
            &execution_id,
            BackgroundLifecycle::Succeeded,
        )
        .await;
        release_fg.send_replace(true);
    });
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        run_with_mailbox(&model, tools, &cancellation, &tool_runtime),
    )
    .await
    .expect("run terminates");
    controller.await.expect("controller task");

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let inbound_in_continuation = requests[1]
        .messages
        .iter()
        .any(|message| matches!(message.as_canonical(), Some(MessageBlock::User(user)) if user.id.as_str() == format!("background-{}-terminal", tool_runtime.background().all_snapshots()[0].execution_id)));
    assert!(
        inbound_in_continuation,
        "the terminal inbound joined the drained batch of the tool turn"
    );
    assert!(matches!(
        result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
}

#[tokio::test]
async fn job_tools_output_and_kill() {
    let fixture = common::native_fixture();
    fixture
        .runtime
        .background()
        .bind_job_owner(
            rustx::runtime::identity::AgentId::new("registry-owner"),
            Vec::new,
        )
        .unwrap();
    let (executor, mut started, _release) = ControlledExecutor::parking(success());
    let registry = fixture.runtime.background().clone();
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("bash"),
            &(Arc::new(executor) as Arc<dyn rustx::tools::executor::ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let outcome = registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .expect("dispatch commits");
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
        panic!("accepted");
    };
    await_background_started(&mut started, "runner started").await;

    let status = common::run_tool(
        &fixture,
        "job_output",
        serde_json::json!({"job_id": "1000"}),
    )
    .await;
    assert_eq!(status.status, ToolExecutionStatus::Success);
    let snapshot = match &status.content[0] {
        ToolResultContent::Json { value } => value.clone(),
        other => panic!("expected JSON, got {other:?}"),
    };
    assert_eq!(snapshot["job"]["id"], "1000");
    assert_eq!(snapshot["job"]["kind"], "bash");
    assert_eq!(snapshot["job"]["status"], "running");

    let cancelled =
        common::run_tool(&fixture, "job_kill", serde_json::json!({"job_id": "1000"})).await;
    assert_eq!(cancelled.status, ToolExecutionStatus::Success);
    let snapshot = match &cancelled.content[0] {
        ToolResultContent::Json { value } => value.clone(),
        other => panic!("expected JSON, got {other:?}"),
    };
    assert_eq!(snapshot["job"]["status"], "cancelled");
    assert_eq!(snapshot["outcome"], "stopped");
    let again = common::run_tool(&fixture, "job_kill", serde_json::json!({"job_id": "1000"})).await;
    assert_eq!(again.status, ToolExecutionStatus::Success);
    let settled = registry
        .wait_until_terminal(&execution_id)
        .await
        .expect("the registry settles the cancellation");
    assert_eq!(settled.state, BackgroundLifecycle::Cancelled);
    let terminal =
        common::run_tool(&fixture, "job_kill", serde_json::json!({"job_id": "1000"})).await;
    let snapshot = match &terminal.content[0] {
        ToolResultContent::Json { value } => value.clone(),
        other => panic!("expected JSON, got {other:?}"),
    };
    assert_eq!(snapshot["outcome"], "already_finished");
    assert_eq!(
        snapshot["job"]["status"], "cancelled",
        "cancel of a terminal is a no-op"
    );
}

#[tokio::test]
async fn job_unknown_and_foreign_ids_fail_normally() {
    let fixture = common::native_fixture();
    fixture
        .runtime
        .background()
        .bind_job_owner(
            rustx::runtime::identity::AgentId::new("registry-owner"),
            Vec::new,
        )
        .unwrap();
    let unknown =
        common::run_tool(&fixture, "job_kill", serde_json::json!({"job_id": "1999"})).await;
    assert!(matches!(unknown.status, ToolExecutionStatus::Failed { .. }));
    let foreign =
        common::run_tool(&fixture, "job_kill", serde_json::json!({"job_id": "1000"})).await;
    assert!(matches!(foreign.status, ToolExecutionStatus::Failed { .. }));
}

#[test]
fn job_control_is_never_background_dispatchable() {
    let fixture = common::native_fixture();
    fixture
        .runtime
        .background()
        .bind_job_owner(
            rustx::runtime::identity::AgentId::new("registry-owner"),
            Vec::new,
        )
        .unwrap();
    let call = ToolCall {
        id: ToolCallId::new("call-x"),
        tool_id: ToolId::new("tool-job_output"),
        name: "job_output".to_owned(),
        arguments: serde_json::json!({"run_in_background": true, "job_id": "1000"}),
        arguments_error: None,
    };
    let outcome = fixture.registry.preflight(&call).expect("preflight");
    assert!(
        matches!(
            outcome,
            rustx::tools::executor::PreflightOutcome::Rejected { .. }
        ),
        "the fixed foreground-only intrinsic rejects background invocation metadata"
    );
}

#[test]
fn agent_status_background_section_rendering() {
    use rustx::context::status::{
        AgentStatus, AgentStatusSection, AgentStatusSectionData, AgentStatusSectionId,
        render_agent_status,
    };
    let background = vec![
        BackgroundExecutionSnapshot {
            job_id: crate::runtime::identity::JobId::new(1000).unwrap(),
            bash: None,
            execution_id: ToolExecutionId::new("exec_215a03ee-2332-70b6-8e2d-634da8066f98"),
            tool_id: std::sync::Arc::new(ToolId::new("tool-bash")),
            tool_name: "bash".into(),
            state: BackgroundLifecycle::Starting,
            progress: None,
            result: None,
        },
        BackgroundExecutionSnapshot {
            job_id: crate::runtime::identity::JobId::new(1001).unwrap(),
            bash: None,
            execution_id: ToolExecutionId::new("exec_20eb7fc0-b69d-7476-8553-c156fdc879c3"),
            tool_id: std::sync::Arc::new(ToolId::new("tool-bash")),
            tool_name: "bash".into(),
            state: BackgroundLifecycle::Running,
            progress: Some(ToolProgress {
                message: Some("compiling workspace".to_owned()),
                completed: None,
                total: None,
            }),
            result: None,
        },
        BackgroundExecutionSnapshot {
            job_id: crate::runtime::identity::JobId::new(1002).unwrap(),
            bash: None,
            execution_id: ToolExecutionId::new("exec_478f38a9-b143-721b-8cd7-16660b763e95"),
            tool_id: std::sync::Arc::new(ToolId::new("tool-grep")),
            tool_name: "grep".into(),
            state: BackgroundLifecycle::Cancelling,
            progress: None,
            result: None,
        },
    ];
    let status = AgentStatus {
        compaction_generation: 0,
        generated_at: utc("2026-08-09T12:00:00Z"),
        sections: vec![
            AgentStatusSection {
                id: AgentStatusSectionId::new("temporal"),
                data: AgentStatusSectionData::Temporal {
                    reasons: vec![rustx_types::context::status::TimeReminderReason::FirstRequest],
                    current_time: utc("2026-08-09T12:00:00Z"),
                    timezone: None,
                },
            },
            AgentStatusSection {
                id: AgentStatusSectionId::new("background_execution"),
                data: AgentStatusSectionData::BackgroundExecution {
                    evidence: rustx_types::context::status::WorkEvidence::default(),
                    executions: background,
                    omitted_count: 0,
                },
            },
        ],
    };
    let ids: Vec<&str> = status
        .sections
        .iter()
        .map(|section| section.id.as_str())
        .collect();
    assert_eq!(ids, vec!["temporal", "background_execution"]);
    let section = &status.sections[1];
    assert_eq!(
        section.id,
        AgentStatusSectionId::new("background_execution")
    );
    let AgentStatusSectionData::BackgroundExecution {
        executions,
        omitted_count,
        ..
    } = &section.data
    else {
        panic!("runtime-owned built-in section data");
    };
    assert_eq!(executions.len(), 3);
    assert_eq!(*omitted_count, 0);
    let rendered = render_agent_status(&status);
    assert!(rendered.contains("Background jobs:"));
    assert!(rendered.contains("- job 1000 | bash | starting"));
    assert!(rendered.contains("- job 1001 | bash | running | compiling workspace"));
    assert!(rendered.contains("- job 1002 | grep | cancelling"));
    assert!(!rendered.contains("BackgroundExecutionSnapshot"));
}

#[tokio::test]
async fn agent_status_active_snapshot_excludes_terminal_entries() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let first = dispatch_to_terminal(&fixture).await;
    let _ = first;
    let (executor, mut started, _release) = ControlledExecutor::parking(success());
    let registry = fixture.registry.clone();
    let prepared = registry
        .prepare_dispatch(
            &background_invocation("grep"),
            &(Arc::new(executor) as Arc<dyn rustx::tools::executor::ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let outcome = registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .expect("dispatch commits");
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = outcome else {
        panic!("accepted");
    };
    await_background_started(&mut started, "runner started").await;
    let active = registry.active_snapshot();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].execution_id, execution_id);
    assert_eq!(active[0].tool_name.as_ref(), "grep");
    assert_eq!(active[0].state, BackgroundLifecycle::Running);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fresh_terminal_inbound_status_shows_remaining_active_tasks() {
    assert_terminal_inbound_status(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_inbound_status_survives_reversed_background_allocation() {
    assert_terminal_inbound_status(true).await;
}

struct OrderedBackgroundAdmission {
    first_started: tokio::sync::watch::Receiver<bool>,
    second_tool: ToolId,
}

impl rustx::agent::lifecycle::PreToolPolicy for OrderedBackgroundAdmission {
    fn evaluate<'a>(
        &'a self,
        view: &'a rustx::agent::lifecycle::PreToolView<'a>,
        _cancellation: &'a rustx::runtime::cancellation::ExecutionCancellation,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<rustx::agent::lifecycle::PreToolDecision, rustx::agent::lifecycle::LifecycleError>,
    > {
        let wait = (view.tool_id == &self.second_tool).then(|| self.first_started.clone());
        Box::pin(async move {
            if let Some(mut first_started) = wait {
                first_started
                    .wait_for(|started| *started)
                    .await
                    .expect("first background executor starts before second admission");
            }
            Ok(rustx::agent::lifecycle::PreToolDecision::Allow)
        })
    }
}

struct AgedJobClock(chrono::DateTime<chrono::Utc>);
impl rustx::context::AgentStatusClock for AgedJobClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.0
    }
}

#[allow(clippy::too_many_lines)]
async fn assert_terminal_inbound_status(reverse_order: bool) {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace_root = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    let tool_runtime = ConversationToolRuntime::new(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &workspace_root,
        dir.path().join("artifacts"),
    )
    .expect("tool runtime");
    let call_b1 = scripted("call-b1", "tool-b1", "b1", serde_json::json!({}));
    let call_b2 = scripted("call-b2", "tool-b2", "b2", serde_json::json!({}));
    let call_batches: &[&[&ScriptedCall]] = if reverse_order {
        &[&[&call_b2], &[&call_b1]]
    } else {
        &[&[&call_b1, &call_b2]]
    };
    let mut script = Vec::new();
    for calls in call_batches {
        let mut generation = vec![FakeStep::Emit(started())];
        for (index, call) in (0_u32..).zip(calls.iter()) {
            generation.extend(
                tool_call_events(index, call)
                    .into_iter()
                    .map(FakeStep::Emit),
            );
        }
        generation.push(FakeStep::Emit(done(ModelFinishReason::ToolCalls)));
        script.push(generation);
    }
    let terminal_inbound_index = script.len() + 1;
    let (model_release_tx, model_release_rx) = support::fake::model_release();
    script.extend([
        vec![
            FakeStep::Emit(started()),
            FakeStep::ParkUntilReleased(model_release_rx),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                text: "turn two".to_owned(),
            }),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                text: "turn three".to_owned(),
            }),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let model = fake_model(script);
    let (tool_b1, release_b1) = FakeTool::parking(
        common::tool_policies("b1", "tool-b1", ToolExecutionPolicy::BackgroundOnly),
        success_result("b1"),
    );
    let (tool_b2, _never_released) = FakeTool::parking(
        common::tool_policies("b2", "tool-b2", ToolExecutionPolicy::BackgroundOnly),
        success_result("b2"),
    );
    let mut started_b1 = tool_b1.started();
    let mut started_b2 = tool_b2.started();
    let mut model_parked = model.parked();
    let lifecycle = rustx::agent::AttemptLifecycle::full_access().with_pre_tool_policy(Arc::new(
        OrderedBackgroundAdmission {
            first_started: if reverse_order {
                started_b2.clone()
            } else {
                started_b1.clone()
            },
            second_tool: ToolId::new(if reverse_order { "tool-b1" } else { "tool-b2" }),
        },
    ));
    let mut tools = ToolRegistry::new();
    tool_b1.register(&mut tools);
    tool_b2.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);

    let controller_registry = tool_runtime.background().clone();
    let controller = tokio::spawn(async move {
        model_parked
            .wait_for(|is_parked| *is_parked)
            .await
            .expect("the second model generation parks");
        await_background_started(&mut started_b1, "b1 started").await;
        await_background_started(&mut started_b2, "b2 started").await;
        if reverse_order {
            assert_eq!(
                controller_registry
                    .all_snapshots()
                    .iter()
                    .map(|task| task.tool_name.as_ref())
                    .collect::<Vec<_>>(),
                ["b2", "b1"],
                "separate call batches and explicit admission fix the reversed allocation order"
            );
        }
        let jobs = controller_registry.all_snapshots();
        assert_eq!(jobs.len(), 2);
        let completed_job = jobs
            .iter()
            .find(|job| job.tool_id.as_ref() == &ToolId::new("tool-b1"))
            .expect("b1 owns a background execution")
            .execution_id
            .clone();
        let active_job = jobs
            .iter()
            .find(|job| job.tool_id.as_ref() == &ToolId::new("tool-b2"))
            .expect("b2 owns a background execution")
            .job_id;
        release_b1.send_replace(true);
        wait_for_state(
            &controller_registry,
            &completed_job,
            BackgroundLifecycle::Succeeded,
        )
        .await;
        model_release_tx.send(true).expect("release the model");
        (completed_job, active_job)
    });
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        let capability = common::capability_lease(tools, &tool_runtime).await;
        let result = AgentExecution::new(
            request(&model),
            capability.into_lease(),
            &cancellation,
            support::default_execution_policy(),
            runtime(&model),
            &tool_runtime,
            lifecycle,
        )
        .expect("conversation identity matches the tool runtime")
        .run()
        .await;
        common::durable_agent_result(result, tool_runtime.durable_store().as_ref())
    })
    .await
    .expect("run terminates");
    let (completed_job, active_job) = controller.await.expect("controller task");

    assert_eq!(model.requests().len(), terminal_inbound_index);
    let mut followup = request(&model);
    followup.attempt_id = rustx::runtime::identity::AttemptId::new("job-followup");
    (followup.conversation, followup.initial_turn_trigger) =
        support::domain_controls::adopt_job_followup(&tool_runtime);
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let clock = Arc::new(AgedJobClock(
        chrono::Utc::now() + chrono::Duration::minutes(11),
    ));
    let continued = AgentExecution::new(
        followup,
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        support::context_runtime_with_status(
            &model,
            Some(rustx::context::AgentStatusEngine::new(
                rustx::context::AgentStatusConfig::default(),
                clock,
            )),
        ),
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .unwrap()
    .run()
    .await;
    assert!(
        matches!(continued.outcome, AttemptOutcome::Completed { .. }),
        "{:?}",
        continued.outcome
    );
    let requests = model.requests();
    assert_eq!(requests.len(), terminal_inbound_index + 1);
    for continuation in &requests[1..terminal_inbound_index] {
        assert!(!continuation.messages.iter().any(|message| {
            matches!(
                message.as_canonical(),
                Some(MessageBlock::User(user))
                    if matches!(
                        &user.kind,
                        rustx::message::types::InboundKind::Context(
                            rustx::message::types::ContextKind::AgentStatus(metadata)
                        ) if metadata.contains(rustx::context::AgentStatusModuleId::Background)
                    )
            )
        }));
    }
    let terminal_inbound = &requests[terminal_inbound_index];
    let status = terminal_inbound
        .messages
        .iter()
        .find_map(|message| match message.as_canonical() {
            Some(MessageBlock::User(user))
                if matches!(
                    &user.kind,
                    rustx::message::types::InboundKind::Context(
                        rustx::message::types::ContextKind::AgentStatus(metadata)
                    ) if metadata.contains(rustx::context::AgentStatusModuleId::Background)
                ) =>
            {
                user.content.first().and_then(|content| match content {
                    rustx::message::types::UserContentBlock::Text(text) => Some(text.text.clone()),
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("fresh terminal inbound carries Agent Status");
    assert!(
        status.contains(&format!("job {active_job} |")) && status.contains("running 11 min"),
        "the remaining active task appears"
    );
    assert!(
        !status.contains(&format!(
            "job {} |",
            tool_runtime
                .background()
                .snapshot(&completed_job)
                .unwrap()
                .job_id
        )),
        "the terminal task is excluded"
    );
    assert!(
        !status.contains("Current time:"),
        "the initial Time is still visible"
    );
    let initial = requests[0]
        .messages
        .iter()
        .find_map(|message| message.as_canonical()?.agent_status_metadata())
        .unwrap();
    assert!(initial.contains(rustx::context::AgentStatusModuleId::Time));
    assert!(
        terminal_inbound
            .messages
            .iter()
            .any(|message| matches!(message.as_canonical(), Some(MessageBlock::User(user)) if user.id.as_str() == format!("background-{completed_job}-terminal"))),
        "the terminal inbound waited for the next batch"
    );
    assert!(matches!(
        result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreground_tool_continuation_reuses_initial_time() {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace_root = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    let tool_runtime = ConversationToolRuntime::new(
        ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
        &workspace_root,
        dir.path().join("artifacts"),
    )
    .expect("tool runtime");
    let call = scripted("call-1", "tool-alpha", "alpha", serde_json::json!({}));
    let model = fake_model(vec![
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(tool_call_events(0, &call)[0].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[1].clone()),
            FakeStep::Emit(tool_call_events(0, &call)[2].clone()),
            FakeStep::Emit(done(ModelFinishReason::ToolCalls)),
        ],
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                text: "done".to_owned(),
            }),
            FakeStep::Emit(done(ModelFinishReason::Stop)),
        ],
    ]);
    let tool = FakeTool::new(
        common::tool_policies("alpha", "tool-alpha", ToolExecutionPolicy::ForegroundOnly),
        success_result("ok"),
    );
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let _result = tokio::time::timeout(
        Duration::from_secs(10),
        run_with_mailbox(&model, tools, &cancellation, &tool_runtime),
    )
    .await
    .expect("run terminates");
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let status_ids = requests
        .iter()
        .map(|request| {
            request
                .messages
                .iter()
                .filter_map(|message| {
                    let block = message.as_canonical()?;
                    block.is_agent_status().then(|| block.id().clone())
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(status_ids[0].len(), 1);
    assert_eq!(status_ids[0], status_ids[1]);
}

#[test]
fn background_status_accounting() {
    use rustx::context::engine::ContextConfig;
    use rustx::context::status::{
        AgentStatus, AgentStatusSection, AgentStatusSectionData, AgentStatusSectionId,
        render_agent_status,
    };
    use rustx::context::tokens::DefaultTokenEstimator;
    use rustx::context::{ContextEngine, TokenEstimator as _};
    let estimator: Arc<dyn rustx::context::TokenEstimator> = Arc::new(DefaultTokenEstimator);
    let engine = ContextEngine::new(
        ContextConfig {
            context_window_tokens: 10_000,
            reserve_tokens: 0,
            keep_recent_tokens: 100,
        },
        estimator,
    )
    .expect("engine");
    let rendered = render_agent_status(&AgentStatus {
        compaction_generation: 0,
        generated_at: utc("2026-08-09T12:00:00Z"),
        sections: vec![
            AgentStatusSection {
                id: AgentStatusSectionId::new("temporal"),
                data: AgentStatusSectionData::Temporal {
                    reasons: vec![rustx_types::context::status::TimeReminderReason::FirstRequest],
                    current_time: utc("2026-08-09T12:00:00Z"),
                    timezone: None,
                },
            },
            AgentStatusSection {
                id: AgentStatusSectionId::new("background_execution"),
                data: AgentStatusSectionData::BackgroundExecution {
                    evidence: rustx_types::context::status::WorkEvidence::default(),
                    executions: vec![BackgroundExecutionSnapshot {
                        job_id: crate::runtime::identity::JobId::new(1003).unwrap(),
                        bash: None,
                        execution_id: ToolExecutionId::new(
                            "exec_215a03ee-2332-70b6-8e2d-634da8066f98",
                        ),
                        tool_id: std::sync::Arc::new(ToolId::new("tool-bash")),
                        tool_name: "bash".into(),
                        state: BackgroundLifecycle::Running,
                        progress: None,
                        result: None,
                    }],
                    omitted_count: 0,
                },
            },
        ],
    });
    let with_status = engine.build_projection_input(
        rustx::conversation::SurfaceRevision::INITIAL,
        vec![].into(),
        &[],
        None,
        &rendered,
    );
    let without_status = engine.build_projection_input(
        rustx::conversation::SurfaceRevision::INITIAL,
        vec![].into(),
        &[],
        None,
        "",
    );
    assert_ne!(
        with_status.fingerprint(),
        without_status.fingerprint(),
        "the background section changes the projection fingerprint"
    );
    let tools: Vec<rustx::tools::types::ModelToolDefinition> = Vec::new();
    let estimator = DefaultTokenEstimator;
    assert!(
        estimator.estimate_selected(
            &with_status.messages,
            &with_status.effective_system_prompt,
            &tools
        ) > estimator.estimate_selected(
            &without_status.messages,
            &without_status.effective_system_prompt,
            &tools
        ),
        "the background section participates in the full request estimate"
    );
    assert_eq!(
        estimator.estimate_selected(&with_status.messages, "", &[]),
        estimator.estimate_selected(&without_status.messages, "", &[]),
        "keep_recent_tokens is unaffected by the status size"
    );
    assert_eq!(
        estimator.estimate_conversation_input(&[]),
        estimator.estimate_selected(&without_status.messages, "", &[]),
    );
}

struct SettlementOnlyExecutor {
    started: tokio::sync::watch::Sender<bool>,
    result: ToolExecutionResult,
}

impl ToolExecutor for SettlementOnlyExecutor {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let result = self.result.clone();
        ToolExecutionHandle::new(
            Box::pin(async move {
                self.started.send_replace(true);
                std::future::pending().await
            }),
            Box::pin(async move {
                context.cancellation.cancelled().await;
                match result.status {
                    ToolExecutionStatus::OutcomeUnknown { detail } => {
                        rustx::tools::executor::ToolSettlement::Unconfirmed { detail }
                    }
                    _ => rustx::tools::executor::ToolSettlement::Confirmed(result),
                }
            }),
        )
    }
    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

#[tokio::test]
async fn issue206_background_consumes_typed_settlement_without_completion() {
    for with_sink in [false, true] {
        for (status, expected) in [
            (ToolExecutionStatus::Success, BackgroundLifecycle::Succeeded),
            (
                ToolExecutionStatus::Failed {
                    error: "timeout cancelled aborted".into(),
                },
                BackgroundLifecycle::Failed,
            ),
            (
                ToolExecutionStatus::Denied {
                    reason: "policy".into(),
                },
                BackgroundLifecycle::Denied,
            ),
            (cancelled().status, BackgroundLifecycle::Cancelled),
            (ToolExecutionStatus::TimedOut, BackgroundLifecycle::TimedOut),
            (
                ToolExecutionStatus::OutcomeUnknown {
                    detail: "dispatched external effect".into(),
                },
                BackgroundLifecycle::OutcomeUnknown,
            ),
        ] {
            let fixture = background_fixture_with_sink(
                "conv_1dd9f9ed-fd1d-725a-891a-4defef22e7c3",
                with_sink,
            );
            let (started, mut started_rx) = tokio::sync::watch::channel(false);
            let mut result = success();
            result.status = status;
            let executor: Arc<dyn ToolExecutor> = Arc::new(SettlementOnlyExecutor {
                started,
                result: result.clone(),
            });
            let prepared = fixture
                .registry
                .prepare_dispatch(
                    &background_invocation("probe"),
                    &executor,
                    rustx::tools::environment::ToolEnvironment::new(),
                )
                .expect("prepare");
            let BackgroundDispatchOutcome::Accepted { execution_id, .. } = fixture
                .registry
                .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
                .expect("commit")
            else {
                panic!("accepted");
            };
            await_background_started(&mut started_rx, "split completion started").await;
            let _ = fixture.registry.cancel(&execution_id);
            let _ = fixture.registry.cancel(&execution_id);
            let terminal = tokio::time::timeout(
                Duration::from_secs(5),
                fixture.registry.wait_until_terminal(&execution_id),
            )
            .await
            .expect("settlement does not await completion")
            .expect("terminal snapshot");
            assert_eq!(terminal.state, expected);
            assert_eq!(
                terminal.result.as_ref().expect("typed result").status,
                result.status
            );
            fixture.registry.finish(&execution_id, &success());
            let _ = fixture.registry.cancel(&execution_id);
            assert_eq!(fixture.registry.snapshot(&execution_id), Some(terminal));
            let batch = fixture
                .mailbox
                .select_pending_batch()
                .expect("mailbox")
                .expect("terminal inbound");
            assert_eq!(batch.items().len(), 1, "one absorbing terminal publication");
            let json = serde_json::to_string(batch.items()[0].message()).expect("terminal JSON");
            assert!(json.contains(expected.name()));
        }
    }
}

struct PanickingBackgroundExecutor;
impl ToolExecutor for PanickingBackgroundExecutor {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async { panic!("scripted detached panic") }),
            context.cancellation,
        )
    }
    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

#[tokio::test]
async fn issue206_background_panic_keeps_registry_settlement_authority() {
    let fixture = background_fixture("conv_0e9a0f41-2abd-7359-af86-d5779b62d671");
    let executor: Arc<dyn ToolExecutor> = Arc::new(PanickingBackgroundExecutor);
    let prepared = fixture
        .registry
        .prepare_dispatch(
            &background_invocation("panic"),
            &executor,
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = fixture
        .registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .expect("commit")
    else {
        panic!("accepted");
    };
    let terminal = tokio::time::timeout(
        Duration::from_secs(5),
        fixture.registry.wait_until_terminal(&execution_id),
    )
    .await
    .expect("panic must not orphan the record")
    .expect("terminal");
    assert_eq!(terminal.state, BackgroundLifecycle::OutcomeUnknown);
    assert_eq!(
        fixture.registry.active_snapshot(),
        [] as [crate::tools::background::BackgroundExecutionSnapshot; 0]
    );
    fixture.registry.finish(&execution_id, &success());
    assert_eq!(fixture.registry.snapshot(&execution_id), Some(terminal));
    assert_eq!(
        fixture
            .mailbox
            .select_pending_batch()
            .expect("mailbox")
            .expect("terminal inbound")
            .items()
            .len(),
        1
    );
}

#[tokio::test]
async fn bash_presentation_survives_background_start_and_terminal_snapshot() {
    let fixture = background_fixture("conv_a9bc338b-2024-7ff5-80df-2691024cd19d");
    let (executor, mut started, release) = ControlledExecutor::parking(success());
    let mut invocation = background_invocation("bash");
    invocation.arguments =
        serde_json::json!({"command":"printf authoritative", "description":"Inspect <safely>"});
    let registry = &fixture.registry;
    let prepared = registry
        .prepare_dispatch(
            &invocation,
            &(Arc::new(executor) as Arc<dyn ToolExecutor>),
            rustx::tools::environment::ToolEnvironment::new(),
        )
        .unwrap();
    let BackgroundDispatchOutcome::Accepted { execution_id, .. } = registry
        .commit_dispatch(prepared, &rustx::runtime::CancellationSignal::new())
        .unwrap()
    else {
        panic!("accepted")
    };
    await_background_started(&mut started, "native metadata has one owner").await;
    let running = registry.snapshot(&execution_id).unwrap();
    let bash = running.bash.as_ref().unwrap();
    assert_eq!(bash.command, "printf authoritative");
    assert_eq!(bash.description.as_deref(), Some("Inspect <safely>"));
    release.send_replace(true);
    wait_for_state(registry, &execution_id, BackgroundLifecycle::Succeeded).await;
    let terminal = registry.snapshot(&execution_id).unwrap();
    assert_eq!(terminal.bash, running.bash);
    assert_eq!(terminal.result.as_deref(), Some(&success()));
    let restored: BackgroundExecutionSnapshot =
        serde_json::from_value(serde_json::to_value(&terminal).unwrap()).unwrap();
    assert_eq!(restored, terminal);
}

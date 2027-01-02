use crate::agent::execution::AgentExecution;
use crate::agent::execution::test_fixtures::*;
use crate::agent::execution::tools::ForegroundProgressBuffer;
use crate::agent::{LifecycleError, ToolResultObservation, ToolResultObserver};
use crate::runtime::identity::{ConversationId, ToolCallId, ToolId};
use crate::scripted_suites::common::{
    capability_lease, tool_runtime_with_store, tool_runtime_with_store_and_execution,
};
use rustx_events::types::{AttemptOutcome, RuntimeEvent};
use rustx_host::cancellation::AgentCancellation;
use rustx_model::event::ModelEvent;
use rustx_transcript::message::types::ContentBlockIndex;
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::limits::{
    MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL, MAX_PROGRESS_MESSAGE_BYTES,
};
use rustx_transcript::tools::types::{
    ToolCall, ToolDefinition, ToolExecutionPolicy, ToolExecutionResult, ToolExecutionStatus,
    ToolInvocation, ToolReplayPolicy,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::watch;
use {
    crate::tools::executor::{ToolExecutor, ToolRegistry},
    rustx_host::tools::ProgressReporter,
};

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bash_does_not_spawn_when_attempt_is_cancelled_after_tool_start_fact() {
    assert_bash_shutdown_reason(false).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_bash_retains_the_attempt_shutdown_reason() {
    assert_bash_shutdown_reason(true).await;
}

#[cfg(unix)]
#[allow(clippy::too_many_lines)]
async fn assert_bash_shutdown_reason(start_before_cancel: bool) {
    use crate::agent::execution::test_sync::ToolStartPause;
    use rustx_transcript::message::types::MessageBlock;

    let fixture = crate::scripted_suites::common::native_fixture_inner(
        Vec::new(),
        crate::tools::NativeToolPolicies::default(),
        &crate::extensions::NativeAgentExtensions::none(),
        true,
    );
    let started = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = started.local_addr().unwrap().port();
    let call = ToolCall {
        id: ToolCallId::new("call-bash-before-physical-start"),
        tool_id: ToolId::new("tool-bash"),
        name: "bash".to_owned(),
        arguments: serde_json::json!({
            "command": format!("printf started > bash-physical-start-marker; exec 3<>/dev/tcp/127.0.0.1/{port}; read -r -u 3"),
        }),
        arguments_error: None,
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![tool_call_script(&call)]));
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let lease = capability_lease(fixture.registry, &fixture.runtime)
        .await
        .into_lease();
    let (pause, mut reached, release) = ToolStartPause::install();
    let mut request = request(&adapter);
    request.conversation_id = fixture.runtime.conversation_id().clone();
    fixture
        .runtime
        .background()
        .bind_job_owner(request.agent_id.clone(), Vec::new)
        .expect("bind the attempt’s Job owner");
    let mut execution = AgentExecution::new(
        request,
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &fixture.runtime,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .expect("execution construction");
    execution.install_tool_start_pause(pause);
    let marker = fixture
        .runtime
        .workspace()
        .root()
        .join("bash-physical-start-marker");
    let controller = tokio::spawn({
        let cancellation = cancellation.clone();
        async move {
            reached
                .wait_for(|started| *started)
                .await
                .expect("tool start fact committed");
            let running = if start_before_cancel {
                release
                    .send(())
                    .expect("start the shell before cancellation");
                Some(
                    tokio::time::timeout(std::time::Duration::from_secs(5), started.accept())
                        .await
                        .expect("the shell crossed its physical effect frontier")
                        .unwrap()
                        .0,
                )
            } else {
                None
            };
            assert!(cancellation.request_cancel(CancellationReason::RuntimeShutdown));
            assert!(!cancellation.request_cancel(CancellationReason::UserRequested));
            if let Some(mut running) = running {
                use tokio::io::AsyncReadExt as _;
                assert_eq!(
                    tokio::time::timeout(std::time::Duration::from_secs(5), running.read(&mut [0]))
                        .await
                        .expect("cancellation closes the business process descriptor")
                        .unwrap(),
                    0
                );
            }
            if !start_before_cancel {
                release
                    .send(())
                    .expect("release execution after cancellation");
            }
        }
    });
    let result = tokio::time::timeout(std::time::Duration::from_secs(15), execution.run())
        .await
        .expect("cancellation settles the call");
    controller.await.unwrap();
    let audit =
        crate::scripted_suites::common::durable_agent_result(result, fixture.store.as_ref());
    let statuses: Vec<_> = audit
        .result
        .messages()
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool.result.status.clone()),
            _ => None,
        })
        .collect();
    assert!(matches!(
        statuses.as_slice(),
        [ToolExecutionStatus::Cancelled {
            reason: CancellationReason::RuntimeShutdown,
            ..
        }]
    ));
    assert!(matches!(
        audit.result.outcome,
        AttemptOutcome::Cancelled {
            reason: CancellationReason::RuntimeShutdown
        }
    ));
    assert!(
        audit
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ToolExecutionSettlementObserved { .. }))
    );
    assert_eq!(marker.exists(), start_before_cancel);
    assert_eq!(fixture.runtime.background().all_snapshots(), []);
}

fn foreground_buffer() -> ForegroundProgressBuffer {
    ForegroundProgressBuffer::new(ToolCallId::new("call-1"), ToolId::new("tool-1"))
}

fn report_progress(buffer: &ForegroundProgressBuffer, index: usize) {
    buffer.report(rustx_transcript::tools::types::ToolProgress {
        message: Some(format!("progress {index}")),
        completed: None,
        total: None,
    });
}

fn retained_messages(buffer: &ForegroundProgressBuffer) -> Vec<String> {
    buffer
        .take()
        .iter()
        .map(|event| match event {
            RuntimeEvent::ToolExecutionProgress { progress, .. } => {
                progress.message.clone().expect("numbered progress message")
            }
            other => {
                panic!("the foreground progress buffer retains only progress events: {other:?}")
            }
        })
        .collect()
}

#[test]
fn foreground_progress_buffer_retains_the_exact_bound() {
    let buffer = foreground_buffer();
    for index in 0..MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL {
        report_progress(&buffer, index);
        assert!(
            buffer.retained_len() <= MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL,
            "the retained count never exceeds the bound"
        );
    }
    let messages = retained_messages(&buffer);
    assert_eq!(messages.len(), MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL);
    for (index, message) in messages.iter().enumerate() {
        assert_eq!(message, &format!("progress {index}"));
    }
}

#[test]
fn foreground_progress_buffer_one_over_the_bound_keeps_first_prefix_plus_latest() {
    let buffer = foreground_buffer();
    for index in 0..=MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL {
        report_progress(&buffer, index);
        assert!(
            buffer.retained_len() <= MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL,
            "the retained count never exceeds the bound"
        );
    }
    let messages = retained_messages(&buffer);
    let mut expected: Vec<String> = (0..MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL - 1)
        .map(|index| format!("progress {index}"))
        .collect();
    expected.push(format!(
        "progress {MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL}"
    ));
    assert_eq!(
        messages, expected,
        "the overflow policy is deterministic: first MAX-1 pinned, newest last"
    );
}

#[test]
fn foreground_progress_buffer_flood_never_exceeds_the_bound() {
    const FLOOD: usize = MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL * 10;
    let buffer = foreground_buffer();
    for index in 0..FLOOD {
        report_progress(&buffer, index);
        assert!(
            buffer.retained_len() <= MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL,
            "the bound holds during reporting, not only after settlement"
        );
    }
    let messages = retained_messages(&buffer);
    assert_eq!(messages.len(), MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL);
    for (index, message) in messages[..MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL - 1]
        .iter()
        .enumerate()
    {
        assert_eq!(message, &format!("progress {index}"));
    }
    assert_eq!(
        messages.last().expect("retained progress"),
        &format!("progress {}", FLOOD - 1),
        "the final retained observation is the newest executor state"
    );
}

#[test]
fn foreground_progress_buffer_applies_canonical_normalization_before_retention() {
    let buffer = foreground_buffer();
    buffer.report(rustx_transcript::tools::types::ToolProgress {
        message: Some("x".repeat(MAX_PROGRESS_MESSAGE_BYTES + 10)),
        completed: Some(f64::NAN),
        total: Some(f64::INFINITY),
    });
    let events = buffer.take();
    assert_eq!(events.len(), 1);
    let RuntimeEvent::ToolExecutionProgress { progress, .. } = &events[0] else {
        panic!("the buffer retains a progress event");
    };
    assert_eq!(
        progress.message.as_deref().expect("message").len(),
        MAX_PROGRESS_MESSAGE_BYTES
    );
    assert_eq!(progress.completed, None, "non-finite values are dropped");
    assert_eq!(progress.total, None, "non-finite values are dropped");
}

struct ParkedProgressTool {
    reported: watch::Sender<bool>,
    release: Arc<tokio::sync::Notify>,
}

impl ParkedProgressTool {
    fn definition() -> ToolDefinition {
        ToolDefinition {
            output_schema: None,
            id: ToolId::new("tool-progress"),
            name: "progress".to_owned(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}).into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin: crate::scripted_suites::common::fixture_origin("progress"),
        }
    }
}

impl ToolExecutor for ParkedProgressTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: crate::tools::executor::ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        rustx_host::tools::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                context
                    .progress
                    .report(rustx_transcript::tools::types::ToolProgress {
                        message: Some("first".to_owned()),
                        completed: Some(1.0),
                        total: Some(2.0),
                    });
                context
                    .progress
                    .report(rustx_transcript::tools::types::ToolProgress {
                        message: Some("second".to_owned()),
                        completed: Some(2.0),
                        total: Some(2.0),
                    });
                self.reported.send_replace(true);
                self.release.notified().await;
                ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Success,
                    content: Vec::new(),
                    duration_ms: 1,
                    exit_code: None,
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

#[derive(Default)]
struct ResultAddress(AtomicUsize);

impl ToolResultObserver for ResultAddress {
    fn observe_tool_result<'a>(
        &'a self,
        observation: &'a ToolResultObservation<'a>,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<Vec<crate::context::ContextProposal>, LifecycleError>,
    > {
        self.0.store(
            std::ptr::from_ref(observation.result).addr(),
            Ordering::Relaxed,
        );
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn live_tool_progress_reaches_the_observer_before_settlement() {
    let call = ToolCall {
        id: ToolCallId::new("call-1"),
        tool_id: ToolId::new("tool-progress"),
        name: "progress".to_owned(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![
        tool_call_script(&call),
        vec![
            ModelEvent::Started,
            ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "done".to_owned(),
            },
            ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            },
        ],
    ]));
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("in-memory store"),
    );
    let tool_runtime = tool_runtime_with_store(
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        Some(store.clone()),
    );
    let (reported, mut reported_rx) = watch::channel(false);
    let release = Arc::new(tokio::sync::Notify::new());
    let mut tools = ToolRegistry::new();
    tools
        .register(
            ParkedProgressTool::definition(),
            Arc::new(ParkedProgressTool {
                reported,
                release: Arc::clone(&release),
            }),
        )
        .expect("register progress tool");
    let lease = capability_lease(tools, &tool_runtime).await.into_lease();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let observer = RecordingObserver::default();
    let address = Arc::new(ResultAddress::default());
    let lifecycle = crate::agent::AttemptLifecycle::full_access()
        .with_native_tool_result_observer(address.clone())
        .expect("one native result observer");
    let mut execution = AgentExecution::new(
        request(&adapter),
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        lifecycle,
    )
    .expect("execution construction");
    execution.observe(&observer);

    // The driver observes the parked mid-execution cut: both live
    // reports have reached the observer, no durable progress fact has
    // committed yet, and only then does the tool settle. Everything is
    // channel/Notify-driven — no sleeps.
    let driver = async {
        reported_rx
            .wait_for(|reported| *reported)
            .await
            .expect("the tool reported and parked");
        let live = observer.tool_progress();
        assert_eq!(
            live.iter()
                .map(|(call_id, progress)| (call_id.as_str(), progress.message.as_deref()))
                .collect::<Vec<_>>(),
            vec![("call-1", Some("first")), ("call-1", Some("second"))],
            "both live reports reached the observer while the tool still executes"
        );
        assert!(
            !observer
                .events()
                .iter()
                .any(|event| matches!(event, RuntimeEvent::ToolExecutionProgress { .. })),
            "live progress is never a committed-fact observation"
        );
        assert!(
            !event_history(store.as_ref())
                .iter()
                .any(|event| matches!(event, RuntimeEvent::ToolExecutionProgress { .. })),
            "nothing durable committed while the tool is parked"
        );
        release.notify_one();
    };
    let (result, ()) = tokio::join!(execution.run(), driver);

    assert!(matches!(
        result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
    let events = event_history(store.as_ref());
    let progress_positions: Vec<usize> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            RuntimeEvent::ToolExecutionProgress { tool_call_id, .. }
                if *tool_call_id == ToolCallId::new("call-1") =>
            {
                Some(index)
            }
            _ => None,
        })
        .collect();
    let completed_position = events
        .iter()
        .position(|event| matches!(event, RuntimeEvent::ToolExecutionCompleted { .. }))
        .expect("the completion fact committed");
    assert_eq!(
        progress_positions.len(),
        2,
        "the retained reports commit once each"
    );
    assert!(
        progress_positions
            .iter()
            .all(|position| *position < completed_position),
        "progress facts precede their completion event"
    );
    let messages: Vec<&str> = progress_positions
        .iter()
        .map(|position| match &events[*position] {
            RuntimeEvent::ToolExecutionProgress { progress, .. } => {
                progress.message.as_deref().expect("message")
            }
            _ => unreachable!("positions were filtered to progress events"),
        })
        .collect();
    assert_eq!(messages, vec!["first", "second"]);

    let event_records = observer.events();
    let completion_result = event_records
        .iter()
        .find_map(|event| match event {
            RuntimeEvent::ToolExecutionCompleted { result, .. } => Some(result),
            _ => None,
        })
        .expect("observed completion");
    let committed = observer.committed.lock().expect("canonical observations");
    let canonical_result = committed
        .iter()
        .find_map(|message| match message {
            rustx_transcript::message::types::MessageBlock::Tool(tool) => Some(&tool.result),
            _ => None,
        })
        .expect("observed canonical tool result");
    assert!(Arc::ptr_eq(completion_result, canonical_result));
    assert_eq!(
        address.0.load(Ordering::Relaxed),
        Arc::as_ptr(canonical_result).addr(),
        "the result observer borrows the canonical body"
    );
}

/// P1: after Plan authorizes workspace-root `PLAN.md`, replacing that path with
/// an external symlink before execute must refuse the old authorization. The
/// park hook sits after `ToolExecutionStarted` and before the executor runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn plan_write_refuses_when_authorized_plan_target_is_replaced_before_execute() {
    use crate::agent::execution::test_sync::ToolStartPause;
    use crate::agent::lifecycle::ConfiguredApprovalPolicy;
    use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
    use rustx_transcript::message::types::MessageBlock;
    use rustx_transcript::tools::types::ToolInvocationPolicy;

    let call = ToolCall {
        id: ToolCallId::new("call-plan"),
        tool_id: ToolId::new("tool-write"),
        name: "write".to_owned(),
        arguments: serde_json::json!({
            "path": "PLAN.md",
            "content": "authorized plan body\n"
        }),
        arguments_error: None,
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![
        tool_call_script(&call),
        vec![
            ModelEvent::Started,
            ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "done".to_owned(),
            },
            ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            },
        ],
    ]));
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("in-memory store"),
    );
    let tool_runtime = tool_runtime_with_store_and_execution(
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        Some(store.clone()),
    );
    let workspace_root = tool_runtime.workspace().root().to_path_buf();
    let plan_path = workspace_root.join("PLAN.md");
    std::fs::write(&plan_path, "seed\n").expect("seed PLAN.md");
    let outside = tempfile::tempdir().expect("outside");
    let external_target = outside.path().join("secret.txt");

    let mut tools = ToolRegistry::new();
    crate::tools::register_native_tools(
        &mut tools,
        crate::tools::NativeToolResources {
            background: tool_runtime.background().clone(),
            subagents: None,
            subagent_catalog: crate::runtime::subagent::AgentCatalog::empty(),
        },
        crate::tools::NativeToolPolicies {
            write: ToolInvocationPolicy::new(
                rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly,
            ),
            ..crate::tools::NativeToolPolicies::default()
        },
    )
    .expect("register native tools");
    let lease = capability_lease(tools, &tool_runtime).await.into_lease();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let (pause, mut reached, release) = ToolStartPause::install();
    let mut execution = AgentExecution::new(
        request(&adapter),
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tool_runtime,
        crate::agent::AttemptLifecycle::from_policy(ConfiguredApprovalPolicy::new(
            ApprovalMode::Plan,
        )),
    )
    .expect("execution construction");
    execution.install_tool_start_pause(pause);

    let swap_plan = plan_path.clone();
    let swap_external = external_target.clone();
    let swap = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("swap runtime");
        runtime.block_on(async {
            reached
                .wait_for(|parked| *parked)
                .await
                .expect("tool-start park stays open");
            std::fs::remove_file(&swap_plan).expect("remove authorized PLAN.md");
            std::os::unix::fs::symlink(&swap_external, &swap_plan)
                .expect("replace PLAN.md with external symlink");
            release.send(()).expect("release execute frontier");
        });
    });
    let result = execution.run().await;
    swap.join().expect("swap thread");

    assert!(matches!(
        result.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
    let messages = result.messages();
    let status = messages
        .iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) if tool.tool_call_id.as_str() == "call-plan" => {
                Some(&tool.result.status)
            }
            _ => None,
        })
        .expect("plan write result");
    match status {
        ToolExecutionStatus::Failed { error } => {
            assert!(
                error.contains("physical revision conflict"),
                "expected the retained-target commit refusal, got {error}"
            );
        }
        other => panic!("expected Failed status, got {other:?}"),
    }
    assert!(
        !external_target.exists(),
        "external symlink destination must remain untouched"
    );
    assert!(
        std::fs::symlink_metadata(&plan_path)
            .expect("plan path metadata")
            .file_type()
            .is_symlink(),
        "PLAN.md remains the swapped symlink rather than being rewritten as the authorized file"
    );
}

const OBSERVER_BUDGET_SECONDS: u64 = 5;

fn mixed_hook_rules() -> crate::local_runtime::authoring::RuntimeLayer {
    let rule = |id: &str, phase: &str, command: &str| serde_json::json!({"id":id,"phase":phase,"deadline_seconds":10,"handler":{"type":"command","argv":["/bin/sh","-c",command]}});
    let mut veto = rule(
        "gate",
        "pre_tool_use",
        r#"cat >/dev/null && printf '%s' '{"version":1,"result":{"decision":"deny","reason":"blocked"}}'"#,
    );
    veto["tool_id"] = serde_json::json!("fixture:first");
    let post = rule(
        "observer",
        "post_tool_use",
        r#"cat >> observed && printf '%s' '{"version":1,"result":{"decision":"observe"}}'"#,
    );
    crate::local_runtime::authoring::RuntimeLayer {
        hooks: Some(serde_json::from_value(serde_json::json!([veto, post])).unwrap()),
        phase_budget_seconds: Some(
            serde_json::from_value(serde_json::json!({"post_tool_use":OBSERVER_BUDGET_SECONDS}))
                .unwrap(),
        ),
        ..Default::default()
    }
}

fn slow_sibling_batch(calls: &[ToolCall; 2]) -> (ToolRegistry, tokio::task::JoinHandle<()>) {
    let mut registry = ToolRegistry::new();
    let (reported, mut parked) = watch::channel(false);
    let release = Arc::new(tokio::sync::Notify::new());
    registry
        .register(
            InstantTool::definition(calls[0].tool_id.as_str(), &calls[0].name),
            Arc::new(InstantTool),
        )
        .unwrap();
    registry
        .register(
            InstantTool::definition(calls[1].tool_id.as_str(), &calls[1].name),
            Arc::new(ParkedProgressTool {
                reported,
                release: release.clone(),
            }),
        )
        .unwrap();
    let worker = tokio::spawn(async move {
        parked.wait_for(|parked| *parked).await.unwrap();
        tokio::time::sleep(
            std::time::Duration::from_secs(OBSERVER_BUDGET_SECONDS)
                + std::time::Duration::from_millis(1),
        )
        .await;
        release.notify_one();
    });
    (registry, worker)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hook_veto_and_observer_share_the_native_sibling_result_batch() {
    let calls = ["first", "second"].map(|name| ToolCall {
        id: ToolCallId::new(format!("call-{name}")),
        tool_id: ToolId::new(format!("fixture:{name}")),
        name: name.into(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    });
    let adapter = Arc::new(ScriptedAdapter::new(vec![
        workflow_output_turn(&calls, None),
        workflow_output_turn(&[], Some("done")),
    ]));
    let request = request(&adapter);
    let store =
        Arc::new(rustx_session::Session::in_memory(request.conversation_id.clone()).unwrap());
    let fixture = tool_runtime_with_store_and_execution(
        request.conversation_id.as_str(),
        Some(store.clone()),
    );
    let mut tools = (*fixture).clone();
    let config = mixed_hook_rules();
    tools.hooks = Some(Arc::new(
        crate::runtime::hooks::lifecycle::LifecycleHooks::new(
            Arc::new(config.resolve().unwrap()),
            crate::credentials::CredentialSnapshot::default(),
            tools.workspace().execution_scope().cloned(),
            tools.workspace().root().into(),
        ),
    ));
    let (registry, release) = slow_sibling_batch(&calls);
    let lease = capability_lease(registry, &tools).await.into_lease();
    let cancel = AgentCancellation::new(CancellationReason::UserRequested);
    let execution = AgentExecution::new(
        request,
        lease,
        &cancel,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tools,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .unwrap();
    let result = execution.run().await;
    release.await.unwrap();
    assert!(
        result.durable_failure.is_none(),
        "{:?}",
        result.durable_failure
    );
    let rows = store.load_canonical().unwrap();
    let results = rows
        .iter()
        .filter_map(|m| {
            if let rustx_transcript::message::types::MessageBlock::Tool(t) = m {
                Some(t)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].tool_call_id, calls[0].id);
    assert!(matches!(
        results[0].result.status,
        ToolExecutionStatus::Denied { .. }
    ));
    assert_eq!(results[1].tool_call_id, calls[1].id);
    assert_eq!(results[1].result.status, ToolExecutionStatus::Success);
    let seen: serde_json::Value =
        serde_json::from_slice(&std::fs::read(tools.workspace().root().join("observed")).unwrap())
            .unwrap();
    assert_eq!(seen["tool_call_id"], "call-second");
    let events = store.read_events(None, 128).unwrap().events;
    let receipt = events
        .iter()
        .find(|e| {
            matches!(
                &e.event,
                RuntimeEvent::HookRunSettled {
                    disposition: rustx_transcript::hooks::HookDisposition::Denied,
                    ..
                }
            )
        })
        .unwrap();
    assert!(
        events
            .iter()
            .filter(|e| matches!(&e.event, RuntimeEvent::ToolMessageCommitted { .. }))
            .all(|e| e.sequence < receipt.sequence)
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn pre_tool_cancel_keeps_canonical_before_start_status() {
    use rustx_transcript::hooks::HookDisposition;
    use rustx_transcript::message::types::MessageBlock;
    use rustx_transcript::tools::types::ToolCancellationPhase;

    let call = ToolCall {
        id: ToolCallId::new("call-cancel-gate"),
        tool_id: ToolId::new("fixture:gate"),
        name: "gate".into(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![workflow_output_turn(
        std::slice::from_ref(&call),
        None,
    )]));
    let request = request(&adapter);
    let store =
        Arc::new(rustx_session::Session::in_memory(request.conversation_id.clone()).unwrap());
    let fixture = tool_runtime_with_store_and_execution(
        request.conversation_id.as_str(),
        Some(store.clone()),
    );
    let mut tools = (*fixture).clone();
    let config = crate::local_runtime::authoring::RuntimeLayer {
            hooks:Some(serde_json::from_value(serde_json::json!([{
        "id":"gate", "phase":"pre_tool_use", "deadline_seconds": 5,
        "handler":{"type":"command", "argv":["/bin/sh", "-c", "cat >/dev/null && touch gate-started && exec sleep 60"]},
    }, {
        "id":"next", "phase":"pre_tool_use", "deadline_seconds": 5,
        "handler":{"type":"command", "argv":["/bin/sh", "-c", "touch next-gate-started"]},
    }])).unwrap()),
            ..Default::default()
        };
    tools.hooks = Some(Arc::new(
        crate::runtime::hooks::lifecycle::LifecycleHooks::new(
            Arc::new(config.resolve().unwrap()),
            crate::credentials::CredentialSnapshot::default(),
            tools.workspace().execution_scope().cloned(),
            tools.workspace().root().into(),
        ),
    ));
    let mut registry = ToolRegistry::new();
    registry
        .register(
            InstantTool::definition(call.tool_id.as_str(), &call.name),
            Arc::new(InstantTool),
        )
        .unwrap();
    let lease = capability_lease(registry, &tools).await.into_lease();
    let cancel = AgentCancellation::new(CancellationReason::UserRequested);
    let execution = AgentExecution::new(
        request,
        lease,
        &cancel,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tools,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .unwrap();
    let marker = tools.workspace().root().join("gate-started");
    let cancel_inflight = async {
        tokio::time::timeout(std::time::Duration::from_secs(4), async {
            while !marker.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("gate started before cancellation");
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(execution.run(), cancel_inflight);
    assert!(
        result.durable_failure.is_none(),
        "{:?}",
        result.durable_failure
    );
    let status = store
        .load_canonical()
        .unwrap()
        .into_iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool.result.status.clone()),
            _ => None,
        })
        .unwrap();
    let journal = store.read_events(None, 128).unwrap();
    let tool_starts = journal
        .events
        .iter()
        .filter(|e| matches!(e.event, RuntimeEvent::ToolExecutionStarted { .. }))
        .count();
    let (outcome, disposition) = journal
        .events
        .iter()
        .find_map(|e| match &e.event {
            RuntimeEvent::HookRunSettled {
                run,
                outcome,
                disposition,
                ..
            } if run.scoped_rule_id == "user:gate" => Some((outcome.clone(), *disposition)),
            _ => None,
        })
        .expect("gate settled");
    assert!(journal.events.iter().any(|entry| matches!(&entry.event,
        RuntimeEvent::HookRunSettled { run, outcome: None, disposition: HookDisposition::DisplacedByCancellation, .. }
        if run.scoped_rule_id == "user:next")));
    assert!(!tools.workspace().root().join("next-gate-started").exists());
    assert_eq!(
        outcome,
        Some(rustx_transcript::hooks::HookOutcome::HandlerFailed {
            detail: "hook cancelled".into()
        })
    );
    assert_eq!(
        (tool_starts, status, Some(disposition)),
        (
            0,
            ToolExecutionStatus::Cancelled {
                phase: ToolCancellationPhase::BeforeStart,
                reason: CancellationReason::UserRequested
            },
            Some(HookDisposition::DisplacedByCancellation),
        )
    );
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ReadChange {
    Unchanged,
    Denied,
    NeverReplay,
    Removed,
    Redirected,
}

fn read_registry(change: ReadChange, executor: Arc<dyn ToolExecutor>) -> ToolRegistry {
    use crate::tools::executor::ToolRegistration;
    use rustx_declarations::runtime::permission::resource::{
        ResourcePermissionSet, ResourcePermissionValue,
    };

    let mut registry = ToolRegistry::new();
    if change == ReadChange::Removed {
        return registry;
    }
    let mut definition = InstantTool::definition("tool-read", "read");
    if change != ReadChange::NeverReplay {
        definition.replay_policy = ToolReplayPolicy::Idempotent;
    }
    let mut registration = ToolRegistration::plain(definition, executor);
    match change {
        ReadChange::Denied => {
            registration = registration.with_resource_permissions(ResourcePermissionSet {
                full_access: ResourcePermissionValue::Deny,
                ..Default::default()
            });
        }
        ReadChange::Redirected => {
            registration.normalizer = |_| Ok(serde_json::json!({"path":"other.txt"}));
        }
        _ => {}
    }
    registry.register_registration(registration).unwrap();
    registry
}

async fn read_execution<'a>(
    adapter: &Arc<ScriptedAdapter>,
    tools: &'a crate::tools::runtime::ConversationToolRuntime,
    cancel: &'a AgentCancellation,
    registry: ToolRegistry,
) -> AgentExecution<'a> {
    AgentExecution::new(
        request(adapter),
        capability_lease(registry, tools).await.into_lease(),
        cancel,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(adapter),
        tools,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .unwrap()
}

async fn interrupt_read(database: &std::path::Path) -> ! {
    use nix::sys::signal::{Signal, raise};
    let call = ToolCall {
        id: ToolCallId::new("call-read"),
        tool_id: ToolId::new("tool-read"),
        name: "read".into(),
        arguments: serde_json::json!({"path":"note.txt"}),
        arguments_error: None,
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![tool_call_script(&call)]));
    let owner = request(&adapter);
    let store = rustx_session::Session::open(owner.conversation_id.clone(), database).unwrap();
    let tools = tool_runtime_with_store(owner.conversation_id.as_str(), Some(Arc::new(store)));
    let cancel = AgentCancellation::new(CancellationReason::UserRequested);
    let (reported, mut started) = watch::channel(false);
    let executor = Arc::new(ParkedProgressTool {
        reported,
        release: Arc::new(tokio::sync::Notify::new()),
    });
    let initial = if std::env::var_os("RUSTX_TEST_NO_READ_INTENT").is_some() {
        ReadChange::NeverReplay
    } else {
        ReadChange::Unchanged
    };
    let first = read_registry(initial, executor);
    let run = read_execution(&adapter, &tools, &cancel, first).await.run();
    tokio::pin!(run);
    tokio::select! {
        changed = started.changed() => changed.unwrap(),
        _ = &mut run => panic!("read settled before interruption"),
    }
    raise(Signal::SIGKILL).unwrap();
    unreachable!();
}

async fn verify_resumed_read(database: &std::path::Path, change: ReadChange, replay: bool) {
    use rustx_transcript::message::types::MessageBlock;
    use rustx_transcript::runtime::types::SystemClock;

    let adapter = Arc::new(ScriptedAdapter::new(vec![workflow_output_turn(
        &[],
        Some("continued"),
    )]));
    let owner = request(&adapter);
    let store =
        Arc::new(rustx_session::Session::open(owner.conversation_id.clone(), database).unwrap());
    let cancel = AgentCancellation::new(CancellationReason::UserRequested);
    let (reported, started) = watch::channel(false);
    let release = Arc::new(tokio::sync::Notify::new());
    let executor = Arc::new(ParkedProgressTool {
        reported,
        release: release.clone(),
    });
    let tools = tool_runtime_with_store(owner.conversation_id.as_str(), Some(store.clone()));
    rustx_session::recovery::attach(&store, &SystemClock, &[], true).unwrap();
    let selection = store.dispatch_state(None).unwrap();
    let ready = selection
        .task
        .unwrap()
        .claim(
            &store,
            &owner.agent_id,
            &SystemClock,
            selection.next_attempt,
        )
        .unwrap()
        .unwrap();
    assert!(matches!(
        ready.action,
        rustx_session::claim::Action::Tools(_)
    ));
    let current = read_registry(change, executor.clone());
    let resumed = AgentExecution::from_task(
        ready,
        request(&adapter),
        capability_lease(current, &tools).await.into_lease(),
        &cancel,
        crate::scripted_suites::support::default_execution_policy(),
        runtime(&adapter),
        &tools,
        crate::agent::AttemptLifecycle::full_access(),
    )
    .unwrap();
    release.notify_one();
    let result = resumed.run().await;
    assert_eq!(started.has_changed().unwrap(), replay, "{change:?}");
    assert!(
        matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "{change:?}: {:?}",
        result.outcome
    );
    let statuses: Vec<_> = store
        .load_canonical()
        .unwrap()
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool.result.status.clone()),
            _ => None,
        })
        .collect();
    if replay {
        assert_eq!(statuses, [ToolExecutionStatus::Success]);
    } else {
        assert!(
            matches!(
                statuses.as_slice(),
                [ToolExecutionStatus::OutcomeUnknown { .. }]
            ),
            "{change:?}: {statuses:?}"
        );
    }
}

#[tokio::test]
async fn authorized_read_rechecks_the_current_grant_contract_and_final_arguments() {
    use nix::sys::signal::Signal;
    use std::os::unix::process::ExitStatusExt;

    const DATABASE: &str = "RUSTX_TEST_INTERRUPTED_READ_DB";
    if let Some(database) = std::env::var_os(DATABASE) {
        interrupt_read(std::path::Path::new(&database)).await;
    }
    for (stored_safe, change) in [
        (true, ReadChange::Unchanged),
        (true, ReadChange::Denied),
        (true, ReadChange::NeverReplay),
        (true, ReadChange::Removed),
        (true, ReadChange::Redirected),
        (false, ReadChange::Unchanged),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("session.sqlite");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .env(DATABASE, &database);
        if stored_safe {
            child.env_remove("RUSTX_TEST_NO_READ_INTENT");
        } else {
            child.env("RUSTX_TEST_NO_READ_INTENT", "1");
        }
        assert_eq!(
            child.status().unwrap().signal(),
            Some(Signal::SIGKILL as i32)
        );
        let replay = stored_safe && change == ReadChange::Unchanged;
        verify_resumed_read(&database, change, replay).await;
    }
}

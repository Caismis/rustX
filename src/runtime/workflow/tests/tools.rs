#![cfg(unix)]

#[path = "tool_composition.rs"]
mod composition;
#[path = "delivery.rs"]
mod delivery;
#[path = "human.rs"]
mod human;
#[path = "loops.rs"]
mod loops;
#[path = "shared_workspace.rs"]
mod shared_workspace;
use super::*;
use rustx_transcript::runtime::workflow::{WorkflowRunOrigin, test_instance};
use rustx_transcript::tools::types::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor, ToolRegistration},
    rustx_host::tools::ToolExecutionHandle,
};
use {
    crate::tools::invocation::NativeInvocationServices, rustx_host::tools::terminal,
    rustx_transcript::tools::invocation::NativeInvocationFact,
};

struct Probe {
    starts: AtomicUsize,
    received: std::sync::Mutex<Vec<ToolInvocation>>,
    status: ToolExecutionStatus,
    started: tokio::sync::watch::Sender<usize>,
    cancelled: tokio::sync::watch::Sender<bool>,
    release: Option<Arc<tokio::sync::Notify>>,
    settled: Option<Arc<tokio::sync::Notify>>,
}

impl Probe {
    fn new(status: ToolExecutionStatus) -> Arc<Self> {
        Arc::new(Self {
            starts: AtomicUsize::new(0),
            received: std::sync::Mutex::default(),
            status,
            started: tokio::sync::watch::Sender::new(0),
            cancelled: tokio::sync::watch::Sender::new(false),
            release: None,
            settled: None,
        })
    }
}

impl ToolExecutor for Probe {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                self.received.lock().unwrap().push(invocation.clone());
                context.progress.report(ToolProgress {
                    message: Some("physical check started".into()),
                    ..ToolProgress::default()
                });
                let count = self.starts.fetch_add(1, Ordering::SeqCst) + 1;
                self.started.send_replace(count);
                if let Some(release) = &self.release {
                    tokio::select! {
                        biased;
                        () = cancellation.cancelled() => {
                            self.cancelled.send_replace(true);
                            if let Some(settled) = &self.settled { settled.notified().await; }
                            return terminal(ToolExecutionStatus::Cancelled { reason: cancellation.reason(), phase: ToolCancellationPhase::DuringExecution });
                        },
                        () = release.notified() => {},
                    }
                }
                let mut result = terminal(self.status.clone());
                result.content = vec![
                    ToolResultContent::Text(rustx_transcript::message::content::TextBlock {
                        text: "passed=true is only a log".into(),
                    }),
                    ToolResultContent::Json {
                        value: json!({"passed": invocation.arguments["passed"]}),
                    },
                ];
                result
            }),
            context.cancellation,
        )
    }
    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

fn definition() -> ToolDefinition {
    ToolDefinition {
        output_schema: None,
        id: crate::runtime::identity::ToolId::new("tool-check"),
        name: "check".into(),
        description: "fixed check".into(),
        input_schema: schema(
            json!({"passed":{"type":"boolean"},"label":{"type":"string"}}),
            &["passed", "label"],
        )
        .into(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }
}

fn program() -> Arc<WorkflowProgram> {
    Arc::new(compile_test(program_definition()).unwrap())
}

fn program_definition() -> WorkflowDefinition {
    serde_json::from_value(json!({
        "description":"fixed verification",  "timeout_seconds":0.1,
        "block": {
            "input":schema(json!({"passed":{"type":"boolean"}}), &["passed"]),
            "nodes": {"workflow_start":{"type":"start"},
                "check":{"type":"tool","selector":{"origin":"builtin","name":"check"},
                    "arguments":{"type":"object","fields":{
                        "passed":{"type":"reference","path":["args","passed"]},
                        "label":{"type":"literal","value":"fixed"}}},
                    "result":{"type":"json","schema":schema(json!({"passed":{"type":"boolean"}}), &["passed"])}},
                "branch":{"type":"branch","cases": [{"id":"true", "condition":{"type":"boolean","value":{"type":"reference","path":["check","passed"]}}}]},
                "yes":returns("check", &["passed"]),
                "no":returns("check", &["passed"])
            },"edges": [{"from":"workflow_start","to":"check"},{"from":"check","to":"branch"},{"from":"branch","to":"yes","port":"true"},{"from":"branch","to":"no","port":"false"}],}
    })).unwrap()
}

fn full_access_lifecycle() -> crate::agent::AttemptLifecycle {
    crate::agent::AttemptLifecycle::full_access()
}

fn context(
    plane: &WorkflowTestPlane,
    probe: Arc<Probe>,
    lifecycle: crate::agent::AttemptLifecycle,
) -> crate::runtime::workflow::WorkflowExecutionContext {
    context_with_registration(
        plane,
        ToolRegistration::plain(definition(), probe),
        lifecycle,
    )
}

fn context_with_registration(
    plane: &WorkflowTestPlane,
    registration: ToolRegistration,
    lifecycle: crate::agent::AttemptLifecycle,
) -> crate::runtime::workflow::WorkflowExecutionContext {
    context_with_environment(plane, registration, lifecycle, ToolEnvironment::new(), None)
}

fn context_with_environment(
    plane: &WorkflowTestPlane,
    registration: ToolRegistration,
    lifecycle: crate::agent::AttemptLifecycle,
    environment: ToolEnvironment,
    scope: Option<crate::local_runtime::session_runtime_manager::SessionExecutionScope>,
) -> crate::runtime::workflow::WorkflowExecutionContext {
    let model_catalog = ModelCatalog::from_toml_slice(WORKFLOW_TEST_MODELS.as_bytes()).unwrap();
    let models = ModelBindingRegistry::new(
        model_catalog
            .resolve(&MapCredentialEnvironment::default())
            .unwrap(),
    )
    .unwrap();
    let model = ModelRef::parse("local/model").unwrap();
    let capability = Arc::new(CapabilitySnapshot::new(
        plane.conversation_id.clone(),
        plane.dir.path().join("workspace"),
        CapabilityRevision::new(1),
        Arc::new(ToolRegistry::new()),
        Arc::new(crate::capabilities::AvailableToolCatalog::new(
            ToolRegistry::from_registrations([registration])
                .unwrap()
                .validated_registrations(),
        )),
        Arc::new(SkillSnapshot::default()),
        environment,
        Arc::new(McpRuntimeLeaseAuthority::empty()),
        Arc::new(BTreeMap::new()),
    ));
    let agents = workflow_test_context_for_generation(
        plane,
        1,
        "Frozen workflow agent instructions",
        WorkflowCatalog::empty(),
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        None,
    );
    let resources = Arc::new(
        crate::runtime::RuntimeResourceSnapshot::new(
            RuntimeResourceRevision::new(1),
            Vec::new(),
            None,
            crate::context::ContextAssembly::new(),
            capability,
        )
        .with_subagent_catalog(agents.agent.resources().subagents().clone()),
    );
    let agent = crate::runtime::subagent::NativeExecutionContext::test_context(
        crate::runtime::identity::AttemptId::new("workflow-test-attempt"),
        resources,
        SessionModelConfig::of(model),
        models,
        ApprovalMode::Plan,
    );
    let services = Arc::new(NativeInvocationServices {
        task: None,
        lifecycle,
        runtime: crate::tools::runtime::ConversationToolRuntime::from_config(
            plane.conversation_id.clone(),
            crate::tools::runtime::ToolRuntimeConfig {
                execution_scope: scope,
                ..crate::tools::runtime::ToolRuntimeConfig::new(
                    plane.dir.path().join("workspace").canonicalize().unwrap(),
                    plane.dir.path().join("artifacts"),
                )
            },
        )
        .unwrap(),
        clock: Arc::new(rustx_transcript::runtime::monotonic::ManualMonotonicClock::new()),
        leaf_policy: rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        execution: rustx_events::runtime::interaction::InteractionExecution::Attempt {
            attempt_id: agent.attempt_id().unwrap().clone(),
            turn: 1,
        },
        descendants: rustx_host::tools::NativeChildScope::default(),
    });
    crate::runtime::workflow::WorkflowExecutionContext::new(agent, services)
}

#[tokio::test]
async fn native_view_contains_only_the_selected_path_in_start_order() {
    for passed in [true, false] {
        let plane = workflow_test_plane(1);
        let runtime = workflow_runtime(&plane);
        let context = context(
            &plane,
            Probe::new(ToolExecutionStatus::Success),
            full_access_lifecycle(),
        );
        let (_, cancellation) = workflow_cancellation();
        runtime
            .run_test_foreground(
                program(),
                ToolCallId::new("ordered-path"),
                context,
                json!({"passed": passed}),
                cancellation,
            )
            .await
            .unwrap();
        let native = runtime.read_model.snapshot();
        let path: Vec<_> = native.runs[0]
            .instances
            .iter()
            .filter_map(|row| row.node.as_deref())
            .collect();
        assert_eq!(
            path,
            [
                "workflow_start",
                "check",
                "branch",
                if passed { "yes" } else { "no" }
            ]
        );
    }
}

#[tokio::test]
async fn goal84_workflow_completion_and_goal_completion_are_independent() {
    let plane = workflow_test_plane(1);
    let domain = crate::goal::GoalDomain::new(plane.store.clone());
    let created = domain
        .write(rustx_events::goal_lifecycle::GoalWrite::Create {
            objective: "Deliver the whole objective".into(),
            budget: 2,
            origin: rustx_transcript::goal::GoalOrigin::RuntimeControl,
        })
        .unwrap()
        .unwrap();
    let context = context(
        &plane,
        Probe::new(ToolExecutionStatus::Success),
        full_access_lifecycle(),
    );
    let (_, cancellation) = workflow_cancellation();
    let value = workflow_runtime(&plane)
        .run_test_foreground(
            program(),
            ToolCallId::new("goal-workflow"),
            context,
            json!({"passed": true}),
            cancellation,
        )
        .await
        .unwrap();
    assert_eq!(value, json!({"passed": true}));
    assert_eq!(
        domain.view().unwrap().current,
        Some(created),
        "successful finite work does not mutate Goal authority"
    );
}

#[tokio::test]
async fn tool_only_inactive_capability_has_no_provider_or_canonical_history_and_business_false_survives()
 {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let probe = Probe::new(ToolExecutionStatus::Success);
    let context = context(&plane, probe.clone(), full_access_lifecycle());
    let frozen = context.agent.resources().capability().clone();
    let (_, cancellation) = workflow_cancellation();
    let result = runtime
        .run_test_foreground(
            program(),
            ToolCallId::new("outer"),
            context,
            json!({"passed":false}),
            cancellation,
        )
        .await
        .unwrap();
    assert_eq!(result, json!({"passed":false}));
    assert_eq!(
        frozen.tool_registry().model_definitions(),
        [] as [rustx_transcript::tools::types::ModelToolDefinition; 0]
    );
    assert_eq!(probe.starts.load(Ordering::SeqCst), 1);
    let received = probe.received.lock().unwrap();
    assert!(matches!(received[0].id, ToolInvocationId::Workflow { .. }));
    assert_eq!(received[0].mode, ToolInvocationMode::Foreground);
    assert_eq!(
        received[0].arguments,
        json!({"passed":false,"label":"fixed"})
    );
    let events = plane.store.read_events(None, 128).unwrap().events;
    assert!(!events.iter().any(|event| matches!(
        event.event,
        RuntimeEvent::ModelRequestStarted { .. }
            | RuntimeEvent::AssistantMessageCommitted { .. }
            | RuntimeEvent::ToolMessageCommitted { .. }
    )));
    let native = events
        .iter()
        .filter_map(|event| match &event.event {
            RuntimeEvent::NativeToolInvocation { fact, .. } => Some(fact),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(matches!(
        native.last(),
        Some(NativeInvocationFact::Completed {
            status: ToolExecutionStatus::Success,
            result: None
        })
    ));
}

#[test]
fn native_failure_matrix_and_explicit_projection_commit_no_business_values() {
    let contract = WorkflowToolResult::Json {
        schema: schema(json!({"passed":{"type":"boolean"}}), &["passed"]),
    };
    for status in [
        ToolExecutionStatus::Failed {
            error: "checker could not launch".into(),
        },
        ToolExecutionStatus::Denied {
            reason: "denied".into(),
        },
        ToolExecutionStatus::Cancelled {
            reason: CancellationReason::UserRequested,
            phase: ToolCancellationPhase::DuringExecution,
        },
        ToolExecutionStatus::TimedOut,
        ToolExecutionStatus::OutcomeUnknown {
            detail: "remote effect unconfirmed".into(),
        },
    ] {
        let error = crate::runtime::workflow::tool::tool_result_project(
            &contract,
            &terminal(status.clone()),
            &test_instance("check", "check"),
        )
        .unwrap_err();
        assert_eq!(error.execution_status(), status);
        let parallel = WorkflowRunError::NodesFailed {
            failures: BTreeMap::from([("leaf".into(), error)]),
        };
        assert_eq!(parallel.execution_status(), status);
    }
    let mut result = terminal(ToolExecutionStatus::Success);
    result.content = vec![ToolResultContent::Text(
        rustx_transcript::message::content::TextBlock {
            text: "{\"passed\":true}".into(),
        },
    )];
    assert!(
        crate::runtime::workflow::tool::tool_result_project(
            &contract,
            &result,
            &test_instance("check", "check"),
        )
        .is_err(),
        "JSON-looking logs are never parsed"
    );
    assert_eq!(
        crate::runtime::workflow::tool::tool_result_project(
            &WorkflowToolResult::Text {},
            &result,
            &test_instance("check", "check"),
        )
        .unwrap(),
        json!({"text": "{\"passed\":true}"})
    );
    result.content = vec![ToolResultContent::Json {
        value: json!({"passed": "yes"}),
    }];
    assert!(
        crate::runtime::workflow::tool::tool_result_project(
            &contract,
            &result,
            &test_instance("check", "check"),
        )
        .is_err()
    );
}

#[tokio::test]
async fn cancellation_before_node_admission_starts_zero_executors() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let probe = Probe::new(ToolExecutionStatus::Success);
    let context = context(&plane, probe.clone(), full_access_lifecycle());
    let (trigger, cancellation) = workflow_cancellation();
    trigger.cancel();
    assert!(
        runtime
            .run_test_foreground(
                program(),
                ToolCallId::new("outer"),
                context,
                json!({"passed":false}),
                cancellation
            )
            .await
            .is_err()
    );
    assert_eq!(probe.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cancellation_during_execution_drains_native_settlement_before_node_terminal() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let mut probe = Probe::new(ToolExecutionStatus::Success);
    Arc::get_mut(&mut probe).unwrap().release = Some(Arc::new(tokio::sync::Notify::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    Arc::get_mut(&mut probe).unwrap().settled = Some(gate.clone());
    let context = context(&plane, probe.clone(), full_access_lifecycle());
    let (trigger, cancellation) = workflow_cancellation();
    let mut started = probe.started.subscribe();
    let mut cancelled = probe.cancelled.subscribe();
    let task = tokio::spawn(async move {
        runtime
            .run_test_foreground(
                program(),
                ToolCallId::new("outer"),
                context,
                json!({"passed":false}),
                cancellation,
            )
            .await
    });
    started.wait_for(|value| *value == 1).await.unwrap();
    trigger.cancel();
    cancelled.wait_for(|value| *value).await.unwrap();
    assert!(!task.is_finished());
    assert!(
        !plane
            .store
            .read_events(None, 128)
            .unwrap()
            .events
            .iter()
            .any(|event| matches!(&event.event, RuntimeEvent::WorkflowNodeSettled { instance, .. } if instance.node == "check"))
    );
    gate.notify_one();
    let error = task.await.unwrap().unwrap_err();
    assert!(matches!(
        error.execution_status(),
        ToolExecutionStatus::Cancelled { .. }
    ));
    assert_eq!(probe.starts.load(Ordering::SeqCst), 1);
}

struct Ask;

#[tokio::test]
async fn native_observation_store_failure_has_no_permission_or_outcome_authority() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let probe = Probe::new(ToolExecutionStatus::Success);
    let context = context(&plane, probe.clone(), full_access_lifecycle());
    plane.store.arm_fail_event_times(100);
    let (_, cancellation) = workflow_cancellation();
    let (result, _) = run_outer(runtime, program(), context, cancellation).await;
    assert_eq!(result.status, ToolExecutionStatus::Success);
    assert_eq!(probe.starts.load(Ordering::SeqCst), 1);
    assert_eq!(
        plane.store.read_events(None, 128).unwrap().events,
        [] as [rustx_events::types::RuntimeEventEnvelope; 0]
    );
}

#[tokio::test]
async fn durable_approval_preparation_failure_never_publishes_or_starts() {
    use crate::runtime::interaction::{InteractionCoordinator, RecordingInteractionAudit};
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let probe = Probe::new(ToolExecutionStatus::Success);
    let lifecycle = rustx_transcript::runtime::types::ConversationLifecycle::new();
    assert!(lifecycle.activate());
    let audit = RecordingInteractionAudit::new(plane.conversation_id.clone());
    audit.fail_next_requested();
    let coordinator = Arc::new(InteractionCoordinator::new(
        plane.conversation_id.clone(),
        lifecycle,
        audit.clone(),
    ));
    coordinator.set_provider_available(true);
    let lifecycle = crate::agent::AttemptLifecycle::full_access()
        .with_pre_tool_policy(Arc::new(Ask))
        .with_native_interaction(coordinator.clone());
    let context = context(&plane, probe.clone(), lifecycle);
    let (_, cancellation) = workflow_cancellation();
    let error = runtime
        .run_test_foreground(
            program(),
            ToolCallId::new("outer"),
            context,
            json!({"passed":false}),
            cancellation,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, WorkflowRunError::InvocationAuthority(_)));
    assert_eq!(probe.starts.load(Ordering::SeqCst), 0);
    assert_eq!(coordinator.pending_count(), 0);
    assert_eq!(audit.events(), [] as [rustx_events::types::RuntimeEvent; 0]);
}
async fn run_outer(
    runtime: WorkflowRuntime,
    program: Arc<WorkflowProgram>,
    context: crate::runtime::workflow::WorkflowExecutionContext,
    cancellation: ExecutionCancellation,
) -> (
    ToolExecutionResult,
    Vec<rustx_transcript::tools::invocation::InvocationFact>,
) {
    let context = context.with_test_workflow(&program);
    let executor = crate::tools::native::test_workflow_executor(runtime, program);
    drive_executor(executor, context, cancellation, None, None).await
}

async fn drive_executor(
    registration: (
        Arc<dyn ToolExecutor>,
        rustx_transcript::tools::deadline::ForegroundPolicy,
    ),
    context: crate::runtime::workflow::WorkflowExecutionContext,
    cancellation: ExecutionCancellation,
    completion_won: Option<Arc<dyn Fn() + Send + Sync>>,
    child_sequence: Option<u32>,
) -> (
    ToolExecutionResult,
    Vec<rustx_transcript::tools::invocation::InvocationFact>,
) {
    let (executor, policy) = registration;
    let services = context.native.clone();
    let progress = NativeProgressForTest;
    let native_context = ToolExecutionContext::new(
        services.runtime.conversation_id(),
        None,
        cancellation,
        services.runtime.workspace(),
        &progress,
        services.runtime.artifacts(),
        services.runtime.tool_output(),
        context
            .agent
            .resources()
            .capability()
            .effective_environment(),
    );
    let mut native_context = native_context.with_subagent_context(context.agent.clone());
    native_context.native = Some(services.clone());
    let parent = rustx_transcript::message::types::ToolCallOccurrenceRef::new(
        crate::runtime::identity::MessageId::new("assistant"),
        rustx_transcript::message::types::ContentBlockIndex::new(3),
    );
    native_context.canonical_occurrence = Some(&parent);
    native_context.canonical_call_id = Some(ToolCallId::new("outer"));
    let id = match child_sequence {
        Some(child_sequence) => ToolInvocationId::Programmatic {
            attempt_id: context.agent.attempt_id().unwrap().clone(),
            parent: parent.clone(),
            child_sequence,
        },
        None => ToolInvocationId::Agent {
            call_id: ToolCallId::new("outer"),
        },
    };
    let outcome = crate::tools::invocation::ForegroundInvocation {
        clock: &*services.clock,
        policy: services.leaf_policy,
        registration: policy,
        handoff: None,
        on_control_failure: None,
        deadline_armed: None,
        cancellation_won: None,
        completion_won: completion_won.as_deref(),
    }
    .execute(
        &*executor,
        ToolInvocation {
            id,
            tool_id: crate::runtime::identity::ToolId::new("tool-workflow-review"),
            tool_name: "review".into(),
            mode: ToolInvocationMode::Foreground,
            arguments: json!({"passed":false}),
        },
        rustx_transcript::tools::deadline::ToolProgressCapability::None,
        native_context,
    )
    .await;
    (outcome.result, outcome.facts)
}

#[tokio::test]
async fn shorter_script_deadline_limits_workflow_and_its_children() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let views = runtime.read_model.clone();
    let mut probe = Probe::new(ToolExecutionStatus::Success);
    Arc::get_mut(&mut probe).unwrap().release = Some(Arc::new(tokio::sync::Notify::new()));
    let mut started = probe.started.subscribe();
    let mut definition = program_definition();
    definition.timeout_seconds = rustx_execution_protocol::Seconds::from_secs(7200);
    let program = Arc::new(compile_test(definition).unwrap());
    let mut context = context(&plane, probe, full_access_lifecycle()).with_test_workflow(&program);
    let clock = Arc::new(rustx_transcript::runtime::monotonic::ManualMonotonicClock::new());
    Arc::make_mut(&mut context.native).clock = clock.clone();
    let executor = crate::tools::native::test_workflow_executor(runtime, program);
    let (_, cancellation) = workflow_cancellation();
    let cancellation = cancellation
        .with_hard_deadline(tokio::time::Instant::now() + std::time::Duration::from_secs(60));
    let task = tokio::spawn(drive_executor(
        executor,
        context,
        cancellation,
        None,
        Some(1),
    ));
    started.wait_for(|count| *count == 1).await.unwrap();
    let deadline = views.snapshot().runs[0].deadline.unwrap();
    assert_eq!(
        deadline.source,
        rustx_transcript::runtime::workflow::WorkflowDeadlineSource::Ancestor
    );
    assert!(deadline.effective_millis <= 60_000);
    clock.advance(60_000);
    let (result, _) = tokio::time::timeout(std::time::Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.status, ToolExecutionStatus::TimedOut);
}

#[tokio::test]
async fn workflow_executor_binds_receipts_and_events_to_each_script_child() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let probe = Probe::new(ToolExecutionStatus::Success);
    let context = context(&plane, probe, crate::agent::AttemptLifecycle::full_access())
        .with_test_workflow(&program());
    let mut receipts = Vec::new();
    for sequence in [None, Some(1), Some(2)] {
        let executor = crate::tools::native::test_workflow_executor(runtime.clone(), program());
        let (_, cancellation) = workflow_cancellation();
        let (result, _) =
            drive_executor(executor, context.clone(), cancellation, None, sequence).await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        receipts.push(result.workflow.unwrap().run_id.unwrap());
    }
    let events = plane.store.read_events(None, 256).unwrap().events;
    let starts = events
        .iter()
        .filter_map(|event| match &event.event {
            RuntimeEvent::WorkflowStarted {
                run_id,
                tool_call_id,
                deadline,
                ..
            } => {
                assert!(deadline.is_some());
                Some((run_id, tool_call_id))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 3);
    let WorkflowRunOrigin::Tool {
        occurrence: Some(outer),
        attempt_id,
    } = &receipts[0].origin
    else {
        panic!("missing direct occurrence")
    };
    assert_eq!(starts[0], (&receipts[0], &Some(ToolCallId::new("outer"))));
    for (index, child_sequence) in [(1, 1), (2, 2)] {
        assert_eq!(starts[index], (&receipts[index], &None));
        assert_eq!(
            receipts[index].origin,
            WorkflowRunOrigin::Programmatic {
                attempt_id: attempt_id.clone(),
                parent: outer.clone(),
                child_sequence
            }
        );
    }
}

struct NativeProgressForTest;
impl rustx_host::tools::ProgressReporter for NativeProgressForTest {
    fn report(&self, _: ToolProgress) {}
}

#[tokio::test]
async fn outer_total_deadline_survives_new_leaf_at_capacity_one_and_drains_settlement() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let mut probe = Probe::new(ToolExecutionStatus::Success);
    let release = Arc::new(tokio::sync::Notify::new());
    let settle = Arc::new(tokio::sync::Notify::new());
    Arc::get_mut(&mut probe).unwrap().release = Some(release.clone());
    Arc::get_mut(&mut probe).unwrap().settled = Some(settle.clone());
    let mut context = context(&plane, probe.clone(), full_access_lifecycle());
    let clock = Arc::new(rustx_transcript::runtime::monotonic::ManualMonotonicClock::new());
    let services = Arc::make_mut(&mut context.native);
    services.clock = clock.clone();
    services.leaf_policy = rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::new(
        std::time::Duration::from_secs(1),
        None,
    );
    let mut definition = program_definition();
    definition
        .block
        .nodes
        .insert("second".into(), definition.block.nodes["check"].clone());
    definition.block.edges.retain(|edge| edge.from != "check");
    definition
        .block
        .edges
        .extend([edge("check", "second"), edge("second", "branch")]);
    let program = Arc::new(compile_test(definition).unwrap());
    let mut started = probe.started.subscribe();
    let mut cancelled = probe.cancelled.subscribe();
    let (_, cancellation) = workflow_cancellation();
    let task = tokio::spawn(run_outer(runtime, program, context, cancellation));
    started.wait_for(|n| *n == 1).await.unwrap();
    clock.advance(60);
    release.notify_one();
    started.wait_for(|n| *n == 2).await.unwrap();
    clock.advance(40);
    cancelled.wait_for(|value| *value).await.unwrap();
    assert!(
        !task.is_finished(),
        "outer must await the owned physical settlement"
    );
    settle.notify_one();
    let (result, facts) = task.await.unwrap();
    assert_eq!(result.status, ToolExecutionStatus::TimedOut);
    assert!(facts.iter().any(|fact| matches!(
        fact,
        rustx_transcript::tools::invocation::InvocationFact::Deadline {
            kind: rustx_transcript::tools::deadline::ToolDeadlineKind::Hard
        }
    )));
    let events = plane.store.read_events(None, 256).unwrap().events;
    let completed = events
        .iter()
        .filter_map(|event| match &event.event {
            RuntimeEvent::NativeToolInvocation {
                fact:
                    NativeInvocationFact::Completed {
                        status,
                        result: None,
                    },
                ..
            } => Some(status),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(completed.len(), 2);
    assert_eq!(
        *completed[0],
        ToolExecutionStatus::Success,
        "settled child is immutable"
    );
    assert_eq!(*completed[1], ToolExecutionStatus::TimedOut);
    let causes =
        events
            .iter()
            .filter_map(|event| match &event.event {
                RuntimeEvent::NativeToolInvocation {
                    fact:
                        NativeInvocationFact::Lifecycle {
                            fact:
                                rustx_transcript::tools::invocation::InvocationFact::CancellationRequested {
                                    cause,
                                },
                        },
                    ..
                } => Some(*cause),
                _ => None,
            })
            .collect::<Vec<_>>();
    assert_eq!(
        causes,
        vec![
            rustx_transcript::tools::deadline::ToolCancellationCause::Deadline(
                rustx_transcript::tools::deadline::ToolDeadlineKind::Hard
            )
        ]
    );
}

#[tokio::test]
async fn agent_tool_branch_return_uses_committed_typed_binding() {
    let plane = workflow_test_plane(1);
    let mut child = stage_workflow_child(&plane);
    let runtime = workflow_runtime(&plane);
    let probe = Probe::new(ToolExecutionStatus::Success);
    let context = context(&plane, probe.clone(), full_access_lifecycle());
    let mut definition = program_definition();
    definition
        .block
        .edges
        .retain(|edge| edge.from != "workflow_start");
    definition.block.edges.insert(
        0,
        crate::runtime::workflow::WorkflowEdgeDefinition {
            from: "workflow_start".into(),
            to: "agent".into(),
            port: None,
        },
    );
    definition.block.nodes.insert(
        "agent".into(),
        WorkflowNodeDefinition::Agent {
            profile: Some("reviewer".into()),
            task: vec![text("Return machine-compatible findings")],
            output: WorkflowAgentOutput::JsonSchema {
                schema: schema(json!({"passed":{"type":"boolean"}}), &["passed"]),
            },
            routes: Vec::new(),
            permissions: None,
            on_error: WorkflowValueErrorStrategy::default(),
        },
    );
    if let WorkflowNodeDefinition::Tool {
        arguments: WorkflowValue::Object { fields },
        ..
    } = definition.block.nodes.get_mut("check").unwrap()
    {
        fields.insert(
            "passed".into(),
            WorkflowValue::Reference {
                path: vec!["agent".into(), "passed".into()],
            },
        );
    }
    definition.block.edges.push(edge("agent", "check"));
    let program = Arc::new(compile_test(definition).unwrap());
    let (_, cancellation) = workflow_cancellation();
    let task = tokio::spawn(async move {
        runtime
            .run_test_foreground(
                program,
                ToolCallId::new("outer"),
                context,
                json!({"passed":true}),
                cancellation,
            )
            .await
    });
    child.expect_delegate().await;
    assert_eq!(probe.starts.load(Ordering::SeqCst), 0);
    child
        .send_result(
            crate::runtime::subagent::ipc::ChildResultStatus::Succeeded,
            Some(r#"{"passed":false}"#),
        )
        .await;
    assert_eq!(task.await.unwrap().unwrap(), json!({"passed":false}));
    assert_eq!(
        probe.received.lock().unwrap()[0].arguments,
        json!({"passed":false,"label":"fixed"})
    );
}

impl crate::agent::PreToolPolicy for Ask {
    fn evaluate<'a>(
        &'a self,
        view: &'a crate::agent::PreToolView<'a>,
        _: &'a rustx_transcript::runtime::cancellation::ExecutionCancellation,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<crate::agent::PreToolDecision, crate::agent::LifecycleError>,
    > {
        assert_eq!(view.arguments, &json!({"passed":false,"label":"fixed"}));
        Box::pin(async {
            Ok(crate::agent::PreToolDecision::Ask {
                reason: "approval required".into(),
            })
        })
    }
}

struct Answer {
    allow: bool,
    subjects: std::sync::Mutex<Vec<ToolInvocationId>>,
}
impl crate::runtime::interaction::TestInteractionRendezvous for Answer {
    fn request_approval(
        &self,
        facts: crate::runtime::interaction::ApprovalFacts,
        _: ExecutionCancellation,
    ) -> futures_util::future::BoxFuture<'_, rustx_events::runtime::interaction::InteractionOutcome>
    {
        use rustx_events::runtime::interaction::{
            ApprovalDecision, InteractionOutcome, InteractionResponse,
        };
        assert!(matches!(
            facts.invocation_id,
            ToolInvocationId::Workflow { .. }
        ));
        assert_eq!(facts.arguments, json!({"passed":false,"label":"fixed"}));
        self.subjects.lock().unwrap().push(facts.invocation_id);
        let decision = if self.allow {
            ApprovalDecision::Allow
        } else {
            ApprovalDecision::Deny {
                reason: "no".into(),
            }
        };
        Box::pin(async move {
            InteractionOutcome::Responded {
                response: InteractionResponse::Approval { decision },
            }
        })
    }
}

#[tokio::test]
async fn ordinary_approval_denial_starts_zero_and_allow_executes_exact_prepared_invocation_once() {
    for allow in [false, true] {
        let plane = workflow_test_plane(1);
        let runtime = workflow_runtime(&plane);
        let probe = Probe::new(ToolExecutionStatus::Success);
        let answer = Arc::new(Answer {
            allow,
            subjects: std::sync::Mutex::default(),
        });
        let lifecycle = crate::agent::AttemptLifecycle::full_access()
            .with_pre_tool_policy(Arc::new(Ask))
            .with_test_interaction_rendezvous(answer.clone());
        let mut registration = ToolRegistration::plain(definition(), probe.clone());
        registration.normalizer = |arguments| {
            let mut prepared = arguments.clone();
            prepared["passed"] = json!(false);
            Ok(prepared)
        };
        let context = context_with_registration(&plane, registration, lifecycle);
        let (_, cancellation) = workflow_cancellation();
        let result = runtime
            .run_test_foreground(
                program(),
                ToolCallId::new("outer"),
                context,
                json!({"passed":true}),
                cancellation,
            )
            .await;
        assert_eq!(answer.subjects.lock().unwrap().len(), 1);
        assert_eq!(probe.starts.load(Ordering::SeqCst), usize::from(allow));
        if allow {
            assert_eq!(result.unwrap(), json!({"passed":false}));
        } else {
            assert!(matches!(
                result.unwrap_err().execution_status(),
                ToolExecutionStatus::Denied { .. }
            ));
        }
    }
}

#[tokio::test]
async fn normalization_and_schema_rejection_start_zero_executors() {
    for normalize in [false, true] {
        let plane = workflow_test_plane(1);
        let runtime = workflow_runtime(&plane);
        let probe = Probe::new(ToolExecutionStatus::Success);
        let mut registration = ToolRegistration::plain(definition(), probe.clone());
        if normalize {
            registration.normalizer = |_| Err("normalization rejected".into());
        } else {
            registration.definition.input_schema =
                schema(json!({"missing":{"type":"string"}}), &["missing"]).into();
        }
        let context = context_with_registration(&plane, registration, full_access_lifecycle());
        let (_, cancellation) = workflow_cancellation();
        let error = runtime
            .run_test_foreground(
                program(),
                ToolCallId::new("outer"),
                context,
                json!({"passed":false}),
                cancellation,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            error.execution_status(),
            ToolExecutionStatus::Failed { .. }
        ));
        assert_eq!(probe.starts.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn authority_rejects_changed_identity_and_unadmitted_selection() {
    use rustx_declarations::capabilities::selection::ExactToolSelector;
    let probe = Probe::new(ToolExecutionStatus::Success);
    let registration = ToolRegistration::plain(definition(), probe);
    let mut changed = definition();
    changed.description = "replacement".into();
    assert!(
        registration
            .prepare_fixed(
                ToolInvocationId::Workflow {
                    node: Box::new(test_instance("check", "check")),
                    retry: 0,
                },
                &changed,
                &json!({})
            )
            .is_err()
    );
    let definition = WorkflowDefinition {
        description: "unadmitted".into(),
        timeout_seconds: rustx_execution_protocol::Seconds::from_millis(100),
        permissions: None,
        block: WorkflowBlock {
            input: json!({"type":"object"}),
            nodes: {
                let mut nodes: std::collections::BTreeMap<
                    String,
                    crate::runtime::workflow::WorkflowNodeDefinition,
                > = BTreeMap::from([
                    (
                        "tool".into(),
                        WorkflowNodeDefinition::Tool {
                            selector: ExactToolSelector::Builtin {
                                name: "check".into(),
                            }
                            .into(),
                            arguments: WorkflowValue::Literal { value: json!({}) },
                            result: WorkflowToolResult::Json {
                                schema: json!({"type":"object"}),
                            },
                            retry: None,
                            on_error: WorkflowValueErrorStrategy::default(),
                        },
                    ),
                    (
                        "done".into(),
                        WorkflowNodeDefinition::Return {
                            outputs: Vec::new(),
                        },
                    ),
                ]);
                nodes.insert(
                    "workflow_start".into(),
                    crate::runtime::workflow::WorkflowNodeDefinition::Start {},
                );
                nodes
            },
            edges: {
                let mut edges = vec![edge("tool", "done")];
                edges.insert(
                    0,
                    crate::runtime::workflow::WorkflowEdgeDefinition {
                        from: "workflow_start".into(),
                        to: "tool".into(),
                        port: None,
                    },
                );
                edges
            },
        },
    };
    let mut obsolete = serde_json::to_value(&definition).unwrap();
    obsolete["tools"] = json!([]);
    assert!(serde_json::from_value::<WorkflowDefinition>(obsolete).is_err());
    assert!(compile_test(definition).is_ok());
}

#[path = "admission.rs"]
mod admission;

struct Flaky {
    failures: AtomicUsize,
    ids: std::sync::Mutex<Vec<ToolInvocationId>>,
}

impl ToolExecutor for Flaky {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                self.ids.lock().unwrap().push(invocation.id.clone());
                let failing = self
                    .failures
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                        left.checked_sub(1)
                    })
                    .is_ok();
                if failing {
                    return terminal(ToolExecutionStatus::Failed {
                        error: "flaky check failed".into(),
                    });
                }
                let mut result = terminal(ToolExecutionStatus::Success);
                result.content = vec![ToolResultContent::Json {
                    value: json!({"passed": true}),
                }];
                result
            }),
            context.cancellation,
        )
    }
    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

fn failing_program(failure: &Value) -> Arc<WorkflowProgram> {
    let passed = schema(json!({"passed":{"type":"boolean"}}), &["passed"]);
    let fail_branch = failure["on_error"]["type"] == "fail_branch";
    let mut tool = json!({"type":"tool","selector":{"origin":"builtin","name":"check"},
        "arguments":{"type":"object","fields":{"passed":{"type":"literal","value":false},"label":{"type":"literal","value":"fixed"}}},
        "result":{"type":"json","schema":passed}});
    tool.as_object_mut()
        .unwrap()
        .extend(failure.as_object().unwrap().clone());
    let mut nodes = json!({"workflow_start":{"type":"start"},"check":tool,
        "done":{"type":"return","outputs":[{"variable":"passed","value_selector":["check","passed"]}]}});
    let mut edges = json!([{"from":"workflow_start","to":"check"},{"from":"check","to":"done"}]);
    if fail_branch {
        nodes["failed"] = returns("check", &["error_message"]);
        edges
            .as_array_mut()
            .unwrap()
            .push(json!({"from":"check","to":"failed","port":"fail"}));
    }
    Arc::new(
        compile_test(
            serde_json::from_value(json!({"description":"flaky check","timeout_seconds":60,
                "block":{"input":schema(json!({}), &[]),"nodes":nodes,"edges":edges}}))
            .unwrap(),
        )
        .unwrap(),
    )
}

async fn run_flaky(
    failures: usize,
    failure: &Value,
) -> (Result<Value, WorkflowRunError>, Vec<ToolInvocationId>) {
    run_authorized_flaky(failures, failure, true).await
}

async fn run_authorized_flaky(
    failures: usize,
    failure: &Value,
    allow: bool,
) -> (Result<Value, WorkflowRunError>, Vec<ToolInvocationId>) {
    let answer = Arc::new(Answer {
        allow,
        subjects: std::sync::Mutex::default(),
    });
    let lifecycle = crate::agent::AttemptLifecycle::full_access()
        .with_pre_tool_policy(Arc::new(Ask))
        .with_test_interaction_rendezvous(answer.clone());
    let plane = workflow_test_plane(1);
    let flaky = Arc::new(Flaky {
        failures: AtomicUsize::new(failures),
        ids: std::sync::Mutex::default(),
    });
    let context = context_with_registration(
        &plane,
        ToolRegistration::plain(definition(), flaky.clone()),
        lifecycle,
    );
    let (_, cancellation) = workflow_cancellation();
    let value = workflow_runtime(&plane)
        .run_test_foreground(
            failing_program(failure),
            ToolCallId::new("flaky"),
            context,
            json!({}),
            cancellation,
        )
        .await;
    let ids = flaky.ids.lock().unwrap().clone();
    let subjects = answer.subjects.lock().unwrap();
    if allow {
        assert_eq!(*subjects, ids);
    } else {
        assert_eq!(subjects.len(), 1);
        assert_eq!(ids, []);
    }
    (value, ids)
}

#[tokio::test]
async fn denial_never_retries_substitutes_or_takes_the_failure_branch() {
    for handler in [
        json!({"type":"fail_branch"}),
        json!({"type":"default_value","value":{"passed":false}}),
    ] {
        let options = json!({"retry":{"max_retries":2,"interval_seconds":0.1}, "on_error":handler});
        let (value, _) = run_authorized_flaky(0, &options, false).await;
        assert!(matches!(
            value.unwrap_err().execution_status(),
            ToolExecutionStatus::Denied { .. }
        ));
    }
}

#[tokio::test]
async fn a_failed_tool_is_retried_as_new_invocations_then_handled() {
    let retry = json!({"retry":{"max_retries":2,"interval_seconds":0.1}});
    let (value, ids) = run_flaky(2, &retry).await;
    assert_eq!(value.unwrap(), json!({"passed": true}));
    let retries: Vec<u32> = ids
        .iter()
        .map(|id| match id {
            ToolInvocationId::Workflow { retry, .. } => *retry,
            _ => panic!("workflow invocation"),
        })
        .collect();
    assert_eq!(retries, [0, 1, 2]);

    let (value, ids) = run_flaky(3, &retry).await;
    assert!(matches!(value, Err(WorkflowRunError::ToolFailed { .. })));
    assert_eq!(ids.len(), 3);

    let default = json!({"on_error":{"type":"default_value","value":{"passed":false}}});
    let (value, ids) = run_flaky(1, &default).await;
    assert_eq!(value.unwrap(), json!({"passed": false}));
    assert_eq!(ids.len(), 1);

    let branch = json!({"on_error":{"type":"fail_branch"}});
    let (value, _) = run_flaky(1, &branch).await;
    assert_eq!(
        value.unwrap(),
        json!({"error_message": "flaky check failed"})
    );
    let (value, _) = run_flaky(0, &branch).await;
    assert_eq!(value.unwrap(), json!({"passed": true}));
}

#[tokio::test]
async fn aggregate_skips_failed_producers_even_when_their_diagnostics_match_the_output_path() {
    for field in ["result", "error_message"] {
        let definition: WorkflowDefinition = serde_json::from_value(json!({
            "description":"Converge successful or handled Tool output",
            "block":{
                "nodes":{
                    "start":{"type":"start"},
                    "check":{"type":"tool","selector":{"origin":"builtin","name":"check"},
                        "arguments":{"type":"literal","value":{"passed":true,"label":"fixed"}},
                        "result":{"type":"json","schema":schema(json!({(field):{"type":"string"}}),&[field])},
                        "on_error":{"type":"fail_branch"}},
                    "fallback":{"type":"template","variables":{},"template":"Handled fallback"},
                    "merge":{"type":"aggregate","grouped":false,"groups":[{"name":"output","output_type":"string","variables":[["check",field],["fallback","output"]]}]},
                    "done":{"type":"return","outputs":[{"variable":"result","value_selector":["merge","output"]}]}
                },
                "edges":[{"from":"start","to":"check"},{"from":"check","to":"merge"},
                    {"from":"check","to":"fallback","port":"fail"},{"from":"fallback","to":"merge"},{"from":"merge","to":"done"}]
            }
        })).unwrap();
        let plane = workflow_test_plane(1);
        let probe = Probe::new(ToolExecutionStatus::Failed {
            error: "original failure diagnostic".into(),
        });
        let context = context(&plane, probe.clone(), full_access_lifecycle());
        let (_, cancellation) = workflow_cancellation();
        let value = workflow_runtime(&plane)
            .run_test_foreground(
                Arc::new(compile_test(definition).unwrap()),
                ToolCallId::new("aggregate-fail-branch"),
                context,
                json!({}),
                cancellation,
            )
            .await
            .unwrap();
        assert_eq!(
            value,
            json!({"result":"Handled fallback"}),
            "selector {field}"
        );
        assert_eq!(probe.starts.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn tool_failure_handling_is_validated_at_compile() {
    let compile = |failure: Value| {
        let mut definition = program_definition();
        let WorkflowNodeDefinition::Tool {
            retry, on_error, ..
        } = definition.block.nodes.get_mut("check").unwrap()
        else {
            unreachable!()
        };
        *retry = serde_json::from_value(failure["retry"].clone()).unwrap();
        *on_error = serde_json::from_value(failure["on_error"].clone()).unwrap_or_default();
        compile_test(definition)
    };
    assert!(compile(json!({"retry":{"max_retries":11,"interval_seconds":0.1}})).is_err());
    assert!(compile(json!({"retry":{"max_retries":1,"interval_seconds":0.05}})).is_err());
    assert!(compile(json!({"on_error":{"type":"default_value","value":{"passed":"no"}}})).is_err());
    assert!(compile(json!({"on_error":{"type":"default_value","value":{"passed":false}}})).is_ok());
    let error = compile(json!({"on_error":{"type":"fail_branch"}})).unwrap_err();
    assert!(error.to_string().contains("no fail connection"), "{error}");
}

#[test]
fn workflow_bash_advertises_foreground_arguments() {
    let bash = crate::runtime::workflow::selectable_builtin_tools()
        .into_iter()
        .find(|tool| tool.name == "bash")
        .expect("Bash is a workflow tool");
    assert!(bash.input_schema["properties"].get("command").is_some());
    assert!(
        bash.input_schema["properties"]
            .get("timeout_seconds")
            .is_some()
    );
    assert!(
        bash.input_schema["properties"]
            .get("run_in_background")
            .is_none()
    );
    assert_eq!(
        bash.input_schema["required"],
        json!(["command", "timeout_seconds"])
    );
    assert_eq!(bash.input_schema["additionalProperties"], false);
    assert_eq!(
        bash.input_schema["properties"].as_object().unwrap().len(),
        3
    );
    assert!(bash.input_schema["properties"].get("description").is_some());
    assert!(!bash.description.contains("run_in_background"));
}

#[test]
fn tool_results_are_declared_by_the_tool() {
    let choices = crate::runtime::workflow::selectable_builtin_tools();
    assert!(choices.iter().all(|tool| tool.name != "ask_user_question"));
    let result = |name: &str| {
        choices
            .iter()
            .find(|tool| tool.name == name)
            .unwrap()
            .result
            .clone()
    };
    assert_eq!(result("read"), WorkflowToolResult::Text {});
    let WorkflowToolResult::Json { schema } = result("bash") else {
        panic!("bash declares its structured result")
    };
    assert_eq!(
        schema["required"],
        json!(["exit_code", "stdout", "stderr", "combined"])
    );
    for open in [
        json!({"type":"object","properties":{"result":{"type":"string"}},"required":["result"],"x-fastmcp-wrap-result":true}),
        json!({"type":"string"}),
    ] {
        assert_eq!(
            crate::runtime::workflow::tool::tool_result_declared(Some(&open)),
            WorkflowToolResult::Text {}
        );
    }
    assert_eq!(
        crate::runtime::workflow::tool::tool_result_declared(None),
        WorkflowToolResult::Text {}
    );
    let mut text = terminal(ToolExecutionStatus::Success);
    text.content = vec![
        ToolResultContent::Text(rustx_transcript::message::content::TextBlock { text: "a".into() }),
        ToolResultContent::Json {
            value: json!({"ignored": true}),
        },
        ToolResultContent::Text(rustx_transcript::message::content::TextBlock { text: "b".into() }),
    ];
    assert_eq!(
        crate::runtime::workflow::tool::tool_result_project(
            &WorkflowToolResult::Text {},
            &text,
            &test_instance("check", "check"),
        )
        .unwrap(),
        json!({"text": "a\nb"})
    );
}

fn scoped_context(
    plane: &WorkflowTestPlane,
    registrations: Vec<crate::tools::executor::ValidatedToolRegistration>,
    availability: rustx_declarations::capabilities::availability::CapabilityAvailability,
    lifecycle: crate::agent::AttemptLifecycle,
    tool_runtime: crate::tools::runtime::ConversationToolRuntime,
) -> crate::runtime::workflow::WorkflowExecutionContext {
    let model_catalog = ModelCatalog::from_toml_slice(WORKFLOW_TEST_MODELS.as_bytes()).unwrap();
    let models = ModelBindingRegistry::new(
        model_catalog
            .resolve(&MapCredentialEnvironment::default())
            .unwrap(),
    )
    .unwrap();
    let model = ModelRef::parse("local/model").unwrap();
    let capability = Arc::new(CapabilitySnapshot::new(
        plane.conversation_id.clone(),
        plane.dir.path().join("workspace"),
        CapabilityRevision::new(1),
        Arc::new(ToolRegistry::new()),
        Arc::new(crate::capabilities::AvailableToolCatalog::new(
            registrations,
        )),
        Arc::new(SkillSnapshot::default()),
        ToolEnvironment::new(),
        Arc::new(McpRuntimeLeaseAuthority::empty()),
        Arc::new(BTreeMap::new()),
    ));
    let agents = workflow_test_context_for_generation(
        plane,
        1,
        "Frozen workflow agent instructions",
        WorkflowCatalog::empty(),
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        None,
    );
    let resources = Arc::new(
        crate::runtime::RuntimeResourceSnapshot::new(
            RuntimeResourceRevision::new(1),
            Vec::new(),
            None,
            crate::context::ContextAssembly::new(),
            capability,
        )
        .with_subagent_catalog(agents.agent.resources().subagents().clone())
        .with_capability_availability(availability),
    );
    let agent = crate::runtime::subagent::NativeExecutionContext::test_context(
        crate::runtime::identity::AttemptId::new("workflow-test-attempt"),
        resources,
        SessionModelConfig::of(model),
        models,
        ApprovalMode::Plan,
    );
    let services = Arc::new(NativeInvocationServices {
        task: None,
        lifecycle,
        runtime: tool_runtime,
        clock: Arc::new(rustx_transcript::runtime::monotonic::ManualMonotonicClock::new()),
        leaf_policy: rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        execution: rustx_events::runtime::interaction::InteractionExecution::Attempt {
            attempt_id: agent.attempt_id().unwrap().clone(),
            turn: 1,
        },
        descendants: rustx_host::tools::NativeChildScope::default(),
    });
    crate::runtime::workflow::WorkflowExecutionContext::new(agent, services)
}

fn write_program() -> Arc<WorkflowProgram> {
    Arc::new(
        compile_test(
            serde_json::from_value::<WorkflowDefinition>(json!({
                "description":"write through the admitted client","timeout_seconds":0.1,
                "block": {
                    "input":schema(json!({}), &[]),
                    "nodes": {"workflow_start":{"type":"start"},
                        "write":{"type":"tool","selector":{"origin":"builtin","name":"write"},
                            "arguments":{"type":"object","fields":{
                                "path":{"type":"literal","value":"created.txt"},
                                "content":{"type":"literal","value":"from workflow\n"}}},
                            "result":{"type":"text"}},
                        "done":{"type":"return","outputs":[]}},
                    "edges": [{"from":"workflow_start","to":"write"},{"from":"write","to":"done"}],}
            }))
            .unwrap(),
        )
        .unwrap(),
    )
}

fn bound_plane(
    plane: &WorkflowTestPlane,
    lifecycle: crate::agent::AttemptLifecycle,
) -> (
    crate::runtime::workflow::WorkflowExecutionContext,
    crate::session_execution_support::ExecutionFixture,
) {
    let workspace = plane.dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let execution = crate::session_execution_support::ExecutionFixture::new(&workspace);
    let tool_runtime = crate::tools::runtime::ConversationToolRuntime::from_config(
        plane.conversation_id.clone(),
        crate::tools::runtime::ToolRuntimeConfig {
            execution_scope: Some(execution.scope.clone()),
            ..crate::tools::runtime::ToolRuntimeConfig::new(
                &workspace,
                plane.dir.path().join("artifacts"),
            )
        },
    )
    .unwrap();
    let mut registry = ToolRegistry::new();
    crate::tools::native::register_native_tools(
        &mut registry,
        crate::tools::native::NativeToolResources {
            subagent_catalog: crate::runtime::subagent::AgentCatalog::empty(),
            background: tool_runtime.background().clone(),
            subagents: None,
        },
        crate::tools::native::NativeToolPolicies::default(),
    )
    .unwrap();
    (
        scoped_context(
            plane,
            registry.validated_registrations(),
            rustx_declarations::capabilities::availability::CapabilityAvailability::new(),
            lifecycle,
            tool_runtime,
        ),
        execution,
    )
}

#[tokio::test]
async fn workflow_write_prepares_authorizes_and_commits_through_the_client() {
    let plane = workflow_test_plane(1);
    let workspace = plane.dir.path().join("workspace");
    let (context, _execution) = bound_plane(&plane, full_access_lifecycle());
    let runtime = workflow_runtime(&plane);
    let (_, cancellation) = workflow_cancellation();
    runtime
        .run_test_foreground(
            write_program(),
            ToolCallId::new("workflow-write"),
            context,
            json!({}),
            cancellation,
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(workspace.join("created.txt")).unwrap(),
        "from workflow\n"
    );

    let plane = workflow_test_plane(1);
    let workspace = plane.dir.path().join("workspace");
    let (context, _execution) = bound_plane(
        &plane,
        crate::agent::AttemptLifecycle::from_policy(
            crate::agent::lifecycle::ConfiguredApprovalPolicy::new(
                rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::Plan,
            ),
        ),
    );
    let runtime = workflow_runtime(&plane);
    let (_, cancellation) = workflow_cancellation();
    let error = runtime
        .run_test_foreground(
            write_program(),
            ToolCallId::new("workflow-write-denied"),
            context,
            json!({}),
            cancellation,
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.execution_status(),
        ToolExecutionStatus::Denied {
            reason: "plan mode allows Write/Edit only for workspace-root PLAN.md".into()
        }
    );
    assert!(!workspace.join("created.txt").exists());
}

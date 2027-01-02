use super::*;
use crate::runtime::permission::review::{PermissionReviewPort, PermissionReviewVerdict};
use crate::tools::executor::ToolRegistration;
use rustx_declarations::runtime::permission::resource::{
    ResourcePermissionSet, ResourcePermissionValue,
};
use rustx_transcript::tools::types::ToolInvocationId;
use serde_json::{Value, json};
use {
    crate::tools::invocation::{
        FixedLeafArguments, NativeInvocationScope, NativeInvocationServices, invoke_fixed_leaf,
    },
    rustx_host::tools::NativeChildScope,
};
use {
    rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode,
    rustx_transcript::runtime::cancellation::CancellationSignal,
    rustx_transcript::runtime::monotonic::ManualMonotonicClock,
};

#[derive(Default)]
struct Reviews(Mutex<Vec<Value>>);

impl PermissionReviewPort for Reviews {
    fn review<'a>(
        &'a self,
        view: &'a PreToolView<'a>,
        _reason: &'a str,
        _cancel: &'a CancellationSignal,
    ) -> BoxFuture<'a, PermissionReviewVerdict> {
        self.0.lock().unwrap().push(view.arguments.clone());
        Box::pin(async {
            PermissionReviewVerdict::Deny {
                explanation: "reviewed".into(),
            }
        })
    }
}

#[derive(Default)]
struct Executions {
    starts: AtomicUsize,
    native: Option<Arc<dyn ToolExecutor>>,
}

impl ToolExecutor for Executions {
    fn progress_capability(&self) -> ToolProgressCapability {
        self.native
            .as_ref()
            .map_or(ToolProgressCapability::None, |tool| {
                tool.progress_capability()
            })
    }

    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        if let Some(tool) = &self.native {
            return tool.start(invocation, context);
        }
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async { crate::tools::native::support::success_json(json!({"ok":true})) }),
            context.cancellation.clone(),
        )
    }
}

fn mcp() -> ToolDefinition {
    let mut tool = parallel_tool("lookup", "mcp-example-lookup");
    tool.origin = ToolOrigin::Mcp {
        server_id: crate::runtime::identity::McpServerId::new("example"),
        source: None,
        plugin: None,
        annotations: None,
    };
    tool
}

async fn dispatch(
    services: &NativeInvocationServices,
    entry: &ToolRegistration,
    args: Value,
    index: usize,
) -> ToolExecutionStatus {
    let cancellation = ExecutionCancellation::detached(
        CancellationSignal::new(),
        CancellationReason::UserRequested,
    );
    let scope = NativeInvocationScope::new(
        services,
        std::slice::from_ref(entry),
        services.runtime.environment(),
        &cancellation,
    );
    invoke_fixed_leaf(
        &scope,
        ToolInvocationId::Agent {
            call_id: ToolCallId::new(format!("{}-{index}", entry.definition.name)),
        },
        &entry.definition,
        &FixedLeafArguments::Native(args),
        None,
        |_| Ok(()),
    )
    .await
    .unwrap()
    .result
    .status
}

fn services(
    runtime: &crate::tools::runtime::ConversationToolRuntime,
    reviews: Arc<Reviews>,
    prompts: Arc<ScriptedInteractionRendezvous>,
) -> NativeInvocationServices {
    NativeInvocationServices {
        task: None,
        lifecycle: AttemptLifecycle::from_policy(
            crate::agent::lifecycle::ConfiguredApprovalPolicy::new(ApprovalMode::Automatic)
                .with_reviewer(reviews),
        )
        .with_test_interaction_rendezvous(prompts),
        runtime: runtime.clone(),
        clock: Arc::new(ManualMonotonicClock::new()),
        leaf_policy: rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        execution: rustx_events::runtime::interaction::InteractionExecution::Attempt {
            attempt_id: AttemptId::new("batch"),
            turn: 1,
        },
        descendants: NativeChildScope::default(),
    }
}

#[tokio::test]
async fn automatic_executes_each_routine_family_one_hundred_times_without_review() {
    let fixture = common::native_fixture_with_execution(vec![]);
    let reviews = Arc::new(Reviews::default());
    let prompts = ScriptedInteractionRendezvous::new(Vec::new());
    let services = services(&fixture.runtime, reviews.clone(), prompts.clone());
    for (group, operation) in [
        "write",
        "rewrite",
        "edit",
        "git status",
        "cargo test",
        "cargo build",
        "lookup",
    ]
    .into_iter()
    .enumerate()
    {
        let name = match operation {
            "git status" | "cargo test" | "cargo build" => "bash",
            "rewrite" => "write",
            other => other,
        };
        let mut registration = if name == "lookup" {
            ToolRegistration::plain(mcp(), Arc::new(Executions::default()))
        } else {
            fixture
                .registry
                .registrations()
                .into_iter()
                .find(|entry| entry.definition.name == name)
                .unwrap()
        };
        let executions = Arc::new(Executions {
            native: matches!(name, "write" | "edit").then(|| registration.executor.clone()),
            ..Default::default()
        });
        registration.executor = executions.clone();
        for index in 0..100 {
            let path = format!("report-{index}.txt");
            let args = match operation {
                "write" => json!({"path":path, "content":format!("row {index}")}),
                "rewrite" => {
                    json!({"path":"report.txt", "content":"x".repeat(if index == 99 { 70 * 1024 } else {index + 1})})
                }
                "edit" => {
                    std::fs::write(fixture.runtime.workspace().root().join(&path), "old").unwrap();
                    json!({"path":path,"edits":[{"oldText":"old","newText":index.to_string()}]})
                }
                "lookup" => json!({"value":index}),
                command => json!({"command":command, "timeout_seconds":30}),
            };
            let status = dispatch(&services, &registration, args, group * 100 + index).await;
            assert_eq!(status, ToolExecutionStatus::Success, "{operation} {index}");
            let root = fixture.runtime.workspace().root();
            match operation {
                "write" => assert_eq!(
                    std::fs::read_to_string(root.join(path)).unwrap(),
                    format!("row {index}")
                ),
                "edit" => assert_eq!(
                    std::fs::read_to_string(root.join(path)).unwrap(),
                    index.to_string()
                ),
                "rewrite" => assert_eq!(
                    std::fs::metadata(root.join("report.txt")).unwrap().len(),
                    if index == 99 {
                        70 * 1024
                    } else {
                        index as u64 + 1
                    }
                ),
                _ => {}
            }
        }
        assert_eq!(executions.starts.load(Ordering::SeqCst), 100, "{operation}");
        assert!(reviews.0.lock().unwrap().is_empty(), "{operation}");
        assert!(prompts.requests.lock().unwrap().is_empty(), "{operation}");
    }
}

#[tokio::test]
async fn automatic_reviews_the_complete_command_and_enforces_explicit_mcp_rules() {
    let fixture = common::native_fixture();
    let reviews = Arc::new(Reviews::default());
    let (tx, rx) = oneshot::channel();
    tx.send(InteractionOutcome::Responded {
        response: InteractionResponse::Approval {
            decision: ApprovalDecision::Allow,
        },
    })
    .unwrap();
    let prompts = ScriptedInteractionRendezvous::new(vec![rx]);
    let services = services(&fixture.runtime, reviews.clone(), prompts.clone());
    let executions = Arc::new(Executions::default());
    let bash = fixture
        .registry
        .definitions()
        .into_iter()
        .find(|d| d.name == "bash")
        .unwrap();
    let registration = ToolRegistration::plain(bash, executions.clone());
    let args = json!({"command":"git status && cargo test && git push","timeout_seconds":30});
    assert!(matches!(
        dispatch(&services, &registration, args.clone(), 0).await,
        ToolExecutionStatus::Denied { .. }
    ));
    assert_eq!(*reviews.0.lock().unwrap(), [args]);
    let mut mcp = ToolRegistration::plain(mcp(), executions.clone());
    for (index, policy) in [ResourcePermissionValue::Deny, ResourcePermissionValue::Ask]
        .into_iter()
        .enumerate()
    {
        mcp.resource_permissions = Some(ResourcePermissionSet {
            automatic: policy,
            ..Default::default()
        });
        let status = dispatch(&services, &mcp, json!({"value":"one"}), index).await;
        assert_eq!(
            matches!(status, ToolExecutionStatus::Denied { .. }),
            index == 0
        );
        assert_eq!(executions.starts.load(Ordering::SeqCst), index);
        assert_eq!(prompts.requests.lock().unwrap().len(), index);
        assert_eq!(reviews.0.lock().unwrap().len(), 1);
    }
}

#[cfg(unix)]
use super::*;

#[cfg(unix)]
#[tokio::test]
async fn manual_execution_returns_the_task_after_skipping_a_large_model_graph() {
    use crate::runtime::identity::AttemptId;
    use crate::runtime::workflow::WorkflowExecutionContext;
    use rustx_transcript::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
    use {
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode,
        rustx_transcript::runtime::types::CancellationReason,
    };

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let current = fixture(
        &workspace,
        &Inputs {
            kind: NodeKind::LargeModelGraph,
            ..Inputs::default()
        },
    );
    let conversation = current.binding.conversation_id.clone();
    let store = Arc::new(rustx_session::Session::in_memory(conversation.clone()).unwrap());
    let clock = Arc::new(rustx_transcript::runtime::monotonic::ManualMonotonicClock::new());
    let runtime = super::uncertain::native_runtime(&current, &store, clock.clone());
    let attempt_id = AttemptId::new("manual-workflow-attempt");
    let agent = crate::runtime::subagent::NativeExecutionContext::test_context(
        attempt_id.clone(),
        current.resources,
        current.model,
        current.models,
        ApprovalMode::FullAccess,
    )
    .with_workflow_models(
        crate::runtime::auxiliary::executor::AuxiliaryExecutor::for_test(
            store.clone(),
            clock.clone(),
        )
        .unwrap(),
    );
    let services = Arc::new(crate::tools::invocation::NativeInvocationServices {
        task: None,
        lifecycle: crate::agent::AttemptLifecycle::full_access(),
        runtime: crate::tools::runtime::ConversationToolRuntime::new(
            conversation,
            workspace,
            root.path().join("artifacts"),
        )
        .unwrap(),
        clock,
        leaf_policy: current.policy.tool_deadline,
        execution: rustx_events::runtime::interaction::InteractionExecution::Attempt {
            attempt_id,
            turn: 1,
        },
        descendants: rustx_host::tools::NativeChildScope::default(),
    });
    let cancellation = ExecutionCancellation::detached(
        CancellationSignal::new(),
        CancellationReason::UserRequested,
    );
    let returned = runtime
        .run_foreground(
            id(),
            None,
            WorkflowExecutionContext::new(agent, services),
            args(),
            cancellation,
        )
        .await
        .unwrap();
    assert_eq!(returned, json!({"answer": "Review this"}));
}

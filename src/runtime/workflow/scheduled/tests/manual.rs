#[cfg(unix)]
use super::*;

#[cfg(unix)]
#[tokio::test]
async fn manual_execution_returns_the_task_after_skipping_a_large_model_graph() {
    use crate::runtime::cancellation::{CancellationSignal, ExecutionCancellation};
    use crate::runtime::identity::AttemptId;
    use crate::runtime::types::{ApprovalMode, CancellationReason};
    use crate::runtime::workflow::WorkflowExecutionContext;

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
    let store =
        Arc::new(crate::durable::SqliteConversationStore::in_memory(conversation.clone()).unwrap());
    let clock = Arc::new(crate::runtime::ManualMonotonicClock::new());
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
        lifecycle: crate::agent::AttemptLifecycle::default()
            .with_approval_mode(ApprovalMode::FullAccess),
        runtime: crate::tools::runtime::ConversationToolRuntime::new(
            conversation,
            workspace,
            root.path().join("artifacts"),
        )
        .unwrap(),
        clock,
        leaf_policy: current.policy.tool_deadline,
        execution: crate::runtime::interaction::InteractionExecution::Attempt {
            attempt_id,
            turn: 1,
        },
        descendants: crate::tools::invocation::NativeChildScope::default(),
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

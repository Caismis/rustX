//! Exercise the private Activation channel against a real Session Execution Client.

use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::time::timeout;

use super::*;
use crate::capabilities::selection::{RouteStatus, ToolOwner, ToolRoute};
use crate::runtime::ExecutionCancellation;
use crate::runtime::identity::ToolId;
use crate::runtime::subagent::ipc::{
    SubagentChildSpec,
    jobs::{Client, Relay},
};
use crate::runtime::subagent::session_store_path;
use crate::session_execution_support::ExecutionFixture;
use crate::tools::background::{JobKillOutcome, JobStatus};
use crate::tools::invocation::ForegroundHandoff;
use crate::tools::runtime::ConversationToolRuntime;
use crate::tools::types::{
    ToolExecutionStatus, ToolInvocation, ToolInvocationId, ToolInvocationMode, ToolResultContent,
};

const GUARD: Duration = Duration::from_secs(20);

async fn child(plane: &TestPlane, ordinal: u64) -> SubagentChildSpec {
    child_with_terminal(plane, ordinal, &SubagentTerminalMode::Normal).await
}

async fn child_with_terminal(
    plane: &TestPlane,
    ordinal: u64,
    terminal: &SubagentTerminalMode,
) -> SubagentChildSpec {
    let config = &plane.registry.config;
    let plan = &config.spawn;
    let conversation = ConversationId::new(format!("conv_01900000-0000-7000-8000-{ordinal:012}"));
    let root = plan
        .allocate_child_runtime_root(&conversation, &CancellationSignal::new())
        .await
        .unwrap();
    let database = session_store_path(plan.product_root.root(), &plan.session_id);
    crate::durable::SqliteConversationStore::open(conversation.clone(), &database).unwrap();
    let mut frozen = resolved("explore");
    frozen
        .environment
        .push(("CHILD_MARKER".into(), format!("agent-{ordinal}")));
    for name in ["bash", "job_list", "job_output", "job_kill"] {
        frozen.selection.routes.native.insert(
            name.into(),
            ToolRoute {
                owner: if name == "bash" {
                    ToolOwner::Builtin
                } else {
                    ToolOwner::Jobs
                },
                configured: None,
                direct: RouteStatus::Allowed,
                script: RouteStatus::Allowed,
            },
        );
    }
    plan.child_spec(
        &SubagentId::for_conversation(&plane.conversation_id, ordinal),
        &conversation,
        &AgentId::new(format!("agent-{ordinal}")),
        &config.agent_id,
        &frozen,
        crate::runtime::types::ApprovalMode::FullAccess,
        crate::runtime::subagent::InheritedExecutionPolicy::default(),
        &root,
        &config.workspace,
        terminal,
    )
}

async fn activate(plane: &TestPlane, spec: &SubagentChildSpec) -> (Relay, Client) {
    let (parent, child) = UnixStream::pair().unwrap();
    let (relay, client) = tokio::try_join!(
        Relay::start(&parent, &plane.registry, spec),
        Client::open(&child)
    )
    .unwrap();
    relay.delegate();
    (relay, client)
}

fn invocation(name: &str, arguments: serde_json::Value) -> ToolInvocation {
    ToolInvocation {
        id: ToolInvocationId::Agent {
            call_id: ToolCallId::new(format!("call-{name}")),
        },
        tool_id: ToolId::new(format!("tool-{name}")),
        tool_name: name.into(),
        mode: ToolInvocationMode::Foreground,
        arguments,
    }
}

fn cancellation() -> ExecutionCancellation {
    ExecutionCancellation::detached(
        CancellationSignal::new(),
        CancellationReason::ParentCancelled,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workflow_agent_controls_only_its_own_job_after_reactivation() {
    let mut plane = plane(2);
    let execution = ExecutionFixture::new(&plane.registry.config.workspace);
    plane.registry = plane
        .registry
        .with_execution_scope(Some(execution.scope.clone()));
    let terminal = workflow_spec(&plane.conversation_id, "run the build")
        .admission
        .terminal;
    let owner = child_with_terminal(&plane, 1, &terminal).await;
    let other = child(&plane, 2).await;
    let (relay, client) = activate(&plane, &owner).await;
    let mut shell = invocation(
        "bash",
        serde_json::json!({"command":"exec sleep 120","run_in_background":true}),
    );
    shell.mode = ToolInvocationMode::Background;
    let receipt = job_reply(&client, &shell).await;
    let id = &receipt["job_id"];
    assert!(id.is_string());
    drop(client);
    timeout(GUARD, relay.settle()).await.unwrap().unwrap();

    let list = invocation("job_list", serde_json::json!({}));
    let output = invocation("job_output", serde_json::json!({"job_id":id}));
    let kill = invocation("job_kill", serde_json::json!({"job_id":id}));
    let (relay, client) = activate(&plane, &other).await;
    assert_eq!(
        job_reply(&client, &list).await["jobs"],
        serde_json::json!([])
    );
    for call in [&output, &kill] {
        let denied = timeout(GUARD, client.invoke(call, None, &cancellation()))
            .await
            .unwrap();
        assert!(matches!(denied.status, ToolExecutionStatus::Failed { .. }));
    }
    drop(client);
    relay.settle().await.unwrap();

    let (relay, client) = activate(&plane, &owner).await;
    let jobs = job_reply(&client, &list).await;
    assert_eq!(jobs["jobs"][0]["id"], *id);
    assert_eq!(jobs["jobs"][0]["owner_agent_id"], "workflow");
    assert_eq!(job_reply(&client, &output).await["job"]["id"], *id);
    assert_eq!(job_reply(&client, &kill).await["outcome"], "stopped");
    assert_eq!(
        job_reply(&client, &kill).await["outcome"],
        "already_finished"
    );
    drop(client);
    relay.settle().await.unwrap();
    assert_eq!(plane.registry.drain_child_jobs().await.len(), 0);
    execution.settle().await;
}

async fn job_reply(client: &Client, call: &ToolInvocation) -> serde_json::Value {
    let result = timeout(GUARD, client.invoke(call, None, &cancellation()))
        .await
        .unwrap();
    assert_eq!(result.status, ToolExecutionStatus::Success, "{result:?}");
    let Some(ToolResultContent::Json { value }) = result.content.into_iter().next() else {
        panic!("expected a JSON Job reply")
    };
    value
}

#[tokio::test]
async fn missing_job_control_refuses_the_channel_before_dispatch() {
    let plane = plane(2);
    let mut spec = child(&plane, 1).await;
    spec.resolved.selection.routes.native.remove("job_kill");
    let (parent, _child) = UnixStream::pair().unwrap();
    let error = Relay::start(&parent, &plane.registry, &spec)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("reachable Job controls"));
    assert!(plane.registry.job_owners().is_empty());
}

fn assert_one_pending_item(mailbox: &ConversationInboundMailbox) {
    assert_eq!(
        mailbox
            .select_pending_batch()
            .unwrap()
            .unwrap()
            .items()
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inactive_job_survives_reactivation_and_only_its_owner_and_root_can_control_it() {
    let mut plane = plane(2);
    let workspace = plane.registry.config.workspace.clone();
    let execution = ExecutionFixture::new(&workspace);
    plane.registry = plane
        .registry
        .with_execution_scope(Some(execution.scope.clone()));
    let spec = child(&plane, 1).await;
    let sibling = child(&plane, 2).await;
    let runtime = ConversationToolRuntime::new(
        plane.conversation_id.clone(),
        &workspace,
        plane.dir.path().join("artifacts"),
    )
    .unwrap();
    let root = runtime.background();
    let agents = plane.registry.clone();
    root.bind_job_owner(plane.registry.config.agent_id.clone(), move || {
        agents.job_owners()
    })
    .unwrap();

    let (relay, client) = activate(&plane, &spec).await;
    let shell = invocation(
        "bash",
        serde_json::json!({"command": "echo \"$CHILD_MARKER\"; echo $$ >> started; exec sleep 120"}),
    );
    let handoff = ForegroundHandoff::new(Duration::from_secs(1));
    let receipt = timeout(
        GUARD,
        client.invoke(&shell, Some(&handoff), &cancellation()),
    )
    .await
    .unwrap();
    assert_eq!(receipt.status, ToolExecutionStatus::Success, "{receipt:?}");
    drop(client);
    timeout(GUARD, relay.settle()).await.unwrap().unwrap();

    let list = root.job_list().unwrap();
    let [job] = list.jobs.as_slice() else {
        panic!("{list:?}")
    };
    assert_eq!(job.owner_agent_id, spec.child_agent_id);
    assert_eq!(job.status, JobStatus::Running);
    let ToolResultContent::Json { value } = &receipt.content[0] else {
        panic!("expected receipt")
    };
    assert_eq!(value["job_id"], job.id.to_string());
    assert_eq!(value["background_reason"], "foreground_timeout");
    let log = root.job_output(job.id, None).await.unwrap();
    assert!(log.output.contains("agent-1"), "{log:?}");
    let path = std::path::Path::new(value["full_output_path"].as_str().unwrap());
    assert_delegated_log(
        &execution.scope,
        &workspace,
        &spec.child_conversation_id,
        &sibling.child_conversation_id,
        path,
    )
    .await;
    let (other, client) = activate(&plane, &sibling).await;
    assert_eq!(client.supervised().len(), 0);
    let kill = invocation("job_kill", serde_json::json!({"job_id": job.id}));
    let denied = client.invoke(&kill, None, &cancellation()).await;
    assert!(matches!(denied.status, ToolExecutionStatus::Failed { .. }));
    drop(client);
    other.settle().await.unwrap();

    let (resumed, client) = activate(&plane, &spec).await;
    assert_eq!(client.supervised().len(), 1);
    let store = recover_child_jobs(&plane, &spec, &client);
    let read = invocation("job_output", serde_json::json!({"job_id": job.id}));
    let result = client.invoke(&read, None, &cancellation()).await;
    assert_eq!(result.status, ToolExecutionStatus::Success);
    drop(client);
    resumed.settle().await.unwrap();
    let mailbox = &plane.registry.config.mailbox;
    let mut notification = mailbox.subscribe_pending();
    let killed = timeout(GUARD, root.job_kill(job.id, None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(killed.outcome, JobKillOutcome::Stopped);
    timeout(GUARD, notification.changed())
        .await
        .unwrap()
        .unwrap();
    assert_one_pending_item(mailbox);
    let child_inbox = ConversationInboundMailbox::over_store(Arc::new(store));
    assert_one_pending_item(&child_inbox);
    assert_eq!(
        std::fs::read_to_string(workspace.join("started"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(plane.registry.drain_child_jobs().await.len(), 0);
    execution.settle().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activation_shutdown_stops_only_foreground_work_and_session_drain_stops_the_job() {
    struct FailOnPublicationError;
    impl crate::tools::background::BackgroundDurabilityFailureSink for FailOnPublicationError {
        fn terminal_publication_failed(
            &self,
            _: &crate::runtime::identity::ToolExecutionId,
            diagnostic: String,
        ) {
            panic!("{diagnostic}");
        }
    }
    let mut plane = plane(2);
    let workspace = plane.registry.config.workspace.clone();
    let execution = ExecutionFixture::new(&workspace);
    plane.registry = plane
        .registry
        .with_execution_scope(Some(execution.scope.clone()));
    let lifecycle = crate::runtime::types::ConversationLifecycle::new();
    plane.registry.config.mailbox.bind_inactive(&lifecycle);
    plane
        .registry
        .install_job_supervision(lifecycle.clone(), Arc::new(FailOnPublicationError));
    assert!(lifecycle.activate());
    let spec = child(&plane, 1).await;
    let (relay, client) = activate(&plane, &spec).await;
    let mut background = invocation("bash", serde_json::json!({"command":"exec sleep 120"}));
    background.mode = ToolInvocationMode::Background;
    let receipt = timeout(GUARD, client.invoke(&background, None, &cancellation()))
        .await
        .unwrap();
    assert_eq!(receipt.status, ToolExecutionStatus::Success, "{receipt:?}");
    let ready = workspace.join("ready");
    nix::unistd::mkfifo(&ready, nix::sys::stat::Mode::S_IRWXU).unwrap();
    let mut signal = tokio::net::unix::pipe::OpenOptions::new()
        .read_write(true)
        .open_receiver(ready)
        .unwrap();
    let foreground = invocation(
        "bash",
        serde_json::json!({"command":"printf x > ready; exec sleep 120"}),
    );
    let call = tokio::spawn(async move {
        let handoff = ForegroundHandoff::new(Duration::from_secs(90));
        client
            .invoke(&foreground, Some(&handoff), &cancellation())
            .await
    });
    assert_eq!(
        timeout(GUARD, signal.read_u8()).await.unwrap().unwrap(),
        b'x'
    );
    relay.interrupt();
    timeout(GUARD, relay.settle()).await.unwrap().unwrap();
    assert!(matches!(
        call.await.unwrap().status,
        ToolExecutionStatus::Cancelled { .. }
    ));
    let owners = plane.registry.job_owners();
    let [owner] = owners.as_slice() else {
        panic!("expected one child owner")
    };
    assert_eq!(owner.active_snapshot().len(), 1);
    assert!(lifecycle.begin_drain());
    assert!(owner.ensure_job_admission().is_err());
    assert_eq!(
        timeout(GUARD, plane.registry.drain_child_jobs())
            .await
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        owner.job_list().unwrap().jobs[0].status,
        JobStatus::Cancelled
    );
    timeout(GUARD, lifecycle.wait_for_no_admissions())
        .await
        .unwrap();
    assert!(plane.registry.config.mailbox.has_pending().unwrap());
    assert!(lifecycle.mark_quiescent());
    execution.settle().await;
}

async fn assert_delegated_log(
    scope: &crate::local_runtime::session_runtime_manager::SessionExecutionScope,
    workspace: &std::path::Path,
    owner: &ConversationId,
    sibling: &ConversationId,
    path: &std::path::Path,
) {
    use crate::local_runtime::session_runtime_manager::ChildExecutionRelay;
    let foreign = ExecutionFixture::new(workspace);
    assert!(
        matches!(foreign.scope.resolve_bash_output(path, &cancellation()).await, Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied)
    );
    foreign.settle().await;
    let (child, cleanup) = ChildExecutionRelay::reader_for_test(scope, workspace, owner).await;
    let locator = child
        .resolve_bash_output(path, &cancellation())
        .await
        .unwrap()
        .unwrap();
    let page = child
        .read_bash_output(locator, owner.as_str().to_owned(), 1, None, &cancellation())
        .await
        .unwrap();
    assert!(page.text.contains("agent-1"));
    let dir = tempfile::tempdir().unwrap();
    let store =
        crate::tools::ArtifactStore::new(owner.clone(), dir.path().join("delivery")).unwrap();
    let snapshot = child
        .snapshot_delivery(path, &store, &cancellation())
        .await
        .unwrap();
    assert!(
        String::from_utf8(store.read_bounded(&snapshot).unwrap())
            .unwrap()
            .contains("agent-1")
    );
    let other_store =
        crate::tools::ArtifactStore::new(sibling.clone(), dir.path().join("other")).unwrap();
    assert!(
        child
            .snapshot_delivery(path, &other_store, &cancellation())
            .await
            .is_err()
    );
    cleanup.after_child_reaped().await.unwrap();
    let (other, cleanup) = ChildExecutionRelay::reader_for_test(scope, workspace, sibling).await;
    assert!(
        other
            .resolve_bash_output(path, &cancellation())
            .await
            .is_err()
    );
    cleanup.after_child_reaped().await.unwrap();
}

fn recover_child_jobs(
    plane: &TestPlane,
    spec: &SubagentChildSpec,
    client: &Client,
) -> crate::durable::SqliteConversationStore {
    let plan = &plane.registry.config.spawn;
    let database = session_store_path(plan.product_root.root(), &plan.session_id);
    let store = crate::durable::SqliteConversationStore::open(
        spec.child_conversation_id.clone(),
        &database,
    )
    .unwrap();
    crate::runtime::recovery::recover_with_supervised_jobs(
        &store,
        &SystemClock,
        client.supervised(),
    )
    .unwrap();
    store
}

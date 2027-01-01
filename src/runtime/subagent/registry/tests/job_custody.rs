use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::time::timeout;

use super::*;
use crate::runtime::identity::ToolId;
use crate::runtime::subagent::ipc::{
    SubagentChildSpec,
    jobs::{Client, Relay},
};
use crate::runtime::subagent::session_store_path;
use crate::session_execution_support::ExecutionFixture;
use crate::tools::runtime::ConversationToolRuntime;
use rustx_declarations::capabilities::selection::{RouteStatus, ToolOwner, ToolRoute};
use rustx_host::tools::ForegroundHandoff;
use rustx_transcript::runtime::cancellation::ExecutionCancellation;
use rustx_transcript::tools::types::{
    ToolExecutionStatus, ToolInvocation, ToolInvocationId, ToolInvocationMode, ToolResultContent,
};
use {
    crate::tools::background::live_job_output,
    rustx_transcript::tools::background::{JobKillOutcome, JobStatus},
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
    rustx_session::Session::open(conversation.clone(), &database).unwrap();
    let mut frozen = resolved("builder");
    *plane.registry.terminal_grants.lock().unwrap() = Some(super::super::jobs::TerminalGrants {
        roles: [frozen.agent.clone()].into(),
        approval:
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
    });
    frozen.selection.terminal = rustx_transcript::tools::types::TerminalPolicy::Background;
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
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        rustx_events::runtime::subagent::InheritedExecutionPolicy::default(),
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
    plane
        .registry
        .terminal_grants
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .roles
        .clear();
    let denied = client.invoke(&shell, None, &cancellation()).await;
    assert!(matches!(denied.status, ToolExecutionStatus::Failed { .. }));
    let jobs = job_reply(&client, &list).await;
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 1);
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workflow_child_collects_output_before_returning_a_result() {
    let mut plane = plane(1);
    let execution = ExecutionFixture::new(&plane.registry.config.workspace);
    plane.registry = plane
        .registry
        .with_execution_scope(Some(execution.scope.clone()));
    let terminal = workflow_spec(&plane.conversation_id, "run the build")
        .admission
        .terminal;
    let owner = child_with_terminal(&plane, 1, &terminal).await;
    let (relay, client) = activate(&plane, &owner).await;
    let mut shell = invocation(
        "bash",
        serde_json::json!({"command":"printf joined","run_in_background":true}),
    );
    shell.mode = ToolInvocationMode::Background;
    let receipt = job_reply(&client, &shell).await;
    let validate = |value: &serde_json::Value| {
        plane
            .registry
            .validate_workflow_job_result(&owner.child_conversation_id, &value.to_string())
    };
    assert!(validate(&receipt).is_err());
    assert!(
        plane
            .registry
            .validate_workflow_job_result(
                &owner.child_conversation_id,
                receipt["job_id"].as_str().unwrap()
            )
            .is_err()
    );
    let output = invocation(
        "job_output",
        serde_json::json!({"job_id":receipt["job_id"], "wait":true}),
    );
    let mut collected = job_reply(&client, &output).await;
    assert!(collected["output"].as_str().unwrap().contains("joined"));
    validate(&collected).unwrap();
    validate(&serde_json::json!({"rows": receipt["job_id"]})).unwrap();
    assert!(validate(&serde_json::json!({"result": receipt})).is_err());
    collected["output"] = serde_json::json!("invented");
    assert!(validate(&collected).is_err());
    drop(client);
    timeout(GUARD, relay.settle()).await.unwrap().unwrap();
    assert!(
        plane
            .registry
            .drain_workflow_jobs(&owner.child_conversation_id)
            .await
    );
    execution.settle().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workflow_job_drain_is_private_to_the_completed_node() {
    let mut plane = plane(2);
    let execution = ExecutionFixture::new(&plane.registry.config.workspace);
    plane.registry = plane
        .registry
        .with_execution_scope(Some(execution.scope.clone()));
    let terminal = workflow_spec(&plane.conversation_id, "run the build")
        .admission
        .terminal;
    let owner = child_with_terminal(&plane, 1, &terminal).await;
    let sibling = child(&plane, 2).await;
    for spec in [&owner, &sibling] {
        let (relay, client) = activate(&plane, spec).await;
        let mut shell = invocation(
            "bash",
            serde_json::json!({"command":"exec sleep 120","run_in_background":true}),
        );
        shell.mode = ToolInvocationMode::Background;
        assert!(job_reply(&client, &shell).await["job_id"].is_string());
        drop(client);
        timeout(GUARD, relay.settle()).await.unwrap().unwrap();
        assert_eq!(
            plane
                .registry
                .supervised_job_ids(&spec.child_conversation_id)
                .len(),
            1
        );
    }
    assert!(
        timeout(
            GUARD,
            plane
                .registry
                .drain_workflow_jobs(&owner.child_conversation_id)
        )
        .await
        .unwrap()
    );
    assert_eq!(
        plane
            .registry
            .supervised_job_ids(&owner.child_conversation_id)
            .len(),
        0
    );
    assert_eq!(
        plane
            .registry
            .supervised_job_ids(&sibling.child_conversation_id)
            .len(),
        1
    );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn script_in_background_role_cannot_request_soft_handoff_or_outlive_parent_budget() {
    use crate::runtime::identity::{AttemptId, MessageId};
    use rustx_transcript::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
    let mut plane = plane(2);
    let workspace = plane.registry.config.workspace.clone();
    let execution = ExecutionFixture::new(&workspace);
    plane.registry = plane
        .registry
        .with_execution_scope(Some(execution.scope.clone()));
    let spec = child(&plane, 1).await;
    let (relay, client) = activate(&plane, &spec).await;
    let mut script = invocation("bash", serde_json::json!({"command":"touch forged"}));
    script.id = ToolInvocationId::Programmatic {
        attempt_id: AttemptId::new("script"),
        parent: ToolCallOccurrenceRef::new(MessageId::new("parent"), ContentBlockIndex::new(0)),
        child_sequence: 1,
    };
    let handoff = ForegroundHandoff::new(Duration::from_secs(1));
    let result = client
        .invoke(&script, Some(&handoff), &cancellation())
        .await;
    assert!(matches!(result.status, ToolExecutionStatus::Failed { .. }));
    assert!(!workspace.join("forged").exists());
    assert!(plane.registry.job_owners().is_empty());

    script.arguments =
        serde_json::json!({"command":"echo $$ > shell; exec sleep 120", "timeout_seconds":120});
    let bounded =
        cancellation().with_hard_deadline(tokio::time::Instant::now() + Duration::from_secs(2));
    let result = timeout(GUARD, client.invoke(&script, None, &bounded))
        .await
        .unwrap();
    assert_eq!(result.status, ToolExecutionStatus::TimedOut, "{result:?}");
    let pid = std::fs::read_to_string(workspace.join("shell")).unwrap();
    assert_eq!(
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid.trim().parse().unwrap()),
            None
        ),
        Err(nix::errno::Errno::ESRCH)
    );
    assert_eq!(
        job_reply(&client, &invocation("job_list", serde_json::json!({}))).await["jobs"],
        serde_json::json!([])
    );
    relay.settle().await.unwrap();
    execution.settle().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreground_child_rejects_job_ipc_and_settles_descendants_without_jobs() {
    use serde_json::json;
    let mut plane = plane(2);
    let workspace = plane.registry.config.workspace.clone();
    let execution = ExecutionFixture::new(&workspace);
    plane.registry = plane
        .registry
        .with_execution_scope(Some(execution.scope.clone()));
    let mut spec = child(&plane, 1).await;
    spec.resolved.selection.terminal = rustx_transcript::tools::types::TerminalPolicy::Foreground;
    spec.resolved
        .selection
        .routes
        .native
        .retain(|name, _| name == "bash");
    let (relay, client) = activate(&plane, &spec).await;
    for mut args in [
        json!({"run_in_background":false}),
        json!({"job_kind":"ordinary"}),
        json!({"job_intent":"failure_only"}),
        json!({}),
    ] {
        let mode = args == json!({});
        args["command"] = json!("touch forged");
        let mut call = invocation("bash", args);
        if mode {
            call.mode = ToolInvocationMode::Background;
        }
        let denied = client.invoke(&call, None, &cancellation()).await;
        assert!(matches!(denied.status, ToolExecutionStatus::Failed { .. }));
    }
    let handoff = ForegroundHandoff::new(Duration::from_secs(1));
    let forged = invocation("bash", json!({"command":"touch forged"}));
    let denied = client
        .invoke(&forged, Some(&handoff), &cancellation())
        .await;
    assert!(matches!(denied.status, ToolExecutionStatus::Failed { .. }));
    for name in crate::tools::native::jobs::NAMES {
        let denied = client
            .invoke(&invocation(name, json!({})), None, &cancellation())
            .await;
        assert!(matches!(denied.status, ToolExecutionStatus::Failed { .. }));
    }
    assert!(!workspace.join("forged").exists());
    assert!(plane.registry.job_owners().is_empty());
    let short = invocation("bash", json!({"command":"printf short > completed"}));
    let result = timeout(GUARD, client.invoke(&short, None, &cancellation()))
        .await
        .unwrap();
    assert_eq!(result.status, ToolExecutionStatus::Success, "{result:?}");
    assert_eq!(
        std::fs::read_to_string(workspace.join("completed")).unwrap(),
        "short"
    );
    let long = invocation(
        "bash",
        json!({"command":"sleep 120 & echo $$ $! > tree; wait", "timeout_seconds":1}),
    );
    let result = timeout(GUARD, client.invoke(&long, None, &cancellation()))
        .await
        .unwrap();
    assert_eq!(result.status, ToolExecutionStatus::TimedOut, "{result:?}");
    let tree = std::fs::read_to_string(workspace.join("tree")).unwrap();
    assert_eq!(tree.split_whitespace().count(), 2);
    for pid in tree.split_whitespace() {
        let pid = nix::unistd::Pid::from_raw(pid.parse().unwrap());
        assert_eq!(
            nix::sys::signal::kill(pid, None),
            Err(nix::errno::Errno::ESRCH)
        );
    }
    relay.settle().await.unwrap();
    for owner in plane.registry.job_owners() {
        assert_eq!(owner.job_list().unwrap().jobs.len(), 0);
    }
    execution.settle().await;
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
    assert!(error.to_string().contains("missing job_kill"));
    assert!(plane.registry.job_owners().is_empty());
}

fn assert_one_pending_item(mailbox: &ConversationInboundMailbox) {
    assert_eq!(
        mailbox.select_pending_batch().unwrap().unwrap().items.len(),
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
    let log = timeout(GUARD, live_job_output(root, job.id, None))
        .await
        .unwrap();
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
    let child_inbox = ConversationInboundMailbox::for_session(Arc::new(store));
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
    impl rustx_transcript::tools::background::BackgroundDurabilityFailureSink
        for FailOnPublicationError
    {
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
    let lifecycle = rustx_transcript::runtime::types::ConversationLifecycle::new();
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
    let foreign = ExecutionFixture::new(workspace);
    assert!(
        foreign
            .scope
            .snapshot_delivery(path, &store, &cancellation())
            .await
            .is_err()
    );
    foreign.settle().await;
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
) -> rustx_session::Session {
    let plan = &plane.registry.config.spawn;
    let database = session_store_path(plan.product_root.root(), &plan.session_id);
    let store =
        rustx_session::Session::open(spec.child_conversation_id.clone(), &database).unwrap();
    rustx_session::recovery::attach(&store, &SystemClock, client.supervised(), false).unwrap();
    store
}

async fn hook_child() -> (TestPlane, ExecutionFixture, SubagentChildSpec) {
    use crate::runtime::hooks::lifecycle::LifecycleHooks;
    let mut plane = plane(1);
    let workspace = plane.registry.config.workspace.clone();
    let execution = ExecutionFixture::new(&workspace);
    let layer = crate::local_runtime::authoring::RuntimeLayer {
        hooks:Some(serde_json::from_value(serde_json::json!([{"id":"gate","phase":"pre_tool_use","tool_id":"builtin:todo_write","deadline_seconds":10,"handler":{"type":"command","argv":["/bin/sh","-c",r#"cat >> received && printf '%s' '{"version":1,"result":{"decision":"allow"}}'"#]}}])).unwrap()),

        ..Default::default()
    };
    let mut policy = layer.resolve().unwrap();
    let mut ungranted = policy.hooks[0].clone();
    ungranted.workspace = true;
    policy.hooks.push(ungranted);
    let mut other = policy.hooks[0].clone();
    other.id = "unselected".into();
    policy.hooks.push(other);
    let parent = Arc::new(LifecycleHooks::new(
        Arc::new(policy.clone()),
        crate::credentials::CredentialSnapshot::default(),
        Some(execution.scope.clone()),
        workspace.clone(),
    ));
    plane.registry.hooks = Some(parent);
    let mut spec = child(&plane, 1).await;
    spec.resolved.selection.routes.native.clear();
    spec.resolved.selection.terminal = rustx_transcript::tools::types::TerminalPolicy::Off;
    let definition = crate::tools::native::todo_tool_definition();
    spec.resolved
        .tools
        .push(crate::runtime::subagent::ResolvedSubagentTool::Builtin {
            tool_id: definition.id.clone(),
            name: definition.name.clone(),
            definition,
        });
    spec.resolved.selection.hooks = policy.hooks[..2]
        .iter()
        .map(|rule| {
            use crate::runtime::hooks::lifecycle::{fingerprint, scoped_id};
            (scoped_id(rule), fingerprint(rule))
        })
        .collect();
    (plane, execution, spec)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_hooks_use_selected_parent_authority_without_granting_bash() {
    use crate::runtime::hooks::lifecycle::{LifecycleHooks, PhaseIdentity, PhaseInput};
    use rustx_transcript::hooks::HookPhase;
    use serde_json::json;
    let (plane, _execution, spec) = hook_child().await;
    let parent = plane.registry.hooks.as_ref().unwrap();
    let mut policy = parent.policy().as_ref().clone();
    let workspace = plane.registry.config.workspace.clone();
    let definition = crate::tools::native::todo_tool_definition();
    let (relay, client) = activate(&plane, &spec).await;
    policy.hooks[0].document_revision = Some("unrelated-document-edit".into());
    parent.publish(Arc::new(policy.clone()));
    let mut selected = policy.clone();
    client.configure_hooks(&mut selected);
    assert_eq!(selected.hooks.len(), 2);
    let mut hooks = LifecycleHooks::new(
        Arc::new(selected),
        crate::credentials::CredentialSnapshot::default(),
        None,
        workspace.clone(),
    );
    hooks.parent = Some(client.clone());
    let plan = hooks
        .freeze(
            &hooks.policy(),
            PhaseIdentity {
                ledger_anchor: None,
                phase: HookPhase::PreToolUse,
                conversation: &spec.child_conversation_id,
                attempt: None,
                turn: None,
                key: "pre".into(),
            },
            &[PhaseInput {
                builtin_name: Some(definition.name),
                call_id: Some(ToolCallId::new("call-todo")),
                tool_id: Some(definition.id),
                event: json!({}),
            }],
        )
        .await
        .unwrap();
    assert_eq!(plan.rules.len(), 1);
    let mut frozen = plan.rules[0].clone();
    assert_eq!(frozen.scoped_rule_id, "user:gate");
    verify_delayed_hook(&plane, &spec, &frozen).await;
    let deadline = std::time::Instant::now() + GUARD;
    let result = hooks
        .dispatch(
            &frozen,
            HookPhase::PreToolUse,
            deadline,
            CancellationSignal::new(),
        )
        .await;
    assert_eq!(
        serde_json::to_value(result).unwrap()["outcome"]["status"],
        "returned"
    );
    let received = workspace.join("received");
    let first = std::fs::read(&received).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&first).unwrap()["conversation_id"],
        json!(spec.child_conversation_id)
    );
    frozen.authored_rule["handler"]["argv"][2] = json!("touch forged");
    let _ = client
        .run_hook(&frozen, deadline, CancellationSignal::new())
        .await;
    assert!(!workspace.join("forged").exists());
    verify_rule_edit(&plane, &spec, &client, &plan.rules[0]).await;
    assert_eq!(std::fs::read(&received).unwrap(), first);
    policy.hooks.clear();
    parent.publish(Arc::new(policy));
    let _ = client
        .run_hook(&plan.rules[0], deadline, CancellationSignal::new())
        .await;
    assert_eq!(std::fs::read(received).unwrap(), first);
    let denied = client
        .invoke(&invocation("job_list", json!({})), None, &cancellation())
        .await;
    assert!(matches!(denied.status, ToolExecutionStatus::Failed { .. }));
    assert!(plane.registry.job_owners().is_empty());
    relay.settle().await.unwrap();
}

#[test]
fn child_settles_while_hook_inspection_waits_for_a_worker() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(async {
            let (plane, _execution, spec) = hook_child().await;
            let (relay, client) = activate(&plane, &spec).await;
            let (release, held) = std::sync::mpsc::channel::<()>();
            let (ready, waiting) = tokio::sync::oneshot::channel();
            let worker = tokio::task::spawn_blocking(move || {
                ready.send(()).unwrap();
                let _ = held.recv_timeout(GUARD);
            });
            waiting.await.unwrap();
            let inspection =
                client.freeze_hook("user:gate".into(), std::time::Instant::now() + GUARD);
            tokio::pin!(inspection);
            assert!(
                timeout(Duration::from_millis(100), &mut inspection)
                    .await
                    .is_err()
            );
            relay.interrupt();
            timeout(Duration::from_secs(2), relay.settle())
                .await
                .unwrap()
                .unwrap();
            drop(release);
            worker.await.unwrap();
            assert!(!plane.registry.config.workspace.join("received").exists());
        });
}

async fn verify_rule_edit(
    plane: &TestPlane,
    spec: &SubagentChildSpec,
    client: &Client,
    rule: &rustx_session::hooks::FrozenHook,
) {
    let parent = plane.registry.hooks.as_ref().unwrap();
    let mut replacement = parent.policy().as_ref().clone();
    let deadline = std::time::Instant::now() + GUARD;
    if let crate::runtime::hooks::HookHandler::Command { argv, .. } =
        &mut replacement.hooks[0].handler
    {
        argv[2] = "touch replacement".into();
    }
    parent.publish(Arc::new(replacement));
    let _ = client
        .run_hook(rule, deadline, CancellationSignal::new())
        .await;
    let (startup, _peer) = UnixStream::pair().unwrap();
    let error = Relay::start(&startup, &plane.registry, spec)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("changed"));
}

async fn verify_delayed_hook(
    plane: &TestPlane,
    spec: &SubagentChildSpec,
    frozen: &rustx_session::hooks::FrozenHook,
) {
    let (parent, child) = UnixStream::pair().unwrap();
    let (relay, client) = tokio::try_join!(
        Relay::start(&parent, &plane.registry, spec),
        Client::open(&child)
    )
    .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_millis(50);
    let call = client.run_hook(frozen, deadline, CancellationSignal::new());
    tokio::pin!(call);
    assert!(
        timeout(Duration::from_millis(100), &mut call)
            .await
            .is_err()
    );
    relay.delegate();
    let result = timeout(GUARD, call).await.unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap()["outcome"]["status"],
        "timed_out"
    );
    assert!(!plane.registry.config.workspace.join("received").exists());
    relay.settle().await.unwrap();
}

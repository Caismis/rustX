use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::sync::Arc;
use std::time::Duration;

use rustx_execution_protocol::process::BASH_PREVIEW_BYTES;
use tokio::io::AsyncReadExt as _;
use tokio::net::unix::pipe;
use tokio::sync::Notify;
use tokio::time::{Instant, timeout};

use super::{
    TEST_LIVENESS_GUARD, TestRegistry, background_invocation, registry, wait_for_terminal,
};
use crate::runtime::identity::{AgentId, AttemptId, JobId, MessageId};
use crate::session_execution_support::ExecutionFixture;
use crate::tools::environment::ToolEnvironment;
use rustx_host::cancellation::AgentCancellation;
use rustx_transcript::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
use rustx_transcript::runtime::types::{CancellationReason, DurabilityGate};
use rustx_transcript::tools::types::{
    ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolInvocationId, ToolInvocationMode,
    ToolResultContent,
};
use {
    crate::tools::background::live_job_output,
    rustx_transcript::tools::background::{JobKillOutcome, JobStatus},
};

fn shell() -> (TestRegistry, ExecutionFixture, pipe::Receiver, File) {
    let mut fixture = registry("conv_42df87f3-313b-731b-96b3-fa06c46fc659");
    let jobs = &mut fixture.registry;
    jobs.bind_job_owner(AgentId::new("shell-owner"), Vec::new)
        .unwrap();
    let workspace = &mut jobs.resources.workspace;
    let execution = ExecutionFixture::new(workspace.root());
    workspace.bind_execution_scope(Some(execution.scope.clone()));
    let fifo = |name: &str| {
        let path = workspace.root().join(name);
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
        path
    };
    let ready = pipe::OpenOptions::new()
        .read_write(true)
        .open_receiver(fifo("ready"))
        .unwrap();
    let release = File::options()
        .read(true)
        .write(true)
        .open(fifo("release"))
        .unwrap();
    (fixture, execution, ready, release)
}

fn bash(body: &str) -> ToolInvocation {
    let mut call = background_invocation("bash");
    call.arguments = serde_json::json!({
        "command": format!("echo $$ >> starts; printf x > ready; {body}"),
    });
    call
}

fn value(result: &ToolExecutionResult) -> &serde_json::Value {
    let [ToolResultContent::Json { value }] = result.content.as_slice() else {
        panic!("expected one Bash result, got {result:?}")
    };
    value
}

fn assert_one_reaped_shell(fixture: &TestRegistry, pid: &str) {
    let root = fixture.registry.resources().workspace.root();
    assert_eq!(
        fs::read_to_string(root.join("starts")).unwrap(),
        format!("{pid}\n")
    );
    let pid = nix::unistd::Pid::from_raw(pid.parse().unwrap());
    assert_eq!(
        nix::sys::signal::kill(pid, None),
        Err(nix::errno::Errno::ESRCH)
    );
}

#[derive(Clone, Copy)]
enum Winner {
    Completion,
    Cancellation,
    Revocation,
    Transfer,
}

async fn race_at_handoff(winner: Winner) {
    let (fixture, execution, mut ready, mut release) = shell();
    let jobs = &fixture.registry;
    let root = jobs.resources().workspace.root();
    let mut call = bash("read -r _ < release; echo $$ >> writes; echo done-$$; exit 7");
    call.mode = ToolInvocationMode::Foreground;
    let permitted = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let live = permitted.clone();
    let attempt = AgentCancellation::new(CancellationReason::UserRequested);
    let gate = Arc::new(DurabilityGate::new());
    let hold = gate.enter_ownership_commit().unwrap();
    jobs.install_durability_gate(gate);
    let threshold = Arc::new(Notify::new());
    jobs.notify_on_ownership_wait(threshold.clone());
    let environment = ToolEnvironment::new();
    let drive = jobs.execute_child_job_tool(
        call,
        Some(Duration::from_millis(1)),
        &environment,
        attempt.execution_cancellation(),
        (
            rustx_transcript::tools::types::TerminalPolicy::Background,
            Arc::new(move || live.load(std::sync::atomic::Ordering::Acquire)),
        ),
    );
    // The budget has fired, but ownership cannot commit until the chosen
    // competitor has acted. The shell cannot exit naturally until released.
    let controller = async {
        threshold.notified().await;
        assert_eq!(ready.read_u8().await.unwrap(), b'x');
        assert_eq!(jobs.job_list().unwrap().jobs.len(), 0);
        let pid = fs::read_to_string(root.join("starts")).unwrap();
        let (id, settled) = {
            let state = jobs.state();
            assert_eq!(state.prepared.len(), 1);
            let (id, prepared) = state.prepared.iter().next().unwrap();
            (id.clone(), prepared.settled.clone())
        };
        match winner {
            Winner::Completion => {
                writeln!(release, "finish").unwrap();
                settled.notified().await;
            }
            Winner::Cancellation => attempt.cancel(),
            Winner::Revocation => permitted.store(false, std::sync::atomic::Ordering::Release),
            Winner::Transfer => {}
        }
        drop(hold);
        (pid.trim().to_owned(), id)
    };
    let ((result, transferred), (pid, id)) = tokio::join!(drive, controller);
    assert_eq!(transferred, matches!(winner, Winner::Transfer));
    assert!(jobs.state().prepared.is_empty());
    if transferred {
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let receipt = value(&result);
        assert_eq!(receipt["background_reason"], "foreground_timeout");
        assert!(receipt.get("exit_code").is_none());
        let job = jobs.job_id_of(&id);
        assert_eq!(receipt["job_id"], job.to_string());
        assert!(!root.join("writes").exists());
        attempt.cancel();
        writeln!(release, "finish").unwrap();
        wait_for_terminal(&fixture, &id).await;
        let output = jobs.job_output(job, None).await.unwrap();
        assert_eq!(output.job.id, job);
        assert_eq!(output.job.status, JobStatus::Failed);
        assert_eq!(output.job.exit_code, Some(7));
        assert_eq!(output.output, format!("done-{pid}\n"));
        assert_eq!(jobs.job_list().unwrap().jobs, [output.job]);
        let batch = fixture.mailbox.select_pending_batch().unwrap().unwrap();
        assert_eq!(batch.items.len(), 1);
    } else {
        assert_eq!(jobs.job_list().unwrap().jobs.len(), 0);
        assert!(fixture.mailbox.select_pending_batch().unwrap().is_none());
        if matches!(winner, Winner::Completion) {
            assert!(matches!(result.status, ToolExecutionStatus::Failed { .. }));
            assert_eq!(result.exit_code, Some(7));
            assert_eq!(value(&result)["output"], format!("done-{pid}\n"));
            assert!(value(&result).get("job_id").is_none());
        } else {
            assert!(matches!(
                result.status,
                ToolExecutionStatus::Cancelled { .. }
            ));
        }
    }
    assert_one_reaped_shell(&fixture, &pid);
    if matches!(winner, Winner::Cancellation | Winner::Revocation) {
        assert!(!root.join("writes").exists());
    } else {
        assert_eq!(
            fs::read_to_string(root.join("writes")).unwrap(),
            format!("{pid}\n")
        );
    }
    execution.settle().await;
}

#[tokio::test]
async fn shell_finishing_at_the_threshold_returns_only_its_foreground_exit() {
    timeout(TEST_LIVENESS_GUARD, race_at_handoff(Winner::Completion))
        .await
        .unwrap();
}

#[tokio::test]
async fn client_exit_before_the_next_poll_cannot_be_promoted() {
    use crate::tools::native::{PreparedBash, drive_private_bash};
    use rustx_execution_protocol::process::OperationState;
    use rustx_host::tools::ForegroundHandoff;

    let (fixture, execution, mut ready, mut release) = shell();
    let jobs = &fixture.registry;
    let call = bash("read -r _ < release; exit 7");
    let owner = AgentCancellation::new(CancellationReason::UserRequested);
    let cancellation = owner.execution_cancellation();
    let env = ToolEnvironment::new();
    let prepared = Arc::new(
        PreparedBash::register(
            &call,
            &jobs.resources.workspace,
            jobs.conversation_id(),
            &env,
            &cancellation,
        )
        .await
        .unwrap(),
    );
    let stage = jobs
        .stage_private_bash(
            &call,
            prepared.clone(),
            env,
            crate::tools::mcp::McpRuntimeLeaseSet::default(),
            cancellation.clone(),
        )
        .unwrap();
    assert_eq!(
        timeout(TEST_LIVENESS_GUARD, ready.read_u8())
            .await
            .unwrap()
            .unwrap(),
        b'x'
    );

    tokio::time::pause();
    writeln!(release, "exit").unwrap();
    let limit = std::time::Instant::now() + TEST_LIVENESS_GUARD;
    while !matches!(
        prepared.capture_owner().state().await.unwrap(),
        OperationState::Settled(_)
    ) {
        assert!(std::time::Instant::now() < limit);
        tokio::task::yield_now().await;
    }
    assert!(stage.take_result().is_none());
    let handoff = ForegroundHandoff::new(Duration::ZERO);
    let result = timeout(
        TEST_LIVENESS_GUARD,
        drive_private_bash(stage, &handoff, &cancellation, &super::RecordingProgress),
    )
    .await
    .unwrap();
    tokio::time::resume();
    assert_eq!(result.exit_code, Some(7));
    assert_eq!(jobs.job_list().unwrap().jobs.len(), 0);
    assert!(fixture.mailbox.select_pending_batch().unwrap().is_none());
    execution.settle().await;
}

#[tokio::test]
async fn cancelling_before_transfer_reaps_the_private_shell_without_a_job() {
    timeout(TEST_LIVENESS_GUARD, race_at_handoff(Winner::Cancellation))
        .await
        .unwrap();
}

#[tokio::test]
async fn revocation_during_promotion_keeps_the_private_shell_owned() {
    timeout(TEST_LIVENESS_GUARD, race_at_handoff(Winner::Revocation))
        .await
        .unwrap();
}

#[tokio::test]
async fn script_timeout_settles_the_process_tree_without_creating_a_job() {
    let (fixture, execution, _ready, _release) = shell();
    let jobs = &fixture.registry;
    let root = jobs.resources().workspace.root();
    let mut call = bash("sleep 120 & echo $! > descendant; wait");
    call.mode = ToolInvocationMode::Foreground;
    call.id = ToolInvocationId::Programmatic {
        attempt_id: AttemptId::new("attempt"),
        parent: ToolCallOccurrenceRef::new(MessageId::new("assistant"), ContentBlockIndex::new(0)),
        child_sequence: 1,
    };
    call.arguments["timeout_seconds"] = serde_json::json!(0.8);
    let attempt = AgentCancellation::new(CancellationReason::UserRequested);
    let environment = ToolEnvironment::new();
    let (result, transferred) = timeout(
        TEST_LIVENESS_GUARD,
        jobs.execute_child_job_tool(
            call,
            None,
            &environment,
            attempt.execution_cancellation(),
            (
                rustx_transcript::tools::types::TerminalPolicy::Background,
                Arc::new(|| true),
            ),
        ),
    )
    .await
    .unwrap();
    assert_eq!(result.status, ToolExecutionStatus::TimedOut);
    assert!(!transferred);
    assert_eq!(jobs.job_list().unwrap().jobs.len(), 0);
    assert!(fixture.mailbox.select_pending_batch().unwrap().is_none());
    let starts = fs::read_to_string(root.join("starts")).unwrap();
    assert_one_reaped_shell(&fixture, starts.trim());
    let pid = fs::read_to_string(root.join("descendant")).unwrap();
    assert_eq!(
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid.trim().parse().unwrap()),
            None
        ),
        Err(nix::errno::Errno::ESRCH)
    );
    execution.settle().await;
}

#[tokio::test]
async fn cancelling_after_transfer_preserves_the_same_shell_write_and_exit() {
    timeout(TEST_LIVENESS_GUARD, race_at_handoff(Winner::Transfer))
        .await
        .unwrap();
}

#[tokio::test]
async fn explicit_job_outlives_deadlines_and_keeps_its_growing_log_across_reads() {
    let (fixture, execution, mut ready, mut release) = shell();
    let jobs = &fixture.registry;
    let attempt = AgentCancellation::new(CancellationReason::UserRequested);
    let mut call = bash(&format!(
        "echo first; read -r _ < release; printf '%0{}d\\n' 0; echo middle; \
         read -r _ < release; echo last; read -r _ < release; echo unexpected",
        BASH_PREVIEW_BYTES * 2
    ));
    call.arguments["timeout_seconds"] = serde_json::json!(0.5);
    let (result, _) = timeout(TEST_LIVENESS_GUARD, async {
        let launch = jobs
            .execute_child_job_tool(
                call,
                None,
                &ToolEnvironment::new(),
                attempt.execution_cancellation(),
                (
                    rustx_transcript::tools::types::TerminalPolicy::Background,
                    std::sync::Arc::new(|| true),
                ),
            )
            .await;
        assert_eq!(launch.0.status, ToolExecutionStatus::Success);
        assert_eq!(ready.read_u8().await.unwrap(), b'x');
        launch
    })
    .await
    .unwrap();
    let receipt = value(&result);
    assert_eq!(receipt["background_reason"], "requested");
    let id: JobId = serde_json::from_value(receipt["job_id"].clone()).unwrap();
    let path = std::path::Path::new(receipt["full_output_path"].as_str().unwrap());
    let pid = fs::read_to_string(jobs.resources().workspace.root().join("starts")).unwrap();
    attempt.cancel();
    let expected = format!("first\n{}\nmiddle\n", "0".repeat(BASH_PREVIEW_BYTES * 2));
    let wait = live_job_output(jobs, id, Some(Instant::now() + TEST_LIVENESS_GUARD));
    tokio::pin!(wait);
    assert!(futures_util::poll!(&mut wait).is_pending());
    writeln!(release, "append").unwrap();
    timeout(TEST_LIVENESS_GUARD, async {
        while tokio::fs::metadata(path).await.unwrap().len() < expected.len() as u64 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the shell appends while job_output is waiting");
    tokio::time::pause();
    tokio::time::advance(Duration::from_hours(25)).await;
    tokio::time::resume();
    timeout(TEST_LIVENESS_GUARD, async {
        let mut timed = wait.await;
        assert!(timed.truncated);
        assert_eq!(timed.job.id, id);
        assert_eq!(timed.job.owner_agent_id, AgentId::new("shell-owner"));
        assert_eq!(timed.full_output_path.as_deref(), Some(path));
        assert_eq!(
            timed.output,
            expected[expected.len() - BASH_PREVIEW_BYTES..]
        );
        assert_eq!(jobs.job_list().unwrap().jobs, [timed.job.clone()]);
        timed.timed_out = false;
        assert_eq!(live_job_output(jobs, id, None).await, timed);
        writeln!(release, "append").unwrap();
        let complete = format!("{expected}last\n");
        loop {
            let snapshot = live_job_output(jobs, id, None).await;
            assert!(complete[expected.len() - BASH_PREVIEW_BYTES..].contains(&snapshot.output));
            assert_eq!(snapshot.output.len(), BASH_PREVIEW_BYTES);
            if snapshot.output.ends_with("last\n") {
                break;
            }
        }
        assert_eq!(fs::read_to_string(path).unwrap(), complete);
        let killed = jobs.job_kill(id, None).await.unwrap();
        assert_eq!(killed.outcome, JobKillOutcome::Stopped);
        assert_eq!(killed.job.status, JobStatus::Cancelled);
        assert_one_reaped_shell(&fixture, pid.trim());
        let terminal = jobs.job_output(id, None).await.unwrap();
        assert_eq!(terminal.job, killed.job);
        assert_eq!(jobs.job_output(id, None).await.unwrap(), terminal);
        let mut saved = String::new();
        crate::tools::capture::open(
            &jobs.resources().artifacts,
            path,
            &AgentCancellation::new(CancellationReason::UserRequested).execution_cancellation(),
        )
        .await
        .unwrap()
        .expect("the complete log survives physical stop")
        .read_to_string(&mut saved)
        .unwrap();
        assert_eq!(saved, complete);
        execution.settle().await;
    })
    .await
    .expect("Job controls settle without another FIFO release");
}

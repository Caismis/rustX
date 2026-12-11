use std::path::PathBuf;

use rustx_process_supervisor::interactive_process::{
    InteractiveProcessSpec, SupervisedInteractiveProcess,
};
use rustx_process_supervisor::invocation::companion_binary;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::runtime::cancellation::ExecutionCancellation;

static WORKERS: Semaphore = Semaphore::const_new(2);

pub(super) struct Worker {
    pub(super) stdin: ChildStdin,
    pub(super) stdout: ChildStdout,
    pub(super) reaped: JoinHandle<Result<(), String>>,
    pub(super) stop: CancellationToken,
    pub(super) shutdown: DropGuard,
}

pub(super) enum SpawnError {
    Cancelled,
    Start(String),
}

impl Worker {
    pub(super) async fn spawn(
        executable: PathBuf,
        deadline: tokio::time::Instant,
        cancellation: &ExecutionCancellation,
    ) -> Result<Self, SpawnError> {
        let permit = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(SpawnError::Cancelled),
            () = tokio::time::sleep_until(deadline) => return Err(SpawnError::Cancelled),
            permit = WORKERS.acquire() => permit.expect("the worker semaphore stays open"),
        };
        if !executable.is_file() {
            return Err(SpawnError::Start(format!(
                "Code Mode worker executable is missing at {}",
                executable.display()
            )));
        }
        let spec = InteractiveProcessSpec {
            program: executable,
            args: Vec::new(),
            cwd: std::env::temp_dir(),
            environment: Vec::new(),
        };
        let mut process = SupervisedInteractiveProcess::spawn_cancellable(
            spec,
            cancellation.child_signal().physical(),
        )
        .map_err(|error| {
            if cancellation.is_cancelled() {
                SpawnError::Cancelled
            } else {
                SpawnError::Start(error)
            }
        })?;
        let stdin = process.stdin.take().expect("interactive stdin is piped");
        let stdout = process.stdout.take().expect("interactive stdout is piped");
        let stop = CancellationToken::new();
        let shutdown = stop.clone().drop_guard();
        let stop_request = stop.clone();
        let reaped = tokio::spawn(async move {
            let settlement = tokio::select! {
                result = process.wait_for_settlement() => result,
                () = stop_request.cancelled() => {
                    process.request_shutdown();
                    process.wait_for_settlement().await
                }
            };
            if settlement.is_err() {
                permit.forget();
            }
            settlement
        });
        Ok(Self {
            stdin,
            stdout,
            reaped,
            stop,
            shutdown,
        })
    }
}

pub(super) fn executable() -> PathBuf {
    companion_binary("rustx-code-mode-worker")
}

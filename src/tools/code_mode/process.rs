use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use rustx_code_mode_protocol::{MAX_BRIDGE_BYTES, MAX_OUTPUT_CHARS, VM_HEAP_BYTES};
use rustx_process_supervisor::interactive_process::{
    InteractiveProcessSpec, SupervisedInteractiveProcess,
};
use rustx_process_supervisor::invocation::companion_binary;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::runtime::cancellation::ExecutionCancellation;

const WORKER_BYTES: usize = 3 * VM_HEAP_BYTES + 3 * MAX_OUTPUT_CHARS + 2 * MAX_BRIDGE_BYTES;
static RESERVED: AtomicUsize = AtomicUsize::new(0);

struct Reservation<'a>(&'a AtomicUsize);

impl<'a> Reservation<'a> {
    fn try_reserve(counter: &'a AtomicUsize, available: usize) -> Result<Self, SpawnError> {
        counter
            .try_update(Ordering::AcqRel, Ordering::Acquire, |reserved| {
                reserved
                    .checked_add(WORKER_BYTES)
                    .filter(|next| *next <= available)
            })
            .map_err(|_| SpawnError::CapacityUnavailable)?;
        Ok(Self(counter))
    }

    fn release(self) {
        self.0.fetch_sub(WORKER_BYTES, Ordering::AcqRel);
    }
}

#[cfg(target_os = "linux")]
fn available_memory() -> usize {
    let mut available = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|info| {
            info.lines().find_map(|line| {
                line.strip_prefix("MemAvailable:")?
                    .split_whitespace()
                    .next()?
                    .parse::<usize>()
                    .ok()?
                    .checked_mul(1024)
            })
        })
        .unwrap_or(0);
    // Containers often see the entire machine in /proc/meminfo. Intersect
    // with each visible cgroup v2 ancestor, including a namespaced root.
    let root = std::path::Path::new("/sys/fs/cgroup");
    let group = std::fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|body| {
            body.lines()
                .find_map(|line| line.strip_prefix("0::/").map(str::to_owned))
        })
        .filter(|name| !name.split('/').any(|part| part == ".."))
        .unwrap_or_default();
    let group = root.join(group);
    for directory in group.ancestors().take_while(|dir| dir.starts_with(root)) {
        let read = |file| {
            std::fs::read_to_string(directory.join(file))
                .ok()?
                .trim()
                .parse::<usize>()
                .ok()
        };
        if let (Some(max), Some(current)) = (read("memory.max"), read("memory.current")) {
            available = available.min(max.saturating_sub(current));
        }
        if let (Some(max), Some(current)) = (read("pids.max"), read("pids.current")) {
            let slots = max.saturating_sub(current) / 5;
            available = available.min(slots.saturating_mul(WORKER_BYTES));
        }
    }
    available
}

#[cfg(not(target_os = "linux"))]
fn available_memory() -> usize {
    let parallelism = std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get);
    let data_limit = nix::sys::resource::getrlimit(nix::sys::resource::Resource::RLIMIT_DATA)
        .ok()
        .and_then(|(limit, _)| usize::try_from(limit).ok())
        .unwrap_or(usize::MAX);
    data_limit.min(parallelism.saturating_mul(WORKER_BYTES))
}

pub(super) struct Worker {
    pub(super) stdin: ChildStdin,
    pub(super) stdout: ChildStdout,
    pub(super) reaped: JoinHandle<Result<(), String>>,
    pub(super) stop: CancellationToken,
    pub(super) shutdown: DropGuard,
}

#[derive(Debug)]
pub(super) enum SpawnError {
    Cancelled,
    CapacityUnavailable,
    Start(String),
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static TEST_CAPACITY: usize;
}

impl Worker {
    pub(super) fn spawn(
        executable: PathBuf,
        deadline: Option<tokio::time::Instant>,
        cancellation: &ExecutionCancellation,
    ) -> Result<Self, SpawnError> {
        let cancelled = || {
            cancellation.is_cancelled()
                || deadline.is_some_and(|at| tokio::time::Instant::now() >= at)
        };
        if cancelled() {
            return Err(SpawnError::Cancelled);
        }
        let available = available_memory();
        #[cfg(test)]
        let available = TEST_CAPACITY
            .try_with(|limit| available.min(*limit))
            .unwrap_or(available);
        let reservation = Reservation::try_reserve(&RESERVED, available)?;
        if !executable.is_file() {
            reservation.release();
            return Err(SpawnError::Start(format!(
                "Code Mode worker executable is missing at {}",
                executable.display()
            )));
        }
        let spec = InteractiveProcessSpec {
            program: executable,
            args: Vec::new(),
            cwd: std::env::temp_dir(),
            environment: vec![("TZ".into(), "UTC0".into())],
        };
        if cancelled() {
            reservation.release();
            return Err(SpawnError::Cancelled);
        }
        let mut process = match SupervisedInteractiveProcess::spawn_cancellable(
            spec,
            cancellation.child_signal().physical(),
        ) {
            Ok(process) => process,
            Err(error) => {
                reservation.release();
                return Err(if cancelled() {
                    SpawnError::Cancelled
                } else {
                    SpawnError::Start(error)
                });
            }
        };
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
            if settlement.is_ok() {
                reservation.release();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservation_never_waits_for_an_ancestor_or_releases_without_proof() {
        let bytes = AtomicUsize::new(0);
        let budget = WORKER_BYTES * 3;
        let one = Reservation::try_reserve(&bytes, budget).unwrap();
        let two = Reservation::try_reserve(&bytes, budget).unwrap();
        let child = Reservation::try_reserve(&bytes, budget).unwrap();
        assert!(matches!(
            Reservation::try_reserve(&bytes, budget),
            Err(SpawnError::CapacityUnavailable)
        ));
        child.release();
        let _ = Reservation::try_reserve(&bytes, budget).unwrap();
        assert!(matches!(
            Reservation::try_reserve(&bytes, budget),
            Err(SpawnError::CapacityUnavailable)
        ));
        one.release();
        two.release();
        assert_eq!(bytes.load(Ordering::Acquire), WORKER_BYTES);
    }
}

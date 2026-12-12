//! The internal supervised command runner shared by native Bash, Managed
//! Python, and workspace-change Git snapshots.
//!
//! This module owns the rustX-side lifecycle of one **owned supervised
//! command**: the spawn of the per-invocation supervisor unit (the
//! `bash-supervisor` binary in its outer role), the control-channel protocol
//! (anchor gate, ownership commit, shell exit, all-children-reaped), the
//! `TERM` -> grace -> `KILL` cancellation/timeout settlement, the
//! catastrophic supervisor-loss containment, and the reaping of the direct
//! supervisor child. It is the same proven M5 Bash process-group lifecycle
//! extracted so Managed Python and other supervised commands do not need a
//! second, independent ownership domain.
//!
//! # Ownership contract
//!
//! - every production supervised command executes inside a dedicated
//!   rustX-owned process group created by the supervisor unit (`setsid`);
//!   Linux additionally rejects `setsid(2)`/`setpgid(2)` with the inherited
//!   seccomp filter, while macOS keeps the process-group boundary but has
//!   no seccomp or child-subreaper equivalent, so its terminal proof is
//!   weaker (see the macOS contract in the supervisor unit docs);
//! - the runtime process-supervision prerequisite is consulted before the
//!   supervisor unit spawns: Linux installs child-subreaper mode, while
//!   macOS performs the successful no-op needed by its normal path;
//! - there is no generic `waitpid(-1)` process-wide reaper; catastrophic
//!   containment is invocation-scoped (retained anchor pid and invocation
//!   process group only);
//! - cancellation and the invocation deadline remain authoritative until
//!   the complete lifecycle settles: they trigger the supervisor's
//!   `TERM` -> grace -> `KILL` sequence, so a shell-parent exit can never
//!   let owned group work escape the timeout/cancellation contract;
//! - a terminal result is returned only after the owned process group is
//!   terminal and the direct supervisor child is reaped. If macOS loses the
//!   outer supervisor before that proof, the driver keeps the result
//!   explicitly unproven rather than claiming physical settlement.
//!
//! # Result waiter versus invocation
//!
//! For the runner-backed convenience path, the business caller's result
//! waiter lifetime is distinct from the physical supervised invocation
//! lifetime. Once ownership begins, the runtime-owned driver continues
//! `settle()` even if the waiter is dropped. An explicit
//! [`ProcessSignal`] or the command timeout controls invocation
//! termination; dropping the waiter only discards result delivery.
//!
//! # Two consumption shapes
//!
//! - [`SupervisedCommandRunner::spawn`] hands the child stdout/stderr pipes
//!   to the caller (native Bash) so the caller owns its streaming capture;
//! - [`run_supervised_command`] is the bounded convenience path (Skill
//!   environment materialization): it captures bounded output internally
//!   and returns it with the terminal outcome. `RunnerBackedProcessRunner`
//!   owns this path in one detached invocation-driver task, so its returned
//!   result waiter can be dropped without dropping the physical owner.
//!
//! Git snapshots, like Bash, capture their own bounded streams while this
//! runner owns termination and reaping, including Git filter descendants.
//!
//! # Test seams
//!
//! [`RunnerTestControl`] owns private fixture configuration, separate from command data.
//! Fault injection is compiled only in tests; external diagnostic fixtures
//! explicitly supply the bounded trace/gate capability.

use std::os::unix::io::OwnedFd;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::io::AsyncReadExt;

#[cfg(unix)]
use crate::invocation::{PROGRAM_INVOCATION_ENV, ProgramInvocation, supervisor_binary};
use crate::signal::ProcessSignal;
use crate::supervised_unit::{
    EmergencyContainment, emergency_contain_group, send_terminal_ack, send_terminate,
};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;

/// The supervisor role env var (mirrors `bash_supervisor::ROLE_OUTER`).
pub const SUPERVISOR_ROLE_ENV: &str = "RUSTX_SUPERVISOR_ROLE";
/// The outer supervisor role value (mirrors `bash_supervisor::ROLE_OUTER`).
pub const ROLE_OUTER: &str = "outer";
/// The command env var (mirrors `bash_supervisor::COMMAND_ENV`).
pub const COMMAND_ENV: &str = "RUSTX_SUPERVISOR_COMMAND";
/// The anchor-pid-file env var (mirrors `bash_supervisor::ANCHOR_PID_FILE_ENV`).
#[cfg(any(test, feature = "test-support"))]
pub const ANCHOR_PID_FILE_ENV: &str = "RUSTX_SUPERVISOR_ANCHOR_PID_FILE";
/// The injected signal-failure env var (mirrors `bash_supervisor::FAIL_SIGNAL_ENV`).
#[cfg(any(test, feature = "test-support"))]
pub const FAIL_SIGNAL_ENV: &str = "RUSTX_TEST_FAIL_SIGNAL";
/// The injected wait-failure env var (mirrors `bash_supervisor::FAIL_WAIT_ENV`).
#[cfg(any(test, feature = "test-support"))]
pub const FAIL_WAIT_ENV: &str = "RUSTX_TEST_FAIL_WAIT";
/// The injected command-spawn-failure env var (mirrors `bash_supervisor::FAIL_BASH_SPAWN_ENV`).
#[cfg(any(test, feature = "test-support"))]
pub const FAIL_COMMAND_SPAWN_ENV: &str = "RUSTX_TEST_FAIL_BASH_SPAWN";
/// The injected SIGTERM-handler-failure env var (mirrors `bash_supervisor::FAIL_SIGTERM_HANDLER_ENV`).
#[cfg(any(test, feature = "test-support"))]
pub const FAIL_SIGTERM_HANDLER_ENV: &str = "RUSTX_TEST_FAIL_SIGTERM_HANDLER";
/// The injected anchor-loss env var (mirrors `bash_supervisor::FORCE_ANCHOR_LOSS_ENV`).
#[cfg(any(test, feature = "test-support"))]
pub const FORCE_ANCHOR_LOSS_ENV: &str = "RUSTX_TEST_FORCE_ANCHOR_LOSS";

/// The bound on one captured output stream of the convenience runner.
///
/// The convenience path retains only bounded diagnostics; full output
/// streaming remains the consumer's concern (native Bash spools to the
/// artifact store).
pub const MAX_PROCESS_OUTPUT_BYTES: usize = 64 * 1024;

/// The explicit specification of one owned supervised command.
#[derive(Debug, Clone)]
pub struct SupervisedCommandSpec {
    /// The command executed by the owned `/bin/bash -c <command>` shell.
    pub command: String,
    /// The explicit working directory of the supervisor unit.
    pub cwd: PathBuf,
    /// Only the executed command receives these entries; never the supervisor.
    pub command_environment: Vec<(String, String)>,
    /// The finite invocation deadline; `None` means no deadline.
    pub timeout: Option<Duration>,
    /// The runtime cancellation signal owning the invocation.
    pub cancellation: ProcessSignal,
}

/// The settlement kind when cancellation/timeout owns the invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// Attempt cancellation won the invocation.
    Cancelled,
    /// The invocation deadline expired.
    TimedOut,
}

/// The outcome intent of a settled invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessOutcomeIntent {
    /// The command completed naturally; `exit_status` carries its status.
    Completed,
    /// Attempt cancellation owned the settlement.
    Cancelled,
    /// The invocation deadline owned the settlement.
    TimedOut,
    /// A process-control/runtime failure owns the settlement.
    ProcessControlFailed(String),
}

/// The terminal outcome of one owned supervised command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessTermination {
    /// The shell's canonical exit status, when the shell exited naturally.
    pub exit_status: Option<ExitStatus>,
    /// The outcome intent owning the settlement.
    pub intent: ProcessOutcomeIntent,
    /// The unit was proven terminal and its direct supervisor was reaped.
    /// This is independent of the business outcome and output availability.
    pub physical_settlement_proven: bool,
}

/// A bounded captured supervised-command result (convenience path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedProcessResult {
    /// The shell exit code, when the shell exited naturally with a code.
    pub exit_code: Option<i32>,
    /// The outcome intent owning the settlement.
    pub intent: ProcessOutcomeIntent,
    /// Terminal physical ownership proof from the exact runner.
    pub physical_settlement_proven: bool,
    /// The bounded captured stdout bytes.
    pub stdout: Vec<u8>,
    /// The bounded captured stderr bytes.
    pub stderr: Vec<u8>,
}

/// The internal non-model-facing supervised process runner boundary.
///
/// This is a real current boundary: native Bash and Managed Python consume
/// the same owned process lifecycle, and deterministic Managed Python tests
/// inject scripted fakes instead of invoking real package managers.
pub trait SupervisedProcessRunner: Send + Sync {
    /// Waits for one rustX-owned supervised command to reach terminal state.
    ///
    /// The returned future is only the result waiter. Once physical
    /// ownership begins, dropping this future does not cancel or abandon the
    /// invocation: the runtime-owned driver continues through
    /// [`SupervisedCommandRunner::settle`]. Explicit cancellation is governed
    /// by [`SupervisedCommandSpec::cancellation`], and the finite timeout
    /// remains an invocation lifecycle control. A dropped waiter only stops
    /// observing the eventual result.
    fn run(
        &self,
        spec: SupervisedCommandSpec,
        control: Option<RunnerTestControl>,
    ) -> BoxFuture<'_, Result<CapturedProcessResult, String>>;
}

/// The production supervised process runner backed by the shared runner.
#[derive(Clone, Default)]
pub struct RunnerBackedProcessRunner;

impl SupervisedProcessRunner for RunnerBackedProcessRunner {
    fn run(
        &self,
        spec: SupervisedCommandSpec,
        control: Option<RunnerTestControl>,
    ) -> BoxFuture<'_, Result<CapturedProcessResult, String>> {
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        // The driver is the physical invocation owner. Dropping the JoinHandle
        // detaches this task; dropping `result_rx` later therefore only loses
        // result delivery and cannot drop `SupervisedCommandRunner` mid-settle.
        std::mem::drop(tokio::spawn(async move {
            let result = run_supervised_command(spec, control).await;
            let _ = result_tx.send(result);
        }));
        Box::pin(async move {
            result_rx.await.map_err(|_| {
                "the supervised invocation driver exited before publishing a result".to_owned()
            })?
        })
    }
}

/// A process-control failure of the owned invocation.
///
/// Supervisor setup, signaling, waiting, and IPC failures never silently
/// fail: a failure that undermines ownership or settlement surfaces as an
/// explicit failure, never as an ordinary success, cancellation, or timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessControlError {
    /// The supervisor exited before reporting terminal child ownership.
    UnexpectedSupervisorExit,
    /// The owned process tree did not become terminal within the bounded
    /// confirmation window after termination was requested.
    QuiescenceTimeout,
}

impl core::fmt::Display for ProcessControlError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnexpectedSupervisorExit => write!(
                f,
                "the bash supervisor exited before reporting terminal child ownership"
            ),
            Self::QuiescenceTimeout => {
                write!(f, "the owned bash process tree did not become terminal")
            }
        }
    }
}

impl std::error::Error for ProcessControlError {}

/// A supervised-command spawn failure, staged so consumers can map each
/// stage to their own diagnostic text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunnerSpawnError {
    /// The runtime child-subreaper capability could not be established.
    Subreaper(String),
    /// The supervisor control channel could not be created.
    ControlChannel(String),
    /// The supervisor unit spawn failed.
    SupervisorSpawn(String),
    /// The test seam injected a supervisor spawn failure.
    #[cfg_attr(not(test), allow(dead_code))] // test-only failure injection
    InjectedSupervisorSpawn,
}

/// One event reported by the invocation supervisor over the control
/// channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupervisorEvent {
    /// The inner completed setup and is gated before spawning the command.
    AnchorReady { pgid: i32 },
    /// The command was successfully spawned inside the fixed invocation
    /// group.
    OwnershipEstablished,
    /// Setup ended without ever spawning an owned execution domain.
    ///
    /// This frame is proof-carrying: a supervisor may emit it only after it
    /// has proven that every pre-anchor child it created is gone and
    /// reaped. `reaped_child` names that direct child pid when one existed;
    /// `None` means no pre-anchor child was ever created (the setup failed
    /// before the spawn), which proves the same thing vacuously.
    NoOwnership { reaped_child: Option<i32> },
    /// The shell exited; `status` is its canonical exit status.
    ShellExited { status: ExitStatus },
    /// The supervisor's wait loop observed `ECHILD`: no owned child
    /// remains.
    AllChildrenReaped,
    /// A process-control failure; the message is human-readable.
    ProcessControlFailure { message: String },
    /// One attempted group signal (test observability).
    SignalAttempt {
        pgid: i32,
        signal: i32,
        emitted: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessLifecycle {
    PreOwnership,
    OwnershipPossible { pgid: i32 },
    Owned { pgid: i32 },
    Terminal,
}

impl ProcessLifecycle {
    fn is_terminal(self) -> bool {
        matches!(self, Self::Terminal)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SupervisorChannel {
    Connected,
    Lost,
}

/// One attempted process-group signal, recorded by the test seam.
///
/// `emitted` is `true` only when the signal actually reached the kernel
/// (`killpg` was invoked by the supervisor); a refused attempt (ownership
/// lost, injected failure) is recorded with `emitted == false`.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedSignal {
    /// The numeric process-group id the signal targeted.
    pub pgid: i32,
    /// The signal name (`SIGTERM`/`SIGKILL`).
    pub signal: &'static str,
    /// Whether the signal was actually emitted to the kernel.
    pub emitted: bool,
}

/// The exact command-exit lifecycle boundary of one invocation, observable
/// only by in-crate tests.
#[cfg_attr(not(test), allow(dead_code))] // empty in non-test builds
#[derive(Clone)]
pub struct RunnerLifecycleHook {
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    shell_exit_tx: tokio::sync::watch::Sender<bool>,
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    proceed_tx: tokio::sync::watch::Sender<bool>,
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    proceed_rx: tokio::sync::watch::Receiver<bool>,
    #[cfg(any(test, feature = "test-support"))]
    ownership_tx: tokio::sync::watch::Sender<bool>,
    #[cfg(any(test, feature = "test-support"))]
    ownership_rx: tokio::sync::watch::Receiver<bool>,
    #[cfg(any(test, feature = "test-support"))]
    terminal_tx: tokio::sync::watch::Sender<bool>,
    #[cfg(any(test, feature = "test-support"))]
    terminal_rx: tokio::sync::watch::Receiver<bool>,
    #[cfg(any(test, feature = "test-support"))]
    direct_child_reaped_tx: tokio::sync::watch::Sender<bool>,
    #[cfg(any(test, feature = "test-support"))]
    direct_child_reaped_rx: tokio::sync::watch::Receiver<bool>,
}

#[cfg(any(test, feature = "test-support"))]
impl RunnerLifecycleHook {
    #[allow(clippy::new_without_default)] // test-seam construction
    pub fn new() -> Self {
        #[cfg(target_os = "linux")]
        let (shell_exit_tx, _) = tokio::sync::watch::channel(false);
        #[cfg(target_os = "linux")]
        let (proceed_tx, proceed_rx) = tokio::sync::watch::channel(false);
        let (ownership_tx, ownership_rx) = tokio::sync::watch::channel(false);
        let (terminal_tx, terminal_rx) = tokio::sync::watch::channel(false);
        let (direct_child_reaped_tx, direct_child_reaped_rx) = tokio::sync::watch::channel(false);
        Self {
            #[cfg(target_os = "linux")]
            shell_exit_tx,
            #[cfg(target_os = "linux")]
            proceed_tx,
            #[cfg(target_os = "linux")]
            proceed_rx,
            ownership_tx,
            ownership_rx,
            terminal_tx,
            terminal_rx,
            direct_child_reaped_tx,
            direct_child_reaped_rx,
        }
    }

    /// Runner side: signals the exact shell-exit boundary and parks until
    /// the test releases the runner.
    #[cfg(target_os = "linux")]
    async fn pause_after_shell_exit(&self) {
        let _ = self.shell_exit_tx.send(true);
        let mut proceed = self.proceed_rx.clone();
        let _ = proceed.changed().await;
    }

    /// Test side: waits until the runner provably observed the shell's
    /// natural exit and parked at the boundary.
    #[cfg(target_os = "linux")]
    pub async fn await_shell_exit(&self) {
        let mut rx = self.shell_exit_tx.subscribe();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    }

    /// Test side: releases the parked runner.
    #[cfg(target_os = "linux")]
    pub fn release(&self) {
        let _ = self.proceed_tx.send(true);
    }

    /// Runner side: records the supervisor's ownership commit.
    fn mark_ownership_established(&self) {
        let _ = self.ownership_tx.send(true);
    }

    /// Runner side: records the authoritative group terminal event.
    fn mark_terminal(&self) {
        let _ = self.terminal_tx.send(true);
    }

    /// Runner side: records the direct supervisor-child reap.
    fn mark_direct_child_reaped(&self) {
        let _ = self.direct_child_reaped_tx.send(true);
    }

    /// Test side: waits for physical supervisor ownership to be established.
    pub async fn await_ownership_established(&self) {
        let mut rx = self.ownership_rx.clone();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    }

    /// Test side: waits for the supervisor's authoritative group terminal
    /// event, before or after the result waiter is released.
    pub async fn await_terminal(&self) {
        let mut rx = self.terminal_rx.clone();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    }

    /// Test side: waits for rustX to reap the direct outer supervisor child.
    pub async fn await_direct_child_reaped(&self) {
        let mut rx = self.direct_child_reaped_rx.clone();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    }
}

/// Holds the authoritative terminal event outside the state machine so the
/// quiescence watchdog can expire while `children_terminal` remains false,
/// without relying on scheduler timing.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone)]
pub struct RunnerTerminalHold {
    held_tx: tokio::sync::watch::Sender<bool>,
    held_rx: tokio::sync::watch::Receiver<bool>,
    watchdog_tx: tokio::sync::watch::Sender<bool>,
    watchdog_rx: tokio::sync::watch::Receiver<bool>,
    release_tx: tokio::sync::watch::Sender<bool>,
    release_rx: tokio::sync::watch::Receiver<bool>,
}

/// Pauses a real ready supervisor immediately before the START transaction.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone)]
pub struct RunnerStartHold {
    entered: tokio::sync::watch::Sender<bool>,
    released: tokio::sync::watch::Sender<bool>,
}
#[cfg(any(test, feature = "test-support"))]
impl RunnerStartHold {
    #[allow(clippy::new_without_default)] // test-seam construction
    pub fn new() -> Self {
        Self {
            entered: tokio::sync::watch::channel(false).0,
            released: tokio::sync::watch::channel(false).0,
        }
    }
    pub async fn await_entered(&self) {
        self.entered
            .subscribe()
            .wait_for(|entered| *entered)
            .await
            .unwrap();
    }
    pub fn release(&self) {
        self.released.send_replace(true);
    }
    async fn pause(&self) {
        self.entered.send_replace(true);
        self.released
            .subscribe()
            .wait_for(|released| *released)
            .await
            .unwrap();
    }
}

#[cfg(any(test, feature = "test-support"))]
impl RunnerTerminalHold {
    #[allow(clippy::new_without_default)] // test-seam construction
    pub fn new() -> Self {
        let (held_tx, held_rx) = tokio::sync::watch::channel(false);
        let (watchdog_tx, watchdog_rx) = tokio::sync::watch::channel(false);
        let (release_tx, release_rx) = tokio::sync::watch::channel(false);
        Self {
            held_tx,
            held_rx,
            watchdog_tx,
            watchdog_rx,
            release_tx,
            release_rx,
        }
    }

    pub async fn await_release(&self) {
        let mut rx = self.release_rx.clone();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    }

    pub async fn await_held(&self) {
        let mut rx = self.held_rx.clone();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    }

    pub async fn await_watchdog(&self) {
        let mut rx = self.watchdog_rx.clone();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    }

    pub fn release(&self) {
        let _ = self.release_tx.send(true);
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone)]
pub struct RunnerChannelEofHook {
    seen_tx: tokio::sync::watch::Sender<bool>,
    seen_rx: tokio::sync::watch::Receiver<bool>,
    #[cfg(target_os = "linux")]
    proceed_tx: tokio::sync::watch::Sender<bool>,
    proceed_rx: tokio::sync::watch::Receiver<bool>,
    #[cfg(target_os = "linux")]
    timeout_tx: tokio::sync::watch::Sender<bool>,
    #[cfg(target_os = "linux")]
    timeout_rx: tokio::sync::watch::Receiver<bool>,
}

#[cfg(any(test, feature = "test-support"))]
impl RunnerChannelEofHook {
    #[allow(clippy::new_without_default)] // test-seam construction
    pub fn new() -> Self {
        let (seen_tx, seen_rx) = tokio::sync::watch::channel(false);
        let (proceed_tx, proceed_rx) = tokio::sync::watch::channel(false);
        #[cfg(target_os = "linux")]
        let (timeout_tx, timeout_rx) = tokio::sync::watch::channel(false);
        #[cfg(not(target_os = "linux"))]
        let _ = proceed_tx;
        Self {
            seen_tx,
            seen_rx,
            #[cfg(target_os = "linux")]
            proceed_tx,
            proceed_rx,
            #[cfg(target_os = "linux")]
            timeout_tx,
            #[cfg(target_os = "linux")]
            timeout_rx,
        }
    }

    pub async fn await_seen(&self) {
        let mut rx = self.seen_rx.clone();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    }

    #[cfg(target_os = "linux")]
    pub fn release_emergency_containment(&self) {
        let _ = self.proceed_tx.send(true);
    }

    #[cfg(target_os = "linux")]
    pub fn force_timeout(&self) {
        let _ = self.timeout_tx.send(true);
    }

    pub async fn pause_before_emergency(&self) {
        let mut rx = self.proceed_rx.clone();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    }
}

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
async fn wait_for_forced_timeout(control: Option<&RunnerTestControl>) {
    if let Some(hook) = control.and_then(|control| control.channel_eof.as_ref()) {
        let mut rx = hook.timeout_rx.clone();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
    } else {
        std::future::pending::<()>().await;
    }
}

#[cfg(not(all(any(test, feature = "test-support"), target_os = "linux")))]
async fn wait_for_forced_timeout(_control: Option<&RunnerTestControl>) {
    std::future::pending::<()>().await;
}

#[cfg(any(test, feature = "test-support"))]
async fn wait_for_terminal_release(control: Option<&RunnerTestControl>) {
    if let Some(hold) = control.and_then(|control| control.terminal_hold.as_ref()) {
        hold.await_release().await;
    } else {
        std::future::pending::<()>().await;
    }
}

#[cfg(not(any(test, feature = "test-support")))]
async fn wait_for_terminal_release(_control: Option<&RunnerTestControl>) {
    std::future::pending::<()>().await;
}

// The frame protocol constants come from the shared supervisor-unit core
// (`crate::supervised_unit`), so the runner and both supervisor
// units share one wire protocol.
#[cfg(unix)]
pub use crate::supervised_unit::MSG_ALL_CHILDREN_REAPED;
#[cfg(unix)]
pub use crate::supervised_unit::{
    MSG_ANCHOR_READY, MSG_NO_OWNERSHIP, MSG_OWNERSHIP_ESTABLISHED, MSG_PROCESS_CONTROL_FAILURE,
    MSG_SHELL_EXITED, MSG_SIGNAL_ATTEMPT, MSG_START,
};

/// The test-only control seams of one owned invocation.
///
/// In non-test builds only the explicit external diagnostic fixture capability
/// remains; ordinary tool environment data can never construct this control.
/// The seams exist so in-crate regressions can
/// observe the exact shell-exit boundary, deterministically inject
/// supervisor setup / wait / signal / command-spawn failures, model the
/// ownership release transition, record every process-group signal attempt,
/// and locate the invocation's process-group id — without an operating
/// system mocking framework.
#[cfg_attr(
    any(test, feature = "test-support"),
    allow(clippy::struct_excessive_bools)
)] // a bounded test-seam bundle
#[derive(Clone)]
pub struct RunnerTestControl {
    #[cfg(any(test, feature = "test-support"))]
    pub anchor_stop_socket: Option<std::path::PathBuf>,
    pub diagnostics: crate::bash_supervisor::diagnostics::FixtureControl,
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub pause_at_shell_exit: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub lifecycle: RunnerLifecycleHook,
    #[cfg(any(test, feature = "test-support"))]
    pub fail_supervisor_spawn: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub fail_command_spawn: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub fail_signal: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub fail_wait: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub interrupt_direct_wait: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    pub fail_direct_wait_after_exit: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub fail_sigterm_handler: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub fail_subreaper_init: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub force_anchor_loss: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    pub force_emergency_anchor_unavailable: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    pub anchor_pid_file: Option<std::path::PathBuf>,
    #[cfg(any(test, feature = "test-support"))]
    pub recorded_signals: Arc<Mutex<Vec<RecordedSignal>>>,
    #[cfg(any(test, feature = "test-support"))]
    pub terminal_hold: Option<RunnerTerminalHold>,
    #[cfg(any(test, feature = "test-support"))]
    pub start_hold: Option<RunnerStartHold>,
    #[cfg(any(test, feature = "test-support"))]
    pub start_write_limit: Option<usize>,
    #[cfg(any(test, feature = "test-support"))]
    pub channel_eof: Option<RunnerChannelEofHook>,
    /// Overrides the process-global nested containment authority for this
    /// one invocation (Issue #145).
    ///
    /// The authority is process-global in production because a subagent
    /// child has exactly one parent. In the test binary many supervised
    /// units run concurrently, so a globally installed test authority would
    /// receive every other test's offers too. This seam scopes a recording
    /// authority to exactly the invocation under test; the global path is
    /// covered separately.
    #[cfg(any(test, feature = "test-support"))]
    pub nested_authority: Option<Arc<dyn crate::nested_containment::NestedAnchorAuthority>>,
}

impl RunnerTestControl {
    /// A control bundle without failures.
    #[must_use]
    #[cfg(any(test, feature = "test-support"))]
    #[allow(clippy::new_without_default)] // test-seam construction
    pub fn new() -> Self {
        Self {
            anchor_stop_socket: None,
            diagnostics: crate::bash_supervisor::diagnostics::FixtureControl::default(),
            #[cfg(target_os = "linux")]
            pause_at_shell_exit: false,
            lifecycle: RunnerLifecycleHook::new(),
            nested_authority: None,
            fail_supervisor_spawn: false,
            fail_command_spawn: false,
            fail_signal: false,
            fail_wait: false,
            interrupt_direct_wait: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            fail_direct_wait_after_exit: false,
            fail_sigterm_handler: false,
            fail_subreaper_init: false,
            force_anchor_loss: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            force_emergency_anchor_unavailable: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            anchor_pid_file: None,
            recorded_signals: Arc::new(Mutex::new(Vec::new())),
            terminal_hold: None,
            start_hold: None,
            start_write_limit: None,
            channel_eof: None,
        }
    }

    /// A control bundle with external diagnostics disabled.
    #[cfg_attr(not(test), allow(dead_code))] // test-only seams
    #[must_use]
    #[cfg(not(any(test, feature = "test-support")))]
    #[allow(clippy::new_without_default)] // test-seam construction
    pub fn new() -> Self {
        Self {
            diagnostics: crate::bash_supervisor::diagnostics::FixtureControl::default(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn record_signal(&self, recorded: RecordedSignal) {
        self.recorded_signals
            .lock()
            .expect("recorded signals lock")
            .push(recorded);
    }

    /// The recorded process-group signal attempts so far.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn recorded_signals(&self) -> Vec<RecordedSignal> {
        self.recorded_signals
            .lock()
            .expect("recorded signals lock")
            .clone()
    }
}

/// The owned supervised-command runner.
///
/// [`SupervisedCommandRunner::spawn`] spawns the supervisor unit and hands
/// the child stdout/stderr pipes to the caller; [`SupervisedCommandRunner::settle`]
/// drives the lifecycle to its terminal state and returns the outcome
/// intent. The child is reaped by the runner.
pub struct SupervisedCommandRunner {
    child: tokio::process::Child,
    _environment_snapshot: tempfile::NamedTempFile,
    stream: tokio::net::unix::OwnedWriteHalf,
    incoming: tokio::net::unix::OwnedReadHalf,
    event_reader: SupervisorEventReader,
    cancellation: ProcessSignal,
    /// A separate native authority, such as the standalone command's root.
    start_guard: Option<ProcessSignal>,
    start_write: StartWrite,
    timeout: Option<Duration>,
    start: tokio::time::Instant,
    lifecycle: ProcessLifecycle,
    supervisor_channel: SupervisorChannel,
    direct_child_reaped: bool,
    failure: Option<String>,
    settled: Option<Settled>,
    exit_status: Option<ExitStatus>,
    terminate_sent: bool,
    trace: Option<crate::bash_supervisor::diagnostics::Trace>,
    terminate_deadline: Option<tokio::time::Instant>,
    terminal_event_held: bool,
    /// The nested containment gate of this unit (Issue #145).
    ///
    /// In the top-level runtime it resolves immediately and this runner
    /// behaves exactly as it did before. Inside a subagent child it holds
    /// the unit's `START` closed until the top-level parent has
    /// acknowledged retention of this exact `pgid`.
    anchor_gate: crate::nested_containment::AnchorGate,
    control: Option<RunnerTestControl>,
    witness: ProcessWitness,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartWrite {
    Idle,
    Pending,
}

/// The physical lifecycle witness one owner reads without holding the
/// runner. `start_crossed` is set **inside the same signal grant** that
/// writes the complete 5-byte START frame, so a `cancel_with` closure
/// can classify CancelledBeforeStart vs already-crossed atomically —
/// never inferred after the fact. `exited`/`exit_code` are set only when
/// the supervisor reports the actual `ShellExited` event.
#[derive(Clone, Debug, Default)]
pub struct ProcessWitness {
    inner: Arc<WitnessState>,
}

#[derive(Debug, Default)]
struct WitnessState {
    start_crossed: std::sync::atomic::AtomicBool,
    exited: std::sync::atomic::AtomicBool,
    /// -1 = no code observed (signal or unset), otherwise the exit code.
    exit_code: std::sync::atomic::AtomicI64,
    progress: tokio::sync::Notify,
}

impl ProcessWitness {
    /// Whether the complete START frame provably crossed its grant.
    #[must_use]
    pub fn start_crossed(&self) -> bool {
        self.inner
            .start_crossed
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether the actual `ShellExited` event was observed.
    #[must_use]
    pub fn exited(&self) -> bool {
        self.inner.exited.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The observed exit code — `None` before `ShellExited` or when the
    /// platform reported no code.
    #[must_use]
    pub fn exit_code(&self) -> Option<i32> {
        self.exited()
            .then(|| {
                self.inner
                    .exit_code
                    .load(std::sync::atomic::Ordering::Relaxed)
            })
            .and_then(|code| i32::try_from(code).ok())
            .filter(|code| *code >= 0)
    }

    /// Wakes the lifecycle driver after a START or exit observation. The
    /// driver reads both flags again since consecutive observations may merge.
    pub async fn changed(&self) {
        self.inner.progress.notified().await;
    }
}

impl SupervisedCommandRunner {
    /// Bind an independently owned authority to the native START transaction.
    /// It must not be a child of this invocation's cancellation family: that
    /// family already shares one commit mutex and is acquired exactly once.
    pub fn guard_start(&mut self, authority: ProcessSignal) {
        self.start_guard = Some(authority);
    }

    /// The shared lifecycle witness of this invocation.
    #[must_use]
    pub fn witness(&self) -> ProcessWitness {
        self.witness.clone()
    }

    fn try_start(&self) -> Option<std::io::Result<usize>> {
        let frame = [1u8, 0, 0, 0, MSG_START];
        #[cfg(any(test, feature = "test-support"))]
        let count = self
            .control
            .as_ref()
            .and_then(|control| control.start_write_limit)
            .unwrap_or(frame.len());
        #[cfg(not(any(test, feature = "test-support")))]
        let count = frame.len();
        let witness = self.witness.clone();
        let write = || {
            self.cancellation.with_active(|| {
                let written = self.stream.try_write(&frame[..count]);
                if matches!(written, Ok(5)) {
                    // The crossing observation shares the START grant:
                    // a concurrent `cancel_with` sees exactly one side.
                    witness
                        .inner
                        .start_crossed
                        .store(true, std::sync::atomic::Ordering::Release);
                    witness.inner.progress.notify_one();
                }
                written
            })
        };
        // Root and invocation are distinct native owners. No registry, Host
        // or environment-I/O lock is acquired under these short grants.
        match &self.start_guard {
            Some(authority) => authority.with_active(write).flatten(),
            None => write(),
        }
    }

    fn fail_start(&mut self, message: String) {
        use std::os::fd::AsRawFd;
        // A short frame is not a START grant. Never append TERMINATE to a
        // partial prefix. EOF closes the gate while the read half and child
        // owner continue to collect physical settlement proof.
        let _ = nix::sys::socket::shutdown(
            self.stream.as_ref().as_raw_fd(),
            nix::sys::socket::Shutdown::Write,
        );
        self.failure = Some(message);
        self.terminate_sent = true;
        self.terminate_deadline = Some(tokio::time::Instant::now() + BASH_TERMINATION_CONFIRMATION);
    }

    fn trace_event(&mut self, event: crate::bash_supervisor::diagnostics::Event) {
        if let Some(trace) = &mut self.trace {
            trace.record(event);
        }
    }

    /// Spawns the supervisor unit for one owned command.
    ///
    /// The runtime child-subreaper capability is a pre-ownership
    /// prerequisite, consulted lazily, one-time, idempotently (see
    /// `crate::process_supervision`) before the supervisor unit
    /// spawns, so `START` — which authorizes the command spawn — is never
    /// sent before catastrophic fallback authority exists.
    ///
    /// The returned pipes are the supervisor unit's stdout/stderr (the
    /// owned command's streams); the caller owns their capture. The runner
    /// owns the supervisor child.
    #[cfg(unix)]
    #[allow(clippy::too_many_lines)] // one coherent spawn/settle pipeline
    pub fn spawn(
        spec: &SupervisedCommandSpec,
        control: Option<RunnerTestControl>,
    ) -> Result<
        (
            Self,
            Option<tokio::process::ChildStdout>,
            Option<tokio::process::ChildStderr>,
        ),
        RunnerSpawnError,
    > {
        Self::spawn_program(spec, control, None, None)
    }

    #[cfg(unix)]
    #[allow(clippy::too_many_lines)] // The single shared supervisor spawn boundary.
    pub fn spawn_program(
        spec: &SupervisedCommandSpec,
        control: Option<RunnerTestControl>,
        program: Option<&ProgramInvocation>,
        private_stdin: Option<OwnedFd>,
    ) -> Result<
        (
            Self,
            Option<tokio::process::ChildStdout>,
            Option<tokio::process::ChildStderr>,
        ),
        RunnerSpawnError,
    > {
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = control;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(control) = &control
            && control.fail_subreaper_init
        {
            return Err(RunnerSpawnError::Subreaper(
                "injected child-subreaper initialization failure".to_owned(),
            ));
        }
        if let Err(error) = crate::process_supervision::ensure_child_subreaper() {
            return Err(RunnerSpawnError::Subreaper(error));
        }
        let (stream_a, stream_b) = std::os::unix::net::UnixStream::pair()
            .map_err(|error| RunnerSpawnError::ControlChannel(error.to_string()))?;
        let has_private_stdin = private_stdin.is_some();
        if let Some(input) = private_stdin {
            crate::invocation::private_stdin::send(&stream_a, input)
                .map_err(|error| RunnerSpawnError::ControlChannel(error.to_string()))?;
        }
        // Complete every control-transport operation before the supervisor
        // exists. Once `spawn()` succeeds, ownership transfers directly
        // into the returned runner; no post-spawn setup error can strand an
        // unreaped child.
        nix::fcntl::fcntl(
            &stream_a,
            nix::fcntl::FcntlArg::F_SETFL(nix::fcntl::OFlag::O_NONBLOCK),
        )
        .map_err(|error| RunnerSpawnError::ControlChannel(error.to_string()))?;
        let stream = tokio::net::UnixStream::from_std(stream_a)
            .map_err(|error| RunnerSpawnError::ControlChannel(error.to_string()))?;
        // Tokio's owned halves share this socket; no descriptor or process
        // owner is duplicated. Read and write readiness can be selected together.
        let (incoming, stream) = stream.into_split();

        let supervisor_path = supervisor_binary();
        let mut supervisor = tokio::process::Command::new(&supervisor_path);
        supervisor.current_dir(&spec.cwd);
        supervisor.env_clear();
        let environment_snapshot =
            crate::supervised_unit::snapshot_command_environment(&spec.command_environment)
                .map_err(RunnerSpawnError::ControlChannel)?;
        supervisor.env(
            crate::supervised_unit::COMMAND_ENVIRONMENT_FILE_ENV,
            environment_snapshot.path(),
        );
        if let Some(control) = &control {
            control.diagnostics.configure(&mut supervisor);
            #[cfg(any(test, feature = "test-support"))]
            if let Some(path) = &control.anchor_stop_socket {
                supervisor.env(
                    crate::bash_supervisor::diagnostics::ANCHOR_STOP_GATE_ENV,
                    path,
                );
            }
        }
        supervisor.env(SUPERVISOR_ROLE_ENV, ROLE_OUTER);
        supervisor.env(COMMAND_ENV, &spec.command);
        if has_private_stdin {
            supervisor.env(crate::invocation::private_stdin::ENV, "1");
        }
        if let Some(program) = program {
            supervisor.env(
                PROGRAM_INVOCATION_ENV,
                serde_json::to_string(program)
                    .map_err(|error| RunnerSpawnError::ControlChannel(error.to_string()))?,
            );
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(control) = &control {
            if let Some(path) = &control.anchor_pid_file {
                supervisor.env(ANCHOR_PID_FILE_ENV, path);
            }
            if control.fail_signal {
                supervisor.env(FAIL_SIGNAL_ENV, "1");
            }
            if control.fail_wait {
                supervisor.env(FAIL_WAIT_ENV, "1");
            }
            if control.fail_command_spawn {
                supervisor.env(FAIL_COMMAND_SPAWN_ENV, "1");
            }
            if control.fail_sigterm_handler {
                supervisor.env(FAIL_SIGTERM_HANDLER_ENV, "1");
            }
            if control
                .force_anchor_loss
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                supervisor.env(FORCE_ANCHOR_LOSS_ENV, "1");
            }
        }
        supervisor.stdin(Stdio::from(OwnedFd::from(stream_b)));
        supervisor.stdout(Stdio::piped());
        supervisor.stderr(Stdio::piped());
        #[cfg(any(test, feature = "test-support"))]
        if let Some(control) = &control
            && control.fail_supervisor_spawn
        {
            return Err(RunnerSpawnError::InjectedSupervisorSpawn);
        }
        let mut child = match supervisor.spawn() {
            Ok(child) => child,
            Err(error) => {
                return Err(RunnerSpawnError::SupervisorSpawn(format!(
                    "{} (executable: {}; working directory: {}). Keep companion binaries beside the executable (or stage test harnesses with `python3 test-support/prepare_native_tests.py -- cargo test ... --no-run`)",
                    error,
                    supervisor_path.display(),
                    spec.cwd.display(),
                )));
            }
        };
        // The reusable Command retains its configured child-side stdio
        // handle. Drop it after the one spawn so supervisor death is
        // observable as EOF.
        drop(supervisor);
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        Ok((
            Self {
                child,
                _environment_snapshot: environment_snapshot,
                stream,
                incoming,
                event_reader: SupervisorEventReader::default(),
                cancellation: spec.cancellation.clone(),
                start_guard: None,
                start_write: StartWrite::Idle,
                witness: ProcessWitness::default(),
                timeout: spec.timeout,
                start: tokio::time::Instant::now(),
                lifecycle: ProcessLifecycle::PreOwnership,
                supervisor_channel: SupervisorChannel::Connected,
                direct_child_reaped: false,
                failure: None,
                settled: None,
                exit_status: None,
                terminate_sent: false,
                trace: control
                    .as_ref()
                    .and_then(|control| control.diagnostics.trace.as_ref())
                    .map(crate::bash_supervisor::diagnostics::Trace::new),
                terminate_deadline: None,
                terminal_event_held: false,
                anchor_gate: crate::nested_containment::AnchorGate::Idle,
                control,
            },
            stdout_pipe,
            stderr_pipe,
        ))
    }

    /// Drives the invocation lifecycle to its terminal state.
    ///
    /// The outcome intent and lifecycle settlement are distinct: the loop
    /// may return only when an outcome intent (failure, cancellation/
    /// timeout, or the shell's natural status) is known and the owned child
    /// set is terminal, and the direct supervisor child has been reaped.
    /// Shell-parent exit is not settlement, and neither is a detected
    /// failure: owned work must be contained and terminal before any
    /// outcome — success, failure, cancelled, or timed out — is produced.
    #[cfg(unix)]
    #[allow(clippy::too_many_lines)] // one coherent spawn/settle pipeline
    pub async fn settle(&mut self) -> ProcessTermination {
        loop {
            let outcome_intent =
                self.failure.is_some() || self.settled.is_some() || self.exit_status.is_some();
            if outcome_intent && self.lifecycle.is_terminal() {
                break;
            }
            if self.terminate_sent
                && !self.lifecycle.is_terminal()
                && self
                    .terminate_deadline
                    .is_some_and(|deadline| tokio::time::Instant::now() >= deadline)
            {
                self.failure = Some(ProcessControlError::QuiescenceTimeout.to_string());
                self.terminate_deadline = None;
                continue;
            }
            tokio::select! {
                biased;
                () = self.cancellation.cancelled(), if self.settled.is_none() && !self.terminate_sent => {
                    self.settled = Some(Settled::Cancelled);
                    let sent = send_terminate(&mut self.stream).await;
                    self.terminate_sent = true;
                    self.trace_event(crate::bash_supervisor::diagnostics::Event::TerminateSent { sent });
                    self.terminate_deadline = Some(tokio::time::Instant::now() + BASH_TERMINATION_CONFIRMATION);
                }
                () = async {
                    match self.timeout {
                        Some(timeout) => tokio::time::sleep_until(self.start + timeout).await,
                        None => std::future::pending().await,
                    }
                }, if self.settled.is_none() && !self.terminate_sent => {
                    self.settled = Some(Settled::TimedOut);
                    let sent = send_terminate(&mut self.stream).await;
                    self.terminate_sent = true;
                    self.trace_event(crate::bash_supervisor::diagnostics::Event::TerminateSent { sent });
                    self.terminate_deadline = Some(tokio::time::Instant::now() + BASH_TERMINATION_CONFIRMATION);
                }
                () = wait_for_forced_timeout(self.control.as_ref()), if self.settled.is_none() && !self.terminate_sent => {
                    self.settled = Some(Settled::TimedOut);
                    let sent = send_terminate(&mut self.stream).await;
                    self.terminate_sent = true;
                    self.trace_event(crate::bash_supervisor::diagnostics::Event::TerminateSent { sent });
                    self.terminate_deadline = Some(tokio::time::Instant::now() + BASH_TERMINATION_CONFIRMATION);
                }
                event = self.event_reader.read(&mut self.incoming), if self.supervisor_channel == SupervisorChannel::Connected => match event {
                    Ok(Some(SupervisorEvent::AnchorReady { pgid })) => {
                        if pgid <= 0 || self.lifecycle != ProcessLifecycle::PreOwnership {
                            self.failure = Some("invalid Bash ownership anchor transition".to_owned());
                        } else {
                            self.lifecycle = ProcessLifecycle::OwnershipPossible { pgid };
                            // START is NOT sent here. The nested containment
                            // gate is opened first; in the top-level runtime
                            // it resolves immediately, and inside a subagent
                            // child it resolves only when the top-level
                            // parent has acknowledged retention of this exact
                            // anchor. The offer is polled as its own select
                            // arm so cancellation and the invocation deadline
                            // stay authoritative while the parent decides.
                            #[cfg(any(test, feature = "test-support"))]
                            let authority = self
                                .control
                                .as_ref()
                                .and_then(|control| control.nested_authority.clone());
                            #[cfg(not(any(test, feature = "test-support")))]
                            let authority: Option<
                                std::sync::Arc<
                                    dyn crate::nested_containment::NestedAnchorAuthority,
                                >,
                            > = None;
                            self.anchor_gate.offer_with(pgid, authority);
                        }
                    }
                    Ok(Some(SupervisorEvent::OwnershipEstablished)) => {
                        if let ProcessLifecycle::OwnershipPossible { pgid } = self.lifecycle {
                            self.lifecycle = ProcessLifecycle::Owned { pgid };
                            #[cfg(any(test, feature = "test-support"))]
                            if let Some(control) = self.control.as_ref() {
                                control.lifecycle.mark_ownership_established();
                            }
                        } else {
                            self.failure = Some("invalid Bash ownership commit transition".to_owned());
                        }
                    }
                    Ok(Some(SupervisorEvent::NoOwnership { .. })) => {
                        if matches!(self.lifecycle, ProcessLifecycle::PreOwnership | ProcessLifecycle::OwnershipPossible { .. }) {
                            self.lifecycle = ProcessLifecycle::Terminal;
                        } else {
                            self.failure = Some("invalid no-ownership terminal transition".to_owned());
                        }
                    }
                    Ok(Some(SupervisorEvent::ShellExited { status })) => {
                        self.exit_status = Some(status);
                        self.witness
                            .inner
                            .exit_code
                            .store(i64::from(status.code().unwrap_or(-1)), std::sync::atomic::Ordering::Release);
                        self.witness
                            .inner
                            .exited
                            .store(true, std::sync::atomic::Ordering::Release);
                        self.witness.inner.progress.notify_one();
                        #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
                        if let Some(control) = self.control.as_ref()
                            && control.pause_at_shell_exit
                            && self.settled.is_none()
                            && !self.terminate_sent
                        {
                            control.lifecycle.pause_after_shell_exit().await;
                        }
                    }
                    Ok(Some(SupervisorEvent::AllChildrenReaped)) => {
                        // Physical containment can outlive an abnormally lost
                        // inner supervisor. Missing shell status is a control
                        // failure, never a reason to wait for the run deadline.
                        if self.failure.is_none() && self.settled.is_none() && self.exit_status.is_none() {
                            self.failure = Some(ProcessControlError::UnexpectedSupervisorExit.to_string());
                        }
                        self.trace_event(crate::bash_supervisor::diagnostics::Event::TerminalObserved);
                        send_terminal_ack(&mut self.stream).await;
                        #[cfg(any(test, feature = "test-support"))]
                        if let Some(control) = self.control.as_ref() {
                            control.lifecycle.mark_terminal();
                        }
                        #[cfg(any(test, feature = "test-support"))]
                        if let Some(hold) = self.control.as_ref().and_then(|control| control.terminal_hold.as_ref()) {
                            let _ = hold.held_tx.send(true);
                            self.terminal_event_held = true;
                        } else {
                            self.lifecycle = ProcessLifecycle::Terminal;
                        }
                        #[cfg(not(any(test, feature = "test-support")))]
                        {
                            self.lifecycle = ProcessLifecycle::Terminal;
                        }
                    }
                    Ok(Some(SupervisorEvent::ProcessControlFailure { message })) => {
                        self.failure = Some(message);
                    }
                    Ok(Some(SupervisorEvent::SignalAttempt { pgid, signal, emitted })) => {
                        #[cfg(any(test, feature = "test-support"))]
                        if let Some(control) = self.control.as_ref() {
                            use nix::sys::signal::Signal;
                            let signal_name = Signal::try_from(signal)
                                .map_or("unknown", Signal::as_str);
                            control.record_signal(RecordedSignal {
                                pgid,
                                signal: signal_name,
                                emitted,
                            });
                        }
                        #[cfg(not(any(test, feature = "test-support")))]
                        let _ = (pgid, signal, emitted);
                    }
                    Ok(None) => {
                        #[cfg(any(test, feature = "test-support"))]
                        if let Some(hook) = self.control.as_ref().and_then(|control| control.channel_eof.as_ref()) {
                            let _ = hook.seen_tx.send(true);
                        }
                        self.supervisor_channel = SupervisorChannel::Lost;
                        if self.terminal_event_held {
                            continue;
                        }
                        if !self.lifecycle.is_terminal() {
                            self.failure = Some(ProcessControlError::UnexpectedSupervisorExit.to_string());
                        }
                        match self.lifecycle {
                            ProcessLifecycle::PreOwnership => {
                                self.lifecycle = ProcessLifecycle::Terminal;
                            }
                            ProcessLifecycle::OwnershipPossible { pgid }
                            | ProcessLifecycle::Owned { pgid } => {
                                if self
                                    .emergency_containment_after_supervisor_loss(pgid)
                                    .await
                                {
                                    self.direct_child_reaped = true;
                                    self.trace_event(crate::bash_supervisor::diagnostics::Event::DirectChildReaped);
                                }
                            }
                            ProcessLifecycle::Terminal => {}
                        }
                    }
                    Err(error) => {
                        #[cfg(any(test, feature = "test-support"))]
                        if let Some(hook) = self.control.as_ref().and_then(|control| control.channel_eof.as_ref()) {
                            let _ = hook.seen_tx.send(true);
                        }
                        self.failure = Some(error);
                        self.supervisor_channel = SupervisorChannel::Lost;
                        if self.terminal_event_held {
                            continue;
                        }
                        match self.lifecycle {
                            ProcessLifecycle::PreOwnership => {
                                self.lifecycle = ProcessLifecycle::Terminal;
                            }
                            ProcessLifecycle::OwnershipPossible { pgid }
                            | ProcessLifecycle::Owned { pgid } => {
                                if self
                                    .emergency_containment_after_supervisor_loss(pgid)
                                    .await
                                {
                                    self.direct_child_reaped = true;
                                    self.trace_event(crate::bash_supervisor::diagnostics::Event::DirectChildReaped);
                                }
                            }
                            ProcessLifecycle::Terminal => {}
                        }
                    }
                },
                anchored = self.anchor_gate.settle_offer(), if self.anchor_gate.is_pending() => {
                    match anchored {
                        Ok(()) => {
                            self.start_write = StartWrite::Pending;
                        }
                        Err(error) => {
                            // The unit never crossed its START gate, so no
                            // semantic command was ever spawned. The
                            // supervisor is told to terminate and the
                            // ordinary settlement proves the empty unit
                            // terminal.
                            self.failure = Some(error.to_string());
                            if !self.terminate_sent {
                                let sent = send_terminate(&mut self.stream).await;
                                self.terminate_sent = true;
                                self.trace_event(crate::bash_supervisor::diagnostics::Event::TerminateSent { sent });
                                self.terminate_deadline = Some(
                                    tokio::time::Instant::now() + BASH_TERMINATION_CONFIRMATION,
                                );
                            }
                        }
                    }
                }
                ready = self.stream.writable(), if self.start_write == StartWrite::Pending && !self.terminate_sent => {
                    if let Err(error) = ready {
                        self.start_write = StartWrite::Idle;
                        self.fail_start(format!("cannot prepare the ownership gate: {error}"));
                        continue;
                    }
                    #[cfg(any(test, feature = "test-support"))]
                    if let Some(hold) = self.control.as_ref().and_then(|control| control.start_hold.as_ref()) {
                        hold.pause().await;
                    }
                    match self.try_start() {
                        Some(Ok(5)) => self.start_write = StartWrite::Idle,
                        Some(Err(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {},
                        None => {
                            self.start_write = StartWrite::Idle;
                            self.cancellation.cancel();
                        },
                        Some(result) => {
                            self.start_write = StartWrite::Idle;
                            self.fail_start(format!("cannot commit the ownership gate: {result:?}"));
                        },
                    }
                }
                () = wait_for_terminal_release(self.control.as_ref()), if self.terminal_event_held => {
                    self.terminal_event_held = false;
                    self.lifecycle = ProcessLifecycle::Terminal;
                }
                () = async {
                    match self.terminate_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                }, if self.terminate_sent && !self.lifecycle.is_terminal() && self.terminate_deadline.is_some() => {
                    self.failure = Some(ProcessControlError::QuiescenceTimeout.to_string());
                    self.terminate_deadline = None;
                    #[cfg(any(test, feature = "test-support"))]
                    if let Some(hold) = self.control.as_ref().and_then(|control| control.terminal_hold.as_ref()) {
                        let _ = hold.watchdog_tx.send(true);
                    }
                }
            }
        }

        // The unit is terminal: release the parent's retained anchor for
        // exactly this unit. Releasing here — after the loop proved the
        // unit's own physical terminality and never earlier — is what makes
        // the parent's retention correct: an anchor is dropped only against
        // proof, never because some other part of the tree exited. The
        // release awaits its bounded delivery: while the parent control
        // plane is alive a proven-terminal release is never dropped.
        self.anchor_gate.release().await;

        // Process terminality was proven by the outer supervisor before this
        // point. Reaping the already-terminal direct child is semantically
        // required; it is never abandoned.
        if !self.direct_child_reaped {
            let wait = loop {
                #[cfg(any(test, feature = "test-support"))]
                let interrupted = self.control.as_ref().is_some_and(|control| {
                    control
                        .interrupt_direct_wait
                        .swap(false, std::sync::atomic::Ordering::SeqCst)
                });
                #[cfg(not(any(test, feature = "test-support")))]
                let interrupted = false;
                let result = if interrupted {
                    Err(std::io::ErrorKind::Interrupted.into())
                } else {
                    self.child.wait().await
                };
                match result {
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    result => break result,
                }
            };
            // Reap the actual helper in the fixture, then exercise the
            // same non-Interrupted wait failure branch without a leaked child.
            #[cfg(any(test, feature = "test-support"))]
            let wait = if wait.is_ok()
                && self
                    .control
                    .as_ref()
                    .is_some_and(|control| control.fail_direct_wait_after_exit)
            {
                assert!(self.exit_status.and_then(|status| status.code()).is_some());
                Err(std::io::ErrorKind::PermissionDenied.into())
            } else {
                wait
            };
            match wait {
                Ok(_) => {
                    self.direct_child_reaped = true;
                    self.trace_event(crate::bash_supervisor::diagnostics::Event::DirectChildReaped);
                    #[cfg(any(test, feature = "test-support"))]
                    if let Some(control) = self.control.as_ref() {
                        control.lifecycle.mark_direct_child_reaped();
                    }
                }
                Err(error) => {
                    self.failure = Some(format!(
                        "cannot reap the terminal supervisor child: {error}"
                    ));
                }
            }
        }

        let intent = if let Some(failure_message) = self.failure.take() {
            ProcessOutcomeIntent::ProcessControlFailed(failure_message)
        } else if let Some(settled) = self.settled {
            match settled {
                Settled::Cancelled => ProcessOutcomeIntent::Cancelled,
                Settled::TimedOut => ProcessOutcomeIntent::TimedOut,
            }
        } else {
            ProcessOutcomeIntent::Completed
        };
        ProcessTermination {
            exit_status: self.exit_status,
            intent,
            physical_settlement_proven: self.lifecycle.is_terminal() && self.direct_child_reaped,
        }
    }

    /// The catastrophic emergency path of an owned invocation whose
    /// supervisor unit was lost: reaps the lost outer supervisor and runs
    /// the adopted-anchor containment.
    ///
    /// Returns whether the direct outer supervisor was reaped.
    #[cfg(unix)]
    async fn emergency_containment_after_supervisor_loss(&mut self, pgid: i32) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        let control = self.control.clone();
        if let Err(error) = self.child.wait().await {
            self.failure = Some(format!("cannot reap the lost outer supervisor: {error}"));
            return false;
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(control) = control.as_ref() {
            control.lifecycle.mark_direct_child_reaped();
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = control
            .as_ref()
            .and_then(|control| control.channel_eof.as_ref())
        {
            hook.pause_before_emergency().await;
        }
        #[cfg(any(test, feature = "test-support"))]
        let anchor_unavailable = control.is_some_and(|control| {
            control
                .force_emergency_anchor_unavailable
                .load(std::sync::atomic::Ordering::SeqCst)
        });
        #[cfg(not(any(test, feature = "test-support")))]
        let anchor_unavailable = false;
        match tokio::task::spawn_blocking(move || {
            if anchor_unavailable {
                return Ok(EmergencyContainment::AnchorUnavailable);
            }
            emergency_contain_group(pgid)
        })
        .await
        {
            Ok(Ok(EmergencyContainment::TerminalProven)) => {
                self.lifecycle = ProcessLifecycle::Terminal;
            }
            Ok(Ok(EmergencyContainment::AnchorUnavailable)) => {
                // Anchor loss is never itself a terminal process-group
                // proof: the owned group may still exist. The lifecycle
                // remains non-terminal and the already-recorded failure
                // intent cannot commit an outcome.
            }
            Ok(Err(error)) => self.failure = Some(error),
            Err(error) => {
                self.failure = Some(format!("emergency containment task failed: {error}"));
            }
        }
        true
    }
}

/// The bounded confirmation window of the owned process tree.
///
/// Mirrors `the root Bash termination-confirmation bound`; the
/// runner lives below the tools layer, so the value is mirrored here.
#[cfg(unix)]
const BASH_TERMINATION_CONFIRMATION: Duration = Duration::from_secs(6);

/// One connection's asynchronous control decoder. Partial header/payload bytes
/// belong to this owner, never to a cancellable `select!` arm. Each `read` is
/// cancellation-safe; its byte count commits before another await can yield.
#[cfg(unix)]
#[derive(Default)]
pub struct SupervisorEventReader {
    header: [u8; 4],
    header_read: usize,
    frame: Vec<u8>,
    frame_read: usize,
}

#[cfg(unix)]
impl SupervisorEventReader {
    /// Reads one `[u32 LE length][kind][payload]` frame. Header EOF still means
    /// channel closure; EOF inside a declared payload is a protocol failure.
    pub async fn read<R: tokio::io::AsyncRead + Unpin>(
        &mut self,
        stream: &mut R,
    ) -> Result<Option<SupervisorEvent>, String> {
        while self.header_read < self.header.len() {
            match stream.read(&mut self.header[self.header_read..]).await {
                Ok(0) => return Ok(None),
                Ok(count) => self.header_read += count,
                Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(error) => {
                    return Err(format!(
                        "cannot read the supervisor control channel: {error}"
                    ));
                }
            }
        }
        self.frame
            .resize(u32::from_le_bytes(self.header) as usize, 0);
        while self.frame_read < self.frame.len() {
            let count = stream
                .read(&mut self.frame[self.frame_read..])
                .await
                .map_err(|error| format!("cannot read the supervisor control frame: {error}"))?;
            if count == 0 {
                return Err("cannot read the supervisor control frame: early eof".to_owned());
            }
            self.frame_read += count;
        }
        let event = decode_supervisor_event(&self.frame);
        self.header_read = 0;
        self.frame_read = 0;
        self.frame.clear();
        event
    }
}

#[cfg(unix)]
fn decode_supervisor_event(frame: &[u8]) -> Result<Option<SupervisorEvent>, String> {
    let Some((&kind, payload)) = frame.split_first() else {
        return Err("empty supervisor control frame".to_owned());
    };
    match kind {
        MSG_ANCHOR_READY => {
            if payload.len() != 4 {
                return Err("malformed supervisor anchor-ready frame".to_owned());
            }
            Ok(Some(SupervisorEvent::AnchorReady {
                pgid: i32::from_le_bytes(payload.try_into().expect("four bytes")),
            }))
        }
        MSG_OWNERSHIP_ESTABLISHED => Ok(Some(SupervisorEvent::OwnershipEstablished)),
        MSG_NO_OWNERSHIP => {
            // `NoOwnership` is terminal evidence, so its grammar is strict
            // and fails closed:
            //
            //   payload length 0             -> no pre-anchor child was
            //                                   ever created;
            //   payload length 4, pid > 0    -> that direct child pid was
            //                                   provably reaped;
            //   anything else                -> protocol error.
            //
            // A malformed length or a non-positive pid is never silently
            // mapped to `None`: that would manufacture a vacuous terminal
            // proof ("no child existed") out of an unparseable frame.
            match payload.len() {
                0 => Ok(Some(SupervisorEvent::NoOwnership { reaped_child: None })),
                4 => {
                    let pid = i32::from_le_bytes(payload.try_into().expect("four bytes"));
                    if pid > 0 {
                        Ok(Some(SupervisorEvent::NoOwnership {
                            reaped_child: Some(pid),
                        }))
                    } else {
                        Err(format!(
                            "the supervisor no-ownership frame carries the non-positive reaped \
                             child pid {pid}"
                        ))
                    }
                }
                length => Err(format!(
                    "malformed supervisor no-ownership frame: {length} payload bytes"
                )),
            }
        }
        MSG_SHELL_EXITED => {
            // { exit_code: i32 LE, signaled: u8, signal: i32 LE }
            if payload.len() != 9 {
                return Err("malformed supervisor shell-exit frame".to_owned());
            }
            let code = i32::from_le_bytes(payload[0..4].try_into().expect("four bytes"));
            let signaled = payload[4];
            let signal = i32::from_le_bytes(payload[5..9].try_into().expect("four bytes"));
            let status = if signaled != 0 {
                ExitStatus::from_raw(signal)
            } else {
                ExitStatus::from_raw(code << 8)
            };
            Ok(Some(SupervisorEvent::ShellExited { status }))
        }
        MSG_ALL_CHILDREN_REAPED => Ok(Some(SupervisorEvent::AllChildrenReaped)),
        MSG_PROCESS_CONTROL_FAILURE => Ok(Some(SupervisorEvent::ProcessControlFailure {
            message: String::from_utf8_lossy(payload).into_owned(),
        })),
        MSG_SIGNAL_ATTEMPT => {
            // { pgid: i32 LE, signal: i32 LE, emitted: u8 }
            if payload.len() != 9 {
                return Err("malformed supervisor signal-attempt frame".to_owned());
            }
            let pgid = i32::from_le_bytes(payload[0..4].try_into().expect("four bytes"));
            let signal = i32::from_le_bytes(payload[4..8].try_into().expect("four bytes"));
            let emitted = payload[8] != 0;
            Ok(Some(SupervisorEvent::SignalAttempt {
                pgid,
                signal,
                emitted,
            }))
        }
        other => Err(format!("unknown supervisor event kind {other:#04x}")),
    }
}

/// The convenience bounded capture path: spawns one owned supervised
/// command, captures bounded stdout/stderr concurrently, settles the owned
/// process tree, and returns the terminal outcome.
#[cfg(unix)]
pub async fn run_supervised_command(
    spec: SupervisedCommandSpec,
    control: Option<RunnerTestControl>,
) -> Result<CapturedProcessResult, String> {
    #[cfg(any(test, feature = "test-support"))]
    crate::effects::observe_process();
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = control;
    let (mut runner, stdout_pipe, stderr_pipe) =
        SupervisedCommandRunner::spawn(&spec, control).map_err(|error| error.to_string())?;
    let stdout_task = stdout_pipe.map(|pipe| tokio::spawn(capture_bounded(pipe)));
    let stderr_task = stderr_pipe.map(|pipe| tokio::spawn(capture_bounded(pipe)));
    let termination = runner.settle().await;
    let stdout = await_capture(stdout_task).await?;
    let stderr = await_capture(stderr_task).await?;
    let exit_code = match (&termination.intent, termination.exit_status) {
        (ProcessOutcomeIntent::Completed, Some(status)) => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if status.signal().is_some() {
                    None
                } else {
                    status.code()
                }
            }
            #[cfg(not(unix))]
            {
                status.code()
            }
        }
        _ => None,
    };
    Ok(CapturedProcessResult {
        exit_code,
        intent: termination.intent,
        physical_settlement_proven: termination.physical_settlement_proven,
        stdout,
        stderr,
    })
}

/// Runs one direct argv through the same supervisor as Bash.
///
/// The program is not a shell command. Callers pass the executable and its
/// arguments; the supervisor still clears the process environment and applies
/// only `spec.command_environment`.
#[cfg(unix)]
#[cfg_attr(any(test, feature = "test-support"), allow(dead_code))]
pub async fn run_supervised_program(
    spec: SupervisedCommandSpec,
    program: ProgramInvocation,
    control: Option<RunnerTestControl>,
    observe_settlement: impl FnOnce(bool),
) -> Result<CapturedProcessResult, String> {
    #[cfg(any(test, feature = "test-support"))]
    crate::effects::observe_process();
    let (mut runner, stdout_pipe, stderr_pipe) =
        SupervisedCommandRunner::spawn_program(&spec, control, Some(&program), None)
            .map_err(|error| error.to_string())?;
    let stdout_task = stdout_pipe.map(|pipe| tokio::spawn(capture_bounded(pipe)));
    let stderr_task = stderr_pipe.map(|pipe| tokio::spawn(capture_bounded(pipe)));
    let termination = runner.settle().await;
    observe_settlement(termination.physical_settlement_proven);
    let stdout = await_capture(stdout_task).await?;
    let stderr = await_capture(stderr_task).await?;
    let exit_code = match (&termination.intent, termination.exit_status) {
        (ProcessOutcomeIntent::Completed, Some(status)) => {
            use std::os::unix::process::ExitStatusExt;
            if status.signal().is_some() {
                None
            } else {
                status.code()
            }
        }
        _ => None,
    };
    Ok(CapturedProcessResult {
        exit_code,
        intent: termination.intent,
        physical_settlement_proven: termination.physical_settlement_proven,
        stdout,
        stderr,
    })
}

/// Reads one child pipe up to the bounded capture limit, retaining a
/// deterministic truncation marker when the stream exceeds it.
#[cfg(unix)]
async fn capture_bounded<R>(mut pipe: R) -> Vec<u8>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let limit = MAX_PROCESS_OUTPUT_BYTES;
    let mut output = Vec::with_capacity(limit.min(64 * 1024));
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let read = match pipe.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        total += read as u64;
        let take = (limit + 1).saturating_sub(output.len());
        output.extend_from_slice(&buffer[..read.min(take)]);
    }
    if total > limit as u64 {
        output.truncate(limit);
        let marker = format!("\n...[truncated {} bytes]...\n", total - limit as u64);
        output.extend_from_slice(marker.as_bytes());
    }
    output
}

#[cfg(unix)]
async fn await_capture(
    handle: Option<tokio::task::JoinHandle<Vec<u8>>>,
) -> Result<Vec<u8>, String> {
    match handle {
        Some(handle) => handle
            .await
            .map_err(|join| format!("the output reader task failed: {join}")),
        None => Ok(Vec::new()),
    }
}

/// The signal number of a signal-terminated child, where known.
#[cfg(unix)]
pub fn unix_signal_of(exit: ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    exit.signal()
        .map_or_else(|| "unknown".to_owned(), |signal| signal.to_string())
}

impl core::fmt::Display for RunnerSpawnError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Subreaper(error) | Self::ControlChannel(error) | Self::SupervisorSpawn(error) => {
                write!(f, "{error}")
            }
            Self::InjectedSupervisorSpawn => write!(f, "injected supervisor spawn failure"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ProcessOutcomeIntent, RunnerBackedProcessRunner, RunnerTestControl, SupervisedCommandSpec,
        SupervisedProcessRunner,
    };
    use crate::signal::ProcessSignal;
    use std::time::Duration;

    #[cfg(unix)]
    fn spec(command: &str, cancellation: ProcessSignal) -> SupervisedCommandSpec {
        SupervisedCommandSpec {
            command: command.to_owned(),
            cwd: std::env::temp_dir(),
            command_environment: vec![(
                "PATH".to_owned(),
                "/usr/local/bin:/usr/bin:/bin".to_owned(),
            )],
            timeout: Some(Duration::from_secs(30)),
            cancellation,
        }
    }

    #[cfg(unix)]
    async fn await_lifecycle_settlement(control: &RunnerTestControl) {
        tokio::time::timeout(Duration::from_secs(15), control.lifecycle.await_terminal())
            .await
            .expect("the supervisor must report group terminality");
        tokio::time::timeout(
            Duration::from_secs(15),
            control.lifecycle.await_direct_child_reaped(),
        )
        .await
        .expect("rustX must reap the direct supervisor child");
    }

    #[tokio::test]
    async fn large_environment_reaches_the_real_supervisor_as_individual_entries() {
        let mut command = spec(
            "printf '%s' \"$LARGE_099\"; test -z \"${RUSTX_COMMAND_ENVIRONMENT_FILE+x}\"",
            ProcessSignal::new(),
        );
        command
            .command_environment
            .extend((0..100).map(|i| (format!("LARGE_{i:03}"), "x".repeat(1510))));
        let captured = super::run_supervised_command(command, None).await.unwrap();
        assert_eq!(captured.exit_code, Some(0), "{captured:?}");
        assert_eq!(captured.stdout, vec![b'x'; 1510]);
    }

    // ---- Issue #145: the nested containment gate ----
    //
    // These regressions prove the generic mechanism once, at its real
    // boundary — the shared supervised-command runner every production
    // consumer (native Bash and Managed Python uv/tool execution) goes
    // through. Each consumer then only has to be shown
    // to enter this path, rather than re-running the whole race matrix.

    /// A recording nested anchor authority whose acknowledgement the test
    /// releases explicitly. No sleep establishes any ordering here: the
    /// offer channel and the release gate are the synchronization.
    ///
    /// The gate is a **level-triggered** `watch` rather than a `Notify`, and
    /// the subscription is taken synchronously inside `offer` — before the
    /// test can observe the offer at all. An edge-triggered notification
    /// would be lost whenever the returned future had not been polled yet,
    /// which is a scheduling accident rather than a property of the gate
    /// under test.
    #[cfg(unix)]
    #[derive(Debug)]
    struct GatedAuthority {
        offers: tokio::sync::mpsc::UnboundedSender<(crate::identity::ProcessUnitId, i32)>,
        releases: tokio::sync::mpsc::UnboundedSender<(crate::identity::ProcessUnitId, i32)>,
        gate: tokio::sync::watch::Sender<bool>,
        accept: bool,
    }

    #[cfg(unix)]
    impl crate::nested_containment::NestedAnchorAuthority for GatedAuthority {
        fn offer(
            &self,
            unit: crate::identity::ProcessUnitId,
            pgid: i32,
        ) -> futures_util::future::BoxFuture<
            'static,
            Result<(), crate::nested_containment::AnchorError>,
        > {
            let mut gate = self.gate.subscribe();
            let _ = self.offers.send((unit, pgid));
            let accept = self.accept;
            Box::pin(async move {
                while !*gate.borrow_and_update() {
                    if gate.changed().await.is_err() {
                        return Err(crate::nested_containment::AnchorError::ParentLost);
                    }
                }
                if accept {
                    Ok(())
                } else {
                    Err(crate::nested_containment::AnchorError::ParentLost)
                }
            })
        }

        fn release(
            &self,
            unit: crate::identity::ProcessUnitId,
            pgid: i32,
        ) -> futures_util::future::BoxFuture<'static, ()> {
            let _ = self.releases.send((unit, pgid));
            Box::pin(std::future::ready(()))
        }
    }

    #[cfg(unix)]
    struct GatedHarness {
        control: RunnerTestControl,
        offers: tokio::sync::mpsc::UnboundedReceiver<(crate::identity::ProcessUnitId, i32)>,
        releases: tokio::sync::mpsc::UnboundedReceiver<(crate::identity::ProcessUnitId, i32)>,
        gate: tokio::sync::watch::Sender<bool>,
    }

    /// Scopes a recording nested anchor authority to exactly one invocation.
    #[cfg(unix)]
    fn gated_authority(accept: bool) -> GatedHarness {
        let (offers_tx, offers) = tokio::sync::mpsc::unbounded_channel();
        let (releases_tx, releases) = tokio::sync::mpsc::unbounded_channel();
        let (gate, _closed) = tokio::sync::watch::channel(false);
        let mut control = RunnerTestControl::new();
        control.nested_authority = Some(std::sync::Arc::new(GatedAuthority {
            offers: offers_tx,
            releases: releases_tx,
            gate: gate.clone(),
            accept,
        }));
        GatedHarness {
            control,
            offers,
            releases,
            gate,
        }
    }

    /// **The core #145 invariant.** A nested supervised unit may not cross
    /// its local `START` gate until the parent has acknowledged retention of
    /// that exact containment anchor.
    ///
    /// The proof is structural, not timed. The supervisor announces
    /// `AnchorReady` strictly before it spawns anything, and the runner now
    /// answers that with an offer instead of `START`. So at the instant the
    /// offer is observed, the command provably has not run — asserted by the
    /// absence of the marker it would create. Releasing the acknowledgement
    /// is the only thing that lets it run, and the marker then exists.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_nested_unit_cannot_start_before_the_parent_acknowledges_its_anchor() {
        let mut harness = gated_authority(true);
        let dir = tempfile::tempdir().expect("lab");
        let marker = dir.path().join("started");
        let runner = RunnerBackedProcessRunner;
        let cancellation = ProcessSignal::new();
        let control = harness.control.clone();
        let invocation = tokio::spawn({
            let marker = marker.clone();
            let cancellation = cancellation.clone();
            async move {
                runner
                    .run(
                        SupervisedCommandSpec {
                            command: format!("touch {}", marker.display()),
                            cwd: std::env::temp_dir(),
                            command_environment: vec![(
                                "PATH".to_owned(),
                                "/usr/local/bin:/usr/bin:/bin".to_owned(),
                            )],
                            timeout: Some(Duration::from_secs(30)),
                            cancellation,
                        },
                        Some(control),
                    )
                    .await
            }
        });

        let (unit, pgid) = tokio::time::timeout(Duration::from_secs(15), harness.offers.recv())
            .await
            .expect("the unit must offer its anchor")
            .expect("an offer");
        assert!(pgid > 0, "the offered anchor is a real process group");
        assert!(
            !marker.exists(),
            "the semantic command must not have started before the acknowledgement"
        );

        harness.gate.send_replace(true);
        let result = tokio::time::timeout(Duration::from_secs(30), invocation)
            .await
            .expect("the acknowledged unit must settle")
            .expect("the invocation task must not panic")
            .expect("a terminal result");
        assert_eq!(result.intent, ProcessOutcomeIntent::Completed);
        assert!(marker.exists(), "the acknowledged unit ran its command");

        // Release happens only against the unit's own proven physical
        // terminality, and it names exactly the unit that was offered.
        let (released, released_pgid) =
            tokio::time::timeout(Duration::from_secs(15), harness.releases.recv())
                .await
                .expect("the settled unit must release its anchor")
                .expect("a release");
        assert_eq!(released, unit);
        assert_eq!(released_pgid, pgid);
        assert!(
            harness.releases.try_recv().is_err(),
            "exactly one release is emitted for one unit"
        );
    }

    /// A parent that disappears while the offer is outstanding leaves no
    /// started nested command: the unit is settled instead.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_refused_anchor_never_starts_the_nested_command() {
        let mut harness = gated_authority(false);
        let dir = tempfile::tempdir().expect("lab");
        let marker = dir.path().join("started");
        let runner = RunnerBackedProcessRunner;
        let control = harness.control.clone();
        let invocation = tokio::spawn({
            let marker = marker.clone();
            async move {
                runner
                    .run(
                        SupervisedCommandSpec {
                            command: format!("touch {}", marker.display()),
                            cwd: std::env::temp_dir(),
                            command_environment: vec![(
                                "PATH".to_owned(),
                                "/usr/local/bin:/usr/bin:/bin".to_owned(),
                            )],
                            timeout: Some(Duration::from_secs(30)),
                            cancellation: ProcessSignal::new(),
                        },
                        Some(control),
                    )
                    .await
            }
        });

        tokio::time::timeout(Duration::from_secs(15), harness.offers.recv())
            .await
            .expect("the unit must offer its anchor")
            .expect("an offer");
        harness.gate.send_replace(true);

        let result = tokio::time::timeout(Duration::from_secs(30), invocation)
            .await
            .expect("the refused unit must settle")
            .expect("the invocation task must not panic")
            .expect("a terminal result");
        assert!(
            matches!(result.intent, ProcessOutcomeIntent::ProcessControlFailed(_)),
            "a unit that could not be anchored settles as a process-control failure: {:?}",
            result.intent
        );
        assert!(
            !marker.exists(),
            "a unit that never crossed its START gate never ran its command"
        );
        assert!(
            harness.releases.try_recv().is_err(),
            "a unit that was never acknowledged has no anchor to release"
        );
    }

    /// The offer and ownership watches select the two native orderings. No
    /// scheduling delay decides whether cancellation precedes START.
    #[cfg(unix)]
    #[allow(clippy::too_many_lines)] // One native cancellation/readiness ordering proof.
    async fn cancel_at_nested_readiness(acknowledge_first: bool) {
        use crate::bash_supervisor::diagnostics::{Entry, Event};

        let mut harness = gated_authority(true);
        let directory = tempfile::tempdir().expect("fixture directory");
        let marker = directory.path().join("started");
        let trace = directory.path().join("trace.jsonl");
        harness.control.diagnostics.trace = Some(trace.clone());
        let cancellation = ProcessSignal::new();
        let mut command = spec("touch started; sleep 30", cancellation.clone());
        command.cwd = directory.path().to_path_buf();
        let control = harness.control.clone();
        let invocation =
            tokio::spawn(
                async move { RunnerBackedProcessRunner.run(command, Some(control)).await },
            );
        let offered = tokio::time::timeout(Duration::from_secs(15), harness.offers.recv())
            .await
            .expect("the native anchor reaches its parent gate")
            .expect("anchor offer");
        assert!(!marker.exists(), "START has not been authorized");
        if acknowledge_first {
            harness.gate.send_replace(true);
            tokio::time::timeout(
                Duration::from_secs(15),
                harness.control.lifecycle.await_ownership_established(),
            )
            .await
            .expect("native ownership precedes cancellation");
        }
        cancellation.cancel();
        let result = tokio::time::timeout(Duration::from_secs(15), invocation)
            .await
            .expect("the cancelled native unit settles")
            .expect("invocation task")
            .expect("terminal result");
        assert_eq!(result.intent, ProcessOutcomeIntent::Cancelled);
        tokio::time::timeout(
            Duration::from_secs(15),
            harness.control.lifecycle.await_direct_child_reaped(),
        )
        .await
        .expect("the direct supervisor is reaped before the result");
        let evidence: Vec<Entry> = std::fs::read_to_string(trace)
            .expect("native trace")
            .lines()
            .map(|line| serde_json::from_str(line).expect("trace entry"))
            .collect();
        assert_eq!(
            evidence
                .iter()
                .filter(|entry| matches!(entry.event, Event::TerminateSent { sent: true }))
                .count(),
            1,
            "one cancellation gesture sends exactly one termination frame"
        );
        assert_eq!(
            evidence
                .iter()
                .filter(|entry| matches!(entry.event, Event::DirectChildReaped))
                .count(),
            1,
            "the runner owns the sole direct-child reap"
        );
        if acknowledge_first {
            assert_eq!(
                harness.releases.try_recv().expect("anchor released"),
                offered
            );
            assert_eq!(
                evidence
                    .iter()
                    .filter(|entry| matches!(entry.event, Event::TerminalObserved))
                    .count(),
                1,
                "owned cancellation consumes exactly one native terminal proof"
            );
            let signals = harness.control.recorded_signals();
            assert!(
                signals
                    .iter()
                    .any(|signal| signal.signal == "SIGTERM" && signal.emitted)
            );
            assert!(signals.iter().all(|signal| signal.pgid == offered.1));
        } else {
            assert!(
                !marker.exists(),
                "cancellation before START never executes the command"
            );
            assert_eq!(
                harness.control.recorded_signals(),
                [] as [crate::process_runner::RecordedSignal; 0]
            );
            // A late parent acknowledgement cannot replay START after settlement.
            harness.gate.send_replace(true);
        }
        assert!(
            harness.releases.try_recv().is_err(),
            "no duplicate or unowned release"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn incomplete_start_frames_fail_closed_and_physically_settle() {
        use crate::bash_supervisor::diagnostics::{Entry, Event};
        for bytes in 0..5 {
            let directory = tempfile::tempdir().unwrap();
            let marker = directory.path().join("business-started");
            let trace = directory.path().join("trace");
            let mut command = spec("touch business-started", ProcessSignal::new());
            command.cwd = directory.path().to_owned();
            let mut control = RunnerTestControl::new();
            control.start_write_limit = Some(bytes);
            control.diagnostics.trace = Some(trace.clone());
            let lifecycle = control.lifecycle.clone();
            let result = tokio::time::timeout(
                Duration::from_secs(15),
                RunnerBackedProcessRunner.run(command, Some(control)),
            )
            .await
            .expect("a failed START must retain physical settlement")
            .unwrap();
            assert!(matches!(
                result.intent,
                ProcessOutcomeIntent::ProcessControlFailed(_)
            ));
            tokio::time::timeout(
                Duration::from_secs(15),
                lifecycle.await_direct_child_reaped(),
            )
            .await
            .unwrap();
            assert!(
                !marker.exists(),
                "{bytes}-byte prefix never authorizes execution"
            );
            let entries: Vec<Entry> = std::fs::read_to_string(trace)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert!(
                !entries
                    .iter()
                    .any(|entry| matches!(entry.event, Event::ShellGroup { .. })),
                "a partial START never spawns business work"
            );
            assert!(
                !entries
                    .iter()
                    .any(|entry| matches!(entry.event, Event::TerminateReceived)),
                "no TERMINATE may be appended to a partial frame"
            );
            assert!(
                !entries
                    .iter()
                    .any(|entry| matches!(entry.event, Event::TerminateSent { .. })),
                "a partial START closes the writer instead of sending TERMINATE"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_before_parent_acknowledgement_never_starts_the_command() {
        cancel_at_nested_readiness(false).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn parent_acknowledgement_and_ownership_before_cancellation_settle_once() {
        cancel_at_nested_readiness(true).await;
    }

    /// The top-level runtime installs no authority, so the gate resolves
    /// immediately and the single-level lifecycle is unchanged.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_top_level_runtime_runs_units_without_any_anchor_handshake() {
        let dir = tempfile::tempdir().expect("lab");
        let marker = dir.path().join("started");
        let result = RunnerBackedProcessRunner
            .run(
                SupervisedCommandSpec {
                    command: format!("touch {}", marker.display()),
                    cwd: std::env::temp_dir(),
                    command_environment: vec![(
                        "PATH".to_owned(),
                        "/usr/local/bin:/usr/bin:/bin".to_owned(),
                    )],
                    timeout: Some(Duration::from_secs(30)),
                    cancellation: ProcessSignal::new(),
                },
                None,
            )
            .await
            .expect("a terminal result");
        assert_eq!(result.intent, ProcessOutcomeIntent::Completed);
        assert!(marker.exists());
    }

    /// The result waiter is not the physical process owner. Aborting the
    /// waiter after the ownership commit leaves the detached driver alive;
    /// explicit cancellation then drives the normal group terminal proof and
    /// direct supervisor-child reap.
    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_runner_waiter_does_not_abandon_owned_invocation() {
        let cancellation = ProcessSignal::new();
        let control = RunnerTestControl::new();
        let hook = control.lifecycle.clone();
        let runner = std::sync::Arc::new(RunnerBackedProcessRunner);
        let waiter_runner = runner.clone();
        let waiter_control = control.clone();
        let waiter_cancellation = cancellation.clone();
        let waiter = tokio::spawn(async move {
            waiter_runner
                .run(spec("sleep 30", waiter_cancellation), Some(waiter_control))
                .await
        });

        tokio::time::timeout(Duration::from_secs(15), hook.await_ownership_established())
            .await
            .expect("physical ownership must be established before the waiter is dropped");
        waiter.abort();
        assert!(
            waiter
                .await
                .expect_err("the waiter task must be aborted")
                .is_cancelled(),
            "only the result waiter is cancelled"
        );

        cancellation.cancel();
        await_lifecycle_settlement(&control).await;
    }

    /// Explicit cancellation remains an invocation lifecycle control when a
    /// live waiter is still observing the result.
    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_cancellation_still_settles_through_the_driver() {
        let cancellation = ProcessSignal::new();
        let control = RunnerTestControl::new();
        let hook = control.lifecycle.clone();
        let runner = std::sync::Arc::new(RunnerBackedProcessRunner);
        let waiter_runner = runner.clone();
        let waiter_control = control.clone();
        let waiter_cancellation = cancellation.clone();
        let waiter = tokio::spawn(async move {
            waiter_runner
                .run(spec("sleep 30", waiter_cancellation), Some(waiter_control))
                .await
        });

        tokio::time::timeout(Duration::from_secs(15), hook.await_ownership_established())
            .await
            .expect("physical ownership must be established before cancellation");
        cancellation.cancel();
        let result = tokio::time::timeout(Duration::from_secs(15), waiter)
            .await
            .expect("the cancelled invocation must settle")
            .expect("the waiter task must not panic")
            .expect("the runner must publish a terminal result");
        assert_eq!(result.intent, ProcessOutcomeIntent::Cancelled);
        await_lifecycle_settlement(&control).await;
    }

    /// A live waiter still receives the ordinary bounded captured result from
    /// the runner-owned driver.
    #[cfg(unix)]
    #[tokio::test]
    async fn live_runner_waiter_receives_the_terminal_captured_result() {
        let runner = RunnerBackedProcessRunner;
        let result = runner
            .run(
                SupervisedCommandSpec {
                    command: "printf runner-result".to_owned(),
                    cwd: std::env::temp_dir(),
                    command_environment: vec![(
                        "PATH".to_owned(),
                        "/usr/local/bin:/usr/bin:/bin".to_owned(),
                    )],
                    timeout: Some(Duration::from_secs(30)),
                    cancellation: ProcessSignal::new(),
                },
                None,
            )
            .await
            .expect("the completed result must be delivered to the waiter");
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(result.intent, ProcessOutcomeIntent::Completed);
        assert_eq!(result.stdout, b"runner-result");
        assert_eq!(result.stderr, [] as [u8; 0]);
    }

    #[cfg(unix)]
    mod cancellation_safe_frames {
        use super::super::{
            MSG_ALL_CHILDREN_REAPED, MSG_ANCHOR_READY, SupervisorEvent, SupervisorEventReader,
        };
        use crate::signal::ProcessSignal;
        use tokio::io::AsyncWriteExt;

        async fn resume_after_cancellation(split: usize) {
            let frame = [5, 0, 0, 0, MSG_ANCHOR_READY, 1, 0, 0, 0];
            let (mut writer, mut input) = tokio::io::duplex(64);
            let mut decoder = SupervisorEventReader::default();
            writer
                .write_all(&frame[..split])
                .await
                .expect("partial frame");
            {
                let reading = decoder.read(&mut input);
                tokio::pin!(reading);
                // This poll consumes exactly the available prefix and then
                // waits for the suffix. Cancellation drops that pending read.
                assert!(futures_util::poll!(reading.as_mut()).is_pending());
                let cancellation = ProcessSignal::new();
                cancellation.cancel();
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => {}
                    event = &mut reading => panic!("incomplete frame produced {event:?}"),
                }
            }
            writer
                .write_all(&frame[split..])
                .await
                .expect("remaining frame");
            writer
                .write_all(&[1, 0, 0, 0, MSG_ALL_CHILDREN_REAPED])
                .await
                .expect("successor terminal frame");
            writer.shutdown().await.expect("EOF");
            assert_eq!(
                decoder.read(&mut input).await,
                Ok(Some(SupervisorEvent::AnchorReady { pgid: 1 })),
                "cancelled read lost bytes at split {split}"
            );
            assert_eq!(
                decoder.read(&mut input).await,
                Ok(Some(SupervisorEvent::AllChildrenReaped))
            );
            assert_eq!(decoder.read(&mut input).await, Ok(None));
        }

        #[tokio::test]
        async fn partial_headers_survive_cancelled_reads() {
            for split in 1..4 {
                resume_after_cancellation(split).await;
            }
        }

        #[tokio::test]
        async fn partial_payloads_survive_cancelled_reads() {
            for split in 4..9 {
                resume_after_cancellation(split).await;
            }
        }

        #[tokio::test]
        async fn header_and_payload_eof_keep_their_existing_meanings() {
            let frame = [5, 0, 0, 0, MSG_ANCHOR_READY, 1, 0, 0, 0];
            for split in 0..frame.len() {
                let (mut writer, mut input) = tokio::io::duplex(64);
                writer
                    .write_all(&frame[..split])
                    .await
                    .expect("frame prefix");
                writer.shutdown().await.expect("EOF");
                let parsed = SupervisorEventReader::default().read(&mut input).await;
                if split < 4 {
                    assert_eq!(parsed, Ok(None));
                } else {
                    assert!(parsed.is_err_and(|error| error.contains("control frame")));
                }
            }
        }

        #[tokio::test]
        async fn empty_and_unknown_frames_remain_protocol_errors() {
            for frame in [vec![0, 0, 0, 0], vec![1, 0, 0, 0, 255]] {
                let mut input = frame.as_slice();
                assert!(
                    SupervisorEventReader::default()
                        .read(&mut input)
                        .await
                        .is_err()
                );
            }
        }
    }

    /// The strict, fail-closed `NoOwnership` payload grammar.
    ///
    /// `NoOwnership` is terminal evidence — rustX publishes physical
    /// settlement on it — so exactly two payload shapes are valid: an empty
    /// payload (no pre-anchor child was ever created) and a four-byte
    /// positive pid (that direct child was provably reaped). Every other
    /// shape is a protocol error and must never be downgraded to the
    /// vacuous `None` proof.
    #[cfg(unix)]
    mod strict_no_ownership {
        use tokio::io::AsyncWriteExt;

        use crate::process_runner::{MSG_NO_OWNERSHIP, SupervisorEvent, SupervisorEventReader};

        /// Parses one hand-written `MSG_NO_OWNERSHIP` frame with the given
        /// payload: `[u32 LE length][kind][payload]`.
        async fn parse(payload: &[u8]) -> Result<Option<SupervisorEvent>, String> {
            let (mut writer, mut reader) = tokio::net::UnixStream::pair().expect("socket pair");
            let length = u32::try_from(1 + payload.len()).expect("frame length fits u32");
            let mut frame = length.to_le_bytes().to_vec();
            frame.push(MSG_NO_OWNERSHIP);
            frame.extend_from_slice(payload);
            writer.write_all(&frame).await.expect("no-ownership frame");
            drop(writer);
            SupervisorEventReader::default().read(&mut reader).await
        }

        /// The M5 Bash contract: an empty payload is the vacuous proof that
        /// no pre-anchor child was ever created.
        #[tokio::test]
        async fn empty_payload_is_accepted_as_no_child_created() {
            assert_eq!(
                parse(&[]).await,
                Ok(Some(SupervisorEvent::NoOwnership { reaped_child: None }))
            );
        }

        /// A four-byte positive pid is the proof-carrying form.
        #[tokio::test]
        async fn positive_four_byte_pid_is_accepted_as_the_reaped_child() {
            assert_eq!(
                parse(&4321i32.to_le_bytes()).await,
                Ok(Some(SupervisorEvent::NoOwnership {
                    reaped_child: Some(4321)
                }))
            );
        }

        /// A truncated pid is a protocol error, never `None`: a short
        /// payload must not be read as "no child ever existed".
        #[tokio::test]
        async fn truncated_pid_payloads_are_rejected() {
            for length in 1..4usize {
                let payload = vec![1u8; length];
                let parsed = parse(&payload).await;
                assert!(
                    parsed.is_err(),
                    "a {length}-byte no-ownership payload must be a protocol error: {parsed:?}"
                );
            }
        }

        /// A payload longer than the four-byte pid is a protocol error: the
        /// grammar admits exactly length 0 and length 4.
        #[tokio::test]
        async fn overlong_payloads_are_rejected() {
            for length in 5..8usize {
                let payload = vec![1u8; length];
                let parsed = parse(&payload).await;
                assert!(
                    parsed.is_err(),
                    "a {length}-byte no-ownership payload must be a protocol error: {parsed:?}"
                );
            }
        }

        /// A four-byte payload whose pid is not positive is a protocol
        /// error: no pid was proven reaped, so no terminal evidence exists.
        #[tokio::test]
        async fn zero_and_negative_pids_are_rejected() {
            for pid in [0i32, -1, i32::MIN] {
                let parsed = parse(&pid.to_le_bytes()).await;
                assert!(
                    parsed.is_err(),
                    "the non-positive reaped pid {pid} must be a protocol error: {parsed:?}"
                );
            }
        }
    }

    #[cfg(unix)]
    mod sibling_contract {
        use std::path::Path;

        use crate::invocation::supervisor_binary;
        use crate::process_runner::{
            CapturedProcessResult, ProcessOutcomeIntent, RunnerBackedProcessRunner,
            SupervisedCommandSpec, SupervisedProcessRunner,
        };
        use crate::signal::ProcessSignal;

        const MODE_ENV: &str = "RUSTX_TEST_COMPANION_MODE";
        const WITNESS_ENV: &str = "RUSTX_TEST_COMPANION_WITNESS";

        fn stage_executable(source: &Path, target: &Path) {
            if std::fs::hard_link(source, target).is_err() {
                std::fs::copy(source, target).expect("copy executable");
            }
        }

        async fn run_probe(cwd: &Path) -> Result<CapturedProcessResult, String> {
            let spec = SupervisedCommandSpec {
                command: "printf sibling-ok".to_owned(),
                cwd: cwd.to_path_buf(),
                command_environment: Vec::new(),
                timeout: None,
                cancellation: ProcessSignal::default(),
            };
            RunnerBackedProcessRunner.run(spec, None).await
        }

        fn record_witness(value: &str) {
            let path = std::env::var_os(WITNESS_ENV).expect("witness path");
            std::fs::write(path, value).expect("write witness");
        }

        /// Proves `companion_binary` obeys one explicit executable-sibling
        /// contract without walking ancestors or falling back to older layouts.
        #[tokio::test]
        async fn relocated_executable_uses_only_sibling_supervisor() {
            match std::env::var(MODE_ENV).ok().as_deref() {
                Some("missing") => {
                    let current = std::env::current_exe().expect("relocated executable");
                    let expected = current
                        .parent()
                        .expect("relocated dir")
                        .join("bash-supervisor");
                    assert_eq!(supervisor_binary(), expected);
                    let work = tempfile::tempdir().expect("work");
                    let error = run_probe(work.path())
                        .await
                        .expect_err("missing sibling supervisor must fail closed");
                    let expected_text = expected.display().to_string();
                    assert!(
                        error.contains(&expected_text),
                        "expected missing sibling path {expected_text} in error: {error}"
                    );
                    record_witness("missing-ok");
                    return;
                }
                Some("staged") => {
                    let work = tempfile::tempdir().expect("work");
                    let result = run_probe(work.path())
                        .await
                        .expect("staged sibling supervisor must execute");
                    assert_eq!(result.intent, ProcessOutcomeIntent::Completed);
                    assert_eq!(result.exit_code, Some(0));
                    assert_eq!(result.stdout, b"sibling-ok");
                    record_witness("staged-ok");
                    return;
                }
                Some(other) => panic!("unexpected {MODE_ENV}: {other}"),
                None => {}
            }

            let prepared_supervisor = supervisor_binary();
            assert!(
                prepared_supervisor.is_file(),
                "native test preparation must stage `bash-supervisor` beside {} (missing {})",
                std::env::current_exe().expect("test executable").display(),
                prepared_supervisor.display()
            );

            let module_suffix = module_path!()
                .split_once("::")
                .map_or(module_path!(), |(_, rest)| rest);
            let test_filter =
                format!("{module_suffix}::relocated_executable_uses_only_sibling_supervisor");
            let current = std::env::current_exe().expect("test executable");
            let root = tempfile::tempdir().expect("relocated root");
            let witness_dir = tempfile::tempdir().expect("witness");

            // Place a decoy supervisor at an ancestor `<profile>/bash-supervisor`
            // while locating the relocated harness at `<profile>/build/rustx/hash/out/`.
            stage_executable(&prepared_supervisor, &root.path().join("bash-supervisor"));
            let out_dir = root.path().join("build/rustx/deadbeef/out");
            std::fs::create_dir_all(&out_dir).expect("nested out dir");
            let relocated_exe = out_dir.join("rustx-relocated");
            stage_executable(&current, &relocated_exe);

            let missing_witness = witness_dir.path().join("missing.witness");
            let missing_out = std::process::Command::new(&relocated_exe)
                .env(MODE_ENV, "missing")
                .env(WITNESS_ENV, &missing_witness)
                .args(["--exact", &test_filter, "--nocapture"])
                .output()
                .expect("spawn un-staged relocated runner");
            assert!(missing_out.status.success(), "{missing_out:?}");
            let missing_stdout = String::from_utf8_lossy(&missing_out.stdout);
            assert!(
                missing_stdout.contains("1 passed; 0 failed"),
                "expected missing child to run 1 test: {missing_stdout}"
            );
            assert_eq!(
                std::fs::read_to_string(&missing_witness).expect("missing witness"),
                "missing-ok"
            );

            // Now physically stage `bash-supervisor` beside the relocated test
            // harness and confirm execution succeeds under the same contract.
            stage_executable(&prepared_supervisor, &out_dir.join("bash-supervisor"));
            let staged_witness = witness_dir.path().join("staged.witness");
            let staged_out = std::process::Command::new(&relocated_exe)
                .env(MODE_ENV, "staged")
                .env(WITNESS_ENV, &staged_witness)
                .args(["--exact", &test_filter, "--nocapture"])
                .output()
                .expect("spawn staged relocated runner");
            assert!(staged_out.status.success(), "{staged_out:?}");
            let staged_stdout = String::from_utf8_lossy(&staged_out.stdout);
            assert!(
                staged_stdout.contains("1 passed; 0 failed"),
                "expected staged child to run 1 test: {staged_stdout}"
            );
            assert_eq!(
                std::fs::read_to_string(&staged_witness).expect("staged witness"),
                "staged-ok"
            );
        }
    }
}

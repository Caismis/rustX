//! The rustX-side driver of one long-lived interactive process (MCP stdio
//! servers).
//!
//! The driver is the physical settlement owner of the interactive
//! supervisor unit:
//!
//! - the runtime process-supervision prerequisite is established before the
//!   supervisor unit spawns: Linux enables child-subreaper adoption, while
//!   macOS uses the direct process-group lifecycle and has no equivalent
//!   orphan-adoption primitive;
//! - once the supervisor spawn succeeds, the runtime-owned driver task
//!   immediately owns physical settlement; a later handshake/control setup
//!   error (accept failure, connection loss) transfers into an explicit
//!   containment/reap path instead of stranding a raw child;
//! - the runtime->outer startup gate (`MSG_OWNER_ATTACHED`) is written only
//!   after the outer control connection was accepted and retained, so a
//!   failed accept can only ever find a gated outer that owns nothing;
//! - the direct supervisor child is reaped before physical settlement is
//!   published;
//! - the unit's terminal event is the outer supervisor's authoritative
//!   `AllChildrenReaped` report; Linux control-channel loss before it
//!   escalates to shared adopted-anchor containment, while macOS reports
//!   terminality as unproven if the lost outer leaves no waitable anchor;
//! - `AnchorReady` is the commit point of the unit's identity. Before it,
//!   the outer may already have spawned a pre-anchor inner whose identity
//!   rustX never received, so once the startup gate has opened, bare
//!   `UnitLifecycle::PreOwnership` plus control EOF/error is **not** a
//!   terminal proof: it settles as
//!   `UnitSettlement::TerminalityUnproven`. Only an explicit
//!   proof-carrying `NoOwnership` — which the outer emits only after it
//!   proved its direct pre-anchor child gone and reaped — settles a
//!   pre-anchor unit physically;
//! - physical settlement is published **only** with proven terminality:
//!   the authoritative terminal event plus the direct-child reap, an
//!   emergency containment that returned
//!   [`EmergencyContainment::TerminalProven`], a proof-carrying
//!   `NoOwnership`, or a unit that provably never passed the startup gate.
//!   An unavailable emergency anchor, a containment failure, a
//!   containment-task failure, or an unproven pre-anchor state is reported
//!   as `UnitSettlement::TerminalityUnproven` and is never a successful
//!   physical settlement;
//! - stderr is drained until EOF; only a bounded preview is retained, and
//!   reading never stops merely because the preview limit was reached;
//! - dropping the business-facing handle requests shutdown but never
//!   abandons the physical process owner.

#![deny(unsafe_code)]
#![warn(clippy::all, clippy::pedantic)]

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use tokio::io::AsyncReadExt;

use crate::interactive_supervisor::{RUSTX_CONTROL_ENV, SERVER_SPAWN_FAILURE};
use crate::process_runner::{MAX_PROCESS_OUTPUT_BYTES, SupervisorEvent, SupervisorEventReader};
use crate::supervised_unit::{EmergencyContainment, emergency_contain_group};
use crate::supervised_unit::{MSG_START, send_owner_attached, send_terminal_ack, send_terminate};

/// The published physical settlement of one interactive supervisor unit.
///
/// The two states are not interchangeable: only [`Self::PhysicallySettled`]
/// claims that the owned process tree is provably terminal. Process-control
/// failures are a separate axis and are reported inside the unproven
/// reason, never as a successful settlement.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum UnitSettlement {
    /// The owned process tree is provably terminal and the direct
    /// supervisor child was reaped: the authoritative `AllChildrenReaped`
    /// event was received, emergency containment returned
    /// [`EmergencyContainment::TerminalProven`], a proof-carrying
    /// `NoOwnership` was received, or the unit provably never passed the
    /// runtime->outer startup gate (no part of the hierarchy could exist).
    PhysicallySettled,
    /// The owned process tree's terminal state could not be proven. This is
    /// never a successful physical settlement: the group may still exist.
    TerminalityUnproven(String),
}

/// The rustX-side ownership state of one interactive supervisor unit
/// (mirrors the M5 `ProcessLifecycle`).
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitLifecycle {
    /// No owned process tree can exist yet, and no unit anchor identity is
    /// known to rustX. A pre-anchor inner supervisor may nevertheless exist
    /// inside the outer's direct-child ownership.
    PreOwnership,
    /// The unit anchor was announced; the owned child may not be spawned
    /// yet, but the anchor identity is retained by the supervisor unit.
    OwnershipPossible { pgid: i32 },
    /// The owned server was spawned inside the fixed-membership group.
    Owned { pgid: i32 },
    /// The owned process tree is provably terminal.
    Terminal,
}

/// The settlement publication cell shared by the driver and the handle.
#[cfg(unix)]
struct SettlementCell {
    state: Mutex<Option<UnitSettlement>>,
    spawn_failed: std::sync::atomic::AtomicBool,
    notify: tokio::sync::Notify,
}

#[cfg(unix)]
impl SettlementCell {
    fn new() -> Self {
        Self {
            state: Mutex::new(None),
            spawn_failed: std::sync::atomic::AtomicBool::new(false),
            notify: tokio::sync::Notify::new(),
        }
    }

    /// Publishes the one settlement of the unit; later calls are ignored.
    fn publish(&self, settlement: UnitSettlement) {
        let mut state = self.state.lock().expect("interactive settlement lock");
        if state.is_none() {
            *state = Some(settlement);
        }
        drop(state);
        self.notify.notify_waiters();
    }

    fn observed(&self) -> Option<UnitSettlement> {
        self.state
            .lock()
            .expect("interactive settlement lock")
            .clone()
    }
}

/// The test-only control seams of one interactive supervisor unit.
///
/// In non-test builds this type is a fieldless shell (mirroring
/// `RunnerTestControl`), so no production behavior is affected. The seams
/// exist so in-crate regressions can force an unavailable emergency anchor
/// and a runtime-facing accept failure, and can observe the supervisor
/// events the driver actually received — without an operating system
/// mocking framework.
#[cfg(unix)]
#[derive(Clone)]
struct InteractiveTestControl {
    #[cfg(test)]
    outer_fail: Option<String>,
    #[cfg(test)]
    fail_signal: Option<String>,
    #[cfg(test)]
    anchor_pid_file: Option<String>,
    #[cfg(test)]
    inner_exit_before_connect: Option<String>,
    #[cfg(test)]
    fail_setsid: Option<String>,
    #[cfg(test)]
    inner_stall_before_anchor: Option<String>,
    #[cfg(test)]
    fail_pre_anchor_reap: bool,
    /// Enables the supervisors' passive stderr lifecycle trace.
    #[cfg(test)]
    trace: bool,
    /// Forces the emergency containment of a lost unit to report
    /// [`EmergencyContainment::AnchorUnavailable`].
    #[cfg(test)]
    pub(crate) force_emergency_anchor_unavailable: Arc<std::sync::atomic::AtomicBool>,
    /// Forces the runtime-facing `accept()` to fail while the outer
    /// supervisor is still alive and gated.
    #[cfg(test)]
    pub(crate) force_accept_failure: Arc<std::sync::atomic::AtomicBool>,
    /// The supervisor events the driver observed, in arrival order.
    #[cfg(test)]
    pub(crate) observed_events: Arc<Mutex<Vec<String>>>,
    /// Scopes a nested containment authority to exactly this unit
    /// (Issue #145); see the equivalent seam on `RunnerTestControl`.
    #[cfg(test)]
    pub(crate) nested_authority: Option<Arc<dyn crate::nested_containment::NestedAnchorAuthority>>,
}

#[cfg(unix)]
impl InteractiveTestControl {
    /// A control bundle without injected failures.
    #[cfg(test)]
    fn new() -> Self {
        Self {
            outer_fail: None,
            fail_signal: None,
            anchor_pid_file: None,
            inner_exit_before_connect: None,
            fail_setsid: None,
            inner_stall_before_anchor: None,
            fail_pre_anchor_reap: false,
            trace: false,
            force_emergency_anchor_unavailable: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            force_accept_failure: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            observed_events: Arc::new(Mutex::new(Vec::new())),
            nested_authority: None,
        }
    }

    /// A control bundle without injected failures (non-test build: a
    /// fieldless shell).
    #[cfg(not(test))]
    fn new() -> Self {
        Self {}
    }

    #[cfg(test)]
    fn configure_supervisor(&self, supervisor: &mut tokio::process::Command) {
        if let Some(value) = &self.outer_fail {
            supervisor.env(crate::interactive_supervisor::OUTER_FAIL_ENV, value);
        }
        if let Some(value) = &self.fail_signal {
            supervisor.env(crate::interactive_supervisor::FAIL_SIGNAL_ENV, value);
        }
        if let Some(value) = &self.anchor_pid_file {
            supervisor.env(crate::interactive_supervisor::ANCHOR_PID_FILE_ENV, value);
        }
        if let Some(value) = &self.inner_exit_before_connect {
            supervisor.env(
                crate::interactive_supervisor::INNER_EXIT_BEFORE_CONNECT_ENV,
                value,
            );
        }
        if let Some(value) = &self.fail_setsid {
            supervisor.env(crate::interactive_supervisor::FAIL_SETSID_ENV, value);
        }
        if let Some(value) = &self.inner_stall_before_anchor {
            supervisor.env(
                crate::interactive_supervisor::INNER_STALL_BEFORE_ANCHOR_ENV,
                value,
            );
        }
        if self.fail_pre_anchor_reap {
            supervisor.env(crate::interactive_supervisor::FAIL_PRE_ANCHOR_REAP_ENV, "1");
        }
        if self.trace {
            supervisor.env(crate::interactive_supervisor::TRACE_ENV, "1");
        }
    }

    /// The observed supervisor events, in arrival order.
    #[cfg(test)]
    pub(crate) fn observed_events(&self) -> Vec<String> {
        self.observed_events
            .lock()
            .expect("interactive event lock")
            .clone()
    }
}

/// Records one observed supervisor event for the in-crate regressions.
#[cfg(all(unix, test))]
fn record_event(control: &InteractiveTestControl, event: &str) {
    control
        .observed_events
        .lock()
        .expect("interactive event lock")
        .push(event.to_owned());
}

#[cfg(all(unix, not(test)))]
fn record_event(_control: &InteractiveTestControl, _event: &str) {}

/// Records one observed `NoOwnership` event together with the pid the
/// supervisor proved reaped, so a regression can verify that the
/// proof-carrying frame really followed the direct-child reap.
#[cfg(all(unix, test))]
fn record_no_ownership(control: &InteractiveTestControl, reaped_child: Option<i32>) {
    record_event(control, "no_ownership");
    if let Some(pid) = reaped_child {
        record_event(control, &format!("no_ownership_reaped:{pid}"));
    }
}

#[cfg(all(unix, not(test)))]
fn record_no_ownership(_control: &InteractiveTestControl, _reaped_child: Option<i32>) {}

/// The explicit command description of one long-lived interactive server.
/// Unlike the supervised-command spec, the business stdin/stdout pair
/// belongs to the child protocol; supervisor control uses a private Unix
/// socket.
#[cfg(unix)]
#[derive(Clone)]
pub struct InteractiveProcessSpec {
    /// The executable to run inside the owned process group.
    pub program: PathBuf,
    /// Explicit program arguments.
    pub args: Vec<String>,
    /// Explicit working directory.
    pub cwd: PathBuf,
    /// Explicit environment, never inherited.
    pub environment: Vec<(String, String)>,
}

#[cfg(unix)]
impl std::fmt::Debug for InteractiveProcessSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Values may contain resolved credentials at this physical boundary.
        // Borrow and sort only keys; debugging never copies or renders values.
        let mut environment_keys: Vec<&str> = self
            .environment
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        environment_keys.sort_unstable();
        formatter
            .debug_struct("InteractiveProcessSpec")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("environment_keys", &environment_keys)
            .finish()
    }
}

/// A rustX-owned interactive process handle.
///
/// The returned protocol streams are business-facing handles. The detached
/// driver owns the supervisor child and the control connection, so dropping
/// the streams cannot abandon the process hierarchy. `Drop` requests orderly
/// shutdown; the driver waits for the supervisor's terminal event and then
/// reaps its direct child.
#[cfg(unix)]
pub struct SupervisedInteractiveProcess {
    pub stdin: Option<tokio::process::ChildStdin>,
    pub stdout: Option<tokio::process::ChildStdout>,
    /// The bounded stderr preview; the drain task reads until EOF regardless
    /// of the preview bound.
    stderr_preview: Arc<Mutex<Vec<u8>>>,
    stderr_complete: tokio::sync::watch::Receiver<Option<bool>>,
    settlement: Arc<SettlementCell>,
    shutdown: Option<tokio::sync::mpsc::Sender<()>>,
    /// Test-only: the pid of the direct supervisor child (observability for
    /// the direct-reap regression).
    #[cfg(any(test, feature = "test-support"))]
    supervisor_child_pid: Option<u32>,
}

#[cfg(unix)]
/// Drains child stderr until EOF while retaining a bounded preview buffer.
fn spawn_stderr_drain(
    stderr: Option<tokio::process::ChildStderr>,
) -> (
    Arc<Mutex<Vec<u8>>>,
    tokio::sync::watch::Receiver<Option<bool>>,
) {
    let stderr_capture = Arc::new(Mutex::new(Vec::new()));
    let (stderr_done, stderr_complete) = tokio::sync::watch::channel(None);
    if let Some(mut stderr_pipe) = stderr {
        let capture = stderr_capture.clone();
        // The stderr drain reads until EOF — the preview bound only
        // limits what is retained, never how long the pipe is drained,
        // so a server that keeps writing stderr can never die on a full
        // pipe while it continues operating. The bounded preview is
        // published incrementally so it is observable before EOF.
        tokio::spawn(async move {
            let mut bytes = Vec::new();
            let mut buffer = [0u8; 8192];
            let mut complete = false;
            let mut truncated = false;
            loop {
                match stderr_pipe.read(&mut buffer).await {
                    Ok(0) => {
                        complete = true;
                        break;
                    }
                    Err(_) => break,
                    Ok(count) => {
                        let remaining = MAX_PROCESS_OUTPUT_BYTES.saturating_sub(bytes.len());
                        truncated |= count > remaining;
                        bytes.extend_from_slice(&buffer[..count.min(remaining)]);
                        capture
                            .lock()
                            .expect("interactive stderr lock")
                            .clone_from(&bytes);
                    }
                }
            }
            *capture.lock().expect("interactive stderr lock") = bytes;
            let _ = stderr_done.send(Some(complete && !truncated));
        });
    } else {
        let _ = stderr_done.send(Some(true));
    }
    (stderr_capture, stderr_complete)
}

#[cfg(unix)]
impl SupervisedInteractiveProcess {
    /// Starts one interactive process under the dedicated long-lived owner.
    ///
    /// # Errors
    ///
    /// Returns an error if the supervision prerequisite or gated supervisor
    /// cannot be established.
    ///
    /// # Panics
    ///
    /// Requires a Tokio runtime with process and I/O support.
    pub fn spawn(spec: InteractiveProcessSpec) -> Result<Self, String> {
        Self::spawn_cancellable(spec, crate::signal::ProcessSignal::new())
    }

    /// Shares the owning operation's cancellation boundary with physical START.
    ///
    /// # Errors
    ///
    /// Returns a refusal when admission is cancelled or the gated supervisor
    /// cannot be established.
    ///
    /// # Panics
    ///
    /// Requires a Tokio runtime with process and I/O support.
    pub fn spawn_cancellable(
        spec: InteractiveProcessSpec,
        signal: crate::signal::ProcessSignal,
    ) -> Result<Self, String> {
        Self::spawn_with_control(spec, InteractiveTestControl::new(), signal)
    }

    fn spawn_with_control(
        spec: InteractiveProcessSpec,
        test_control: InteractiveTestControl,
        signal: crate::signal::ProcessSignal,
    ) -> Result<Self, String> {
        use std::os::unix::fs::PermissionsExt as _;

        // The runtime child-subreaper capability is a pre-ownership
        // prerequisite: the catastrophic fallback authority must exist
        // before the supervisor unit spawns (mirrors the short-lived
        // supervised-command runner).
        crate::process_supervision::ensure_child_subreaper()?;

        let InteractiveProcessSpec {
            program,
            args,
            cwd,
            environment,
        } = spec;
        let control_directory = tempfile::Builder::new()
            .prefix("rx-i")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .map_err(|error| {
                format!("cannot create private interactive control directory: {error}")
            })?;
        let socket_path = control_directory.path().join("s");
        let listener = tokio::net::UnixListener::bind(&socket_path)
            .map_err(|error| format!("cannot bind interactive control socket: {error}"))?;
        let supervisor_path = crate::invocation::interactive_supervisor_binary();
        let mut supervisor = tokio::process::Command::new(&supervisor_path);
        supervisor.arg("outer").arg(&program).args(&args);
        supervisor
            .current_dir(&cwd)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let environment_snapshot =
            crate::supervised_unit::snapshot_command_environment(&environment)?;
        supervisor.env(
            crate::supervised_unit::COMMAND_ENVIRONMENT_FILE_ENV,
            environment_snapshot.path(),
        );
        #[cfg(test)]
        test_control.configure_supervisor(&mut supervisor);
        supervisor.env(RUSTX_CONTROL_ENV, &socket_path);
        let mut child = signal
            .with_active(|| supervisor.spawn())
            .ok_or_else(|| "interactive admission was cancelled".to_owned())?
            .map_err(|error| {
                format!(
                    "cannot spawn interactive supervisor at {}: {error}",
                    supervisor_path.display()
                )
            })?;
        drop(supervisor);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let (stderr_capture, stderr_complete) = spawn_stderr_drain(child.stderr.take());
        let (shutdown_tx, shutdown_rx) = tokio::sync::mpsc::channel(1);
        let settlement = Arc::new(SettlementCell::new());
        #[cfg(any(test, feature = "test-support"))]
        let supervisor_child_pid = child.id().expect("the spawned supervisor child has a pid");
        // The runtime-owned driver is the physical settlement owner from
        // the moment the spawn succeeded. Dropping the JoinHandle detaches
        // it; the driver completes the terminal exchange and reaps the
        // direct supervisor child regardless of the business handles.
        std::mem::drop(tokio::spawn(futures_util::FutureExt::map(
            drive_interactive_unit(
                child,
                listener,
                socket_path,
                shutdown_rx,
                settlement.clone(),
                test_control,
                signal,
            ),
            move |()| {
                drop(environment_snapshot);
                drop(control_directory);
            },
        )));
        Ok(Self {
            stdin,
            stdout,
            stderr_preview: stderr_capture,
            stderr_complete,
            settlement,
            shutdown: Some(shutdown_tx),
            #[cfg(any(test, feature = "test-support"))]
            supervisor_child_pid: Some(supervisor_child_pid),
        })
    }

    /// The bounded, lossily-decoded stderr preview observed so far.
    ///
    /// The drain task reads the pipe until EOF regardless of this bound, so
    /// reading this never affects the server's ability to keep writing.
    fn stderr_preview(&self) -> String {
        let bytes = self.stderr_preview.lock().expect("interactive stderr lock");
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }

    /// Only an already-observed EOF without clipping is safe for credential
    /// diagnostics. Optional evidence never waits for a remaining pipe holder
    /// after the supervised unit's physical outcome is known.
    ///
    /// # Panics
    ///
    /// Panics if the internal stderr preview mutex is poisoned.
    #[must_use]
    pub fn complete_stderr_preview(&self) -> Option<String> {
        (*self.stderr_complete.borrow()).filter(|complete| *complete)?;
        Some(self.stderr_preview())
    }

    /// Returns complete, unmodified UTF-8 after stderr reaches EOF. The
    /// caller supplies an absolute cutoff for optional diagnostics.
    ///
    /// # Panics
    /// Panics if the internal stderr preview mutex is poisoned.
    pub async fn complete_stderr_by(&self, cutoff: tokio::time::Instant) -> Option<String> {
        let mut completion = self.stderr_complete.clone();
        let complete = tokio::time::timeout_at(cutoff, completion.wait_for(Option::is_some))
            .await
            .ok()?
            .ok()?
            .as_ref()
            .copied()?;
        if !complete {
            return None;
        }
        String::from_utf8(
            self.stderr_preview
                .lock()
                .expect("interactive stderr lock")
                .clone(),
        )
        .ok()
    }

    /// Observes the direct child of this owner for process fixtures.
    #[doc(hidden)]
    #[cfg(feature = "test-support")]
    #[must_use]
    pub const fn supervisor_child_pid(&self) -> Option<u32> {
        self.supervisor_child_pid
    }

    /// Whether the inner supervisor reported an executable launch failure.
    /// Read this after the unit has settled.
    #[must_use]
    pub fn spawn_failed(&self) -> bool {
        self.settlement
            .spawn_failed
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Requests orderly server retirement without using the business stdin.
    pub fn request_shutdown(&self) {
        if let Some(shutdown) = &self.shutdown {
            let _ = shutdown.try_send(());
        }
    }

    /// Waits until the detached supervisor driver published the unit's one
    /// settlement.
    ///
    /// `Ok(())` is the physical settlement: the owned process tree is
    /// provably terminal and the direct supervisor child was reaped. An
    /// unproven terminal state — an unavailable emergency anchor, a
    /// containment failure, a containment-task failure, or a failed
    /// direct-child reap — is returned as an explicit error and is never
    /// represented as a successful physical settlement.
    ///
    /// # Errors
    ///
    /// Returns the reason the owned process tree could not be proven
    /// terminal.
    ///
    /// # Panics
    ///
    /// Panics if the internal settlement mutex is poisoned.
    pub async fn wait_for_settlement(&self) -> Result<(), String> {
        let settlement = loop {
            let notified = self.settlement.notify.notified();
            if let Some(settlement) = self.settlement.observed() {
                break settlement;
            }
            notified.await;
        };
        match settlement {
            UnitSettlement::PhysicallySettled => Ok(()),
            UnitSettlement::TerminalityUnproven(reason) => Err(reason),
        }
    }
}

#[cfg(unix)]
impl Drop for SupervisedInteractiveProcess {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.try_send(());
        }
    }
}

/// The detached driver of one interactive supervisor unit: the single
/// physical settlement owner of the supervisor child.
#[cfg(unix)]
async fn drive_interactive_unit(
    mut child: tokio::process::Child,
    listener: tokio::net::UnixListener,
    socket_path: PathBuf,
    mut shutdown_rx: tokio::sync::mpsc::Receiver<()>,
    settlement: Arc<SettlementCell>,
    test_control: InteractiveTestControl,
    signal: crate::signal::ProcessSignal,
) {
    let outcome = run_interactive_unit(
        &mut child,
        listener,
        &socket_path,
        &mut shutdown_rx,
        &test_control,
        &signal,
        &settlement,
    )
    .await;
    let _ = std::fs::remove_file(&socket_path);
    #[cfg(test)]
    if matches!(outcome, UnitSettlement::TerminalityUnproven(..)) {
        record_event(&test_control, "terminality_unproven_publication");
    }
    record_event(&test_control, "settlement_publication");
    settlement.publish(outcome);
}

/// The runtime-facing startup outcome of one supervisor unit.
#[cfg(unix)]
enum StartupOutcome {
    /// The outer control connection was accepted, retained, and gated open.
    Attached(tokio::net::UnixStream),
    /// Startup ended before any owned process tree could exist; the unit's
    /// settlement is already decided.
    Concluded(UnitSettlement),
}

/// The three distinguishable runtime-facing accept results.
#[cfg(unix)]
enum AcceptOutcome {
    /// `accept()` succeeded.
    Accepted(tokio::net::UnixStream),
    /// The outer child exited and was reaped by the same wait.
    OuterExitedAndReaped,
    /// The outer child exited but could not be reaped.
    ReapFailed(String),
    /// `accept()` failed while the outer supervisor may still exist. The
    /// child was **not** reaped by this outcome.
    AcceptFailed(String),
}

/// Establishes the runtime-facing control connection and opens the
/// runtime->outer startup gate.
///
/// The three post-spawn outcomes are strictly distinguished: a successful
/// accept, a reaped outer exit, and an accept error that leaves the outer
/// possibly alive. Only the second one may claim the child was reaped; the
/// third transfers into the explicit containment/reap path below.
#[cfg(unix)]
async fn establish_outer_control(
    child: &mut tokio::process::Child,
    listener: tokio::net::UnixListener,
    test_control: &InteractiveTestControl,
) -> StartupOutcome {
    #[cfg(test)]
    let forced_accept_failure = test_control
        .force_accept_failure
        .load(std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(test))]
    let forced_accept_failure = false;
    let outcome = if forced_accept_failure {
        // The injected seam models an accept error with a live, gated outer:
        // the listener is never polled, so the outer stays at its startup
        // gate and owns nothing.
        AcceptOutcome::AcceptFailed("injected interactive control accept failure".to_owned())
    } else {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((control, _)) => AcceptOutcome::Accepted(control),
                Err(error) => AcceptOutcome::AcceptFailed(format!(
                    "cannot accept the interactive control connection: {error}"
                )),
            },
            status = child.wait() => match status {
                Ok(_) => AcceptOutcome::OuterExitedAndReaped,
                Err(error) => AcceptOutcome::ReapFailed(format!(
                    "cannot reap the interactive supervisor that exited before connecting: {error}"
                )),
            },
        }
    };
    match outcome {
        AcceptOutcome::Accepted(mut control) => {
            // The startup gate is opened only now: the outer control
            // connection is accepted and retained by this driver.
            if let Err(error) = send_owner_attached(&mut control).await {
                return StartupOutcome::Concluded(contain_gated_outer(child, &error).await);
            }
            record_event(test_control, "owner_attached");
            StartupOutcome::Attached(control)
        }
        AcceptOutcome::OuterExitedAndReaped => {
            // The outer exited before connecting, so it never received the
            // startup gate and never created any part of the hierarchy; the
            // same wait reaped it. This is a proven pre-ownership
            // settlement.
            record_event(test_control, "outer_exited_before_connecting");
            StartupOutcome::Concluded(UnitSettlement::PhysicallySettled)
        }
        AcceptOutcome::ReapFailed(message) => {
            StartupOutcome::Concluded(UnitSettlement::TerminalityUnproven(message))
        }
        AcceptOutcome::AcceptFailed(message) => {
            record_event(test_control, "accept_failed");
            StartupOutcome::Concluded(contain_gated_outer(child, &message).await)
        }
    }
}

/// The explicit containment/reap path of a still-gated outer supervisor.
///
/// The runtime->outer startup gate is written only after a successful
/// accept, so a gated outer provably has not spawned the inner and no
/// server-owned process tree can exist. Terminating and reaping the direct
/// child is therefore the complete physical ownership of the unit: nothing
/// is claimed reaped that was not.
#[cfg(unix)]
async fn contain_gated_outer(child: &mut tokio::process::Child, cause: &str) -> UnitSettlement {
    // A start_kill error only means the child is already terminal; the
    // reap below is the authority.
    let _ = child.start_kill();
    match child.wait().await {
        Ok(_) => UnitSettlement::PhysicallySettled,
        Err(error) => UnitSettlement::TerminalityUnproven(format!(
            "{cause}; the gated interactive supervisor could not be reaped: {error}"
        )),
    }
}

/// A complete START frame and cancellation exclude one another under
/// the same gate. Readiness polling cannot consume the grant.
async fn guarded_start(
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    signal: &crate::signal::ProcessSignal,
) -> Result<(), String> {
    let frame = [1, 0, 0, 0, MSG_START];
    loop {
        let ready = tokio::select! {
            biased;
            () = signal.cancelled() => false,
            ready = writer.writable() => {
                ready.map_err(|error| format!("interactive START readiness: {error}"))?;
                true
            }
        };
        let sent = ready
            .then(|| signal.with_active(|| writer.try_write(&frame)))
            .flatten();
        match sent {
            None => {
                let _ = send_terminate(writer).await;
                return Ok(());
            }
            Some(Ok(size)) if size == frame.len() => return Ok(()),
            Some(Err(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            _ => return Err("incomplete interactive START frame".into()),
        }
    }
}

/// Runs one interactive supervisor unit to its single settlement.
#[cfg(unix)]
#[allow(clippy::too_many_lines)] // one coherent accept/relay/contain/reap pipeline
async fn run_interactive_unit(
    child: &mut tokio::process::Child,
    listener: tokio::net::UnixListener,
    socket_path: &PathBuf,
    shutdown_rx: &mut tokio::sync::mpsc::Receiver<()>,
    test_control: &InteractiveTestControl,
    signal: &crate::signal::ProcessSignal,
    settlement: &SettlementCell,
) -> UnitSettlement {
    let control = match establish_outer_control(child, listener, test_control).await {
        StartupOutcome::Attached(control) => control,
        StartupOutcome::Concluded(settlement) => return settlement,
    };
    let _ = std::fs::remove_file(socket_path);
    let (mut control_read, mut control_write) = control.into_split();
    let mut event_reader = SupervisorEventReader::default();
    let mut lifecycle = UnitLifecycle::PreOwnership;
    let mut started = false;
    let mut control_failure: Option<String> = None;
    // The nested containment gate of this unit (Issue #145). In the
    // top-level runtime it resolves immediately; inside a subagent child it
    // holds START closed until the top-level parent has acknowledged
    // retention of this exact anchor. MCP stdio therefore uses exactly the
    // same generic mechanism as Bash and Managed Python.
    let mut anchor_gate = crate::nested_containment::AnchorGate::Idle;
    loop {
        tokio::select! {
            biased;
            command = shutdown_rx.recv(), if lifecycle != UnitLifecycle::Terminal => {
                if command.is_some() {
                    let _ = send_terminate(&mut control_write).await;
                }
                // A dropped sender is not a shutdown request: the business
                // handle requests shutdown explicitly.
            }
            anchored = anchor_gate.settle_offer(), if anchor_gate.is_pending() => {
                started = true;
                match anchored {
                    Ok(()) => {
                        if let Err(error) = guarded_start(&mut control_write, signal).await {
                            control_failure.get_or_insert(error);
                            break;
                        }
                    }
                    Err(error) => {
                        // The server was never started: the unit is asked to
                        // terminate and its ordinary settlement proves the
                        // empty unit terminal.
                        if control_failure.is_none() {
                            control_failure = Some(error.to_string());
                        }
                        let _ = send_terminate(&mut control_write).await;
                    }
                }
            }
            event = event_reader.read(&mut control_read) => match event {
                Ok(Some(SupervisorEvent::AnchorReady { pgid })) => {
                    record_event(test_control, "anchor_ready");
                    if pgid > 0 && lifecycle == UnitLifecycle::PreOwnership {
                        lifecycle = UnitLifecycle::OwnershipPossible { pgid };
                    } else if control_failure.is_none() {
                        control_failure =
                            Some("invalid interactive ownership anchor transition".to_owned());
                    }
                    if !started && pgid > 0 {
                        // START waits for the nested containment gate; see
                        // the arm below.
                        #[cfg(test)]
                        let authority = test_control.nested_authority.clone();
                        #[cfg(not(test))]
                        let authority: Option<
                            Arc<dyn crate::nested_containment::NestedAnchorAuthority>,
                        > = None;
                        anchor_gate.offer_with(pgid, authority);
                    } else if !started {
                        started = true;
                        let _ = send_terminate(&mut control_write).await;
                    }
                }
                Ok(Some(SupervisorEvent::OwnershipEstablished)) => {
                    record_event(test_control, "ownership_established");
                    if let UnitLifecycle::OwnershipPossible { pgid } = lifecycle {
                        lifecycle = UnitLifecycle::Owned { pgid };
                    }
                }
                Ok(Some(SupervisorEvent::NoOwnership { reaped_child })) => {
                    record_no_ownership(test_control, reaped_child);
                    // Pre-anchor: the outer emits `NoOwnership` only after
                    // it has proven that every pre-anchor child it created
                    // is gone and reaped (or that none was ever created), so
                    // this frame is proof-carrying — no owned process tree
                    // exists and none can ever be created (M5 parity).
                    //
                    // Post-anchor it is inner-local information only (the
                    // outer suppresses it; this arm is defense in depth):
                    // an anchored unit's terminality is the outer's
                    // group-scoped `AllChildrenReaped` proof, so it must
                    // never make the lifecycle terminal earlier.
                    if lifecycle == UnitLifecycle::PreOwnership {
                        lifecycle = UnitLifecycle::Terminal;
                    }
                }
                Ok(Some(
                    SupervisorEvent::SignalAttempt { .. } | SupervisorEvent::ShellExited { .. },
                )) => {}
                Ok(Some(SupervisorEvent::ProcessControlFailure { message })) => {
                    record_event(test_control, "process_control_failure");
                    if message.starts_with(SERVER_SPAWN_FAILURE) {
                        settlement.spawn_failed.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    // Test evidence from the actual failure frame, never lifecycle state.
                    #[cfg(test)]
                    if message == "injected setsid failure after the inner control connection" {
                        record_event(test_control, "injected_setsid_failure_received");
                    }
                    #[cfg(test)]
                    if message.contains("injected pre-anchor reap failure") {
                        record_event(test_control, "injected_reap_failure_received");
                    }
                    if control_failure.is_none() {
                        control_failure = Some(message);
                    }
                }
                Ok(Some(SupervisorEvent::AllChildrenReaped)) => {
                    // The authoritative terminal event of the unit. The
                    // direct supervisor child is still reaped below before
                    // physical settlement is published.
                    record_event(test_control, "all_children_reaped");
                    lifecycle = UnitLifecycle::Terminal;
                    let () = send_terminal_ack(&mut control_write).await;
                    break;
                }
                Ok(None) => {
                    // Control EOF before the terminal event: the supervisor
                    // unit is lost. The owned group may still be live; the
                    // shared adopted-anchor emergency containment decides.
                    record_event(test_control, "control_eof");
                    if lifecycle != UnitLifecycle::Terminal && control_failure.is_none() {
                        control_failure =
                            Some("the interactive supervisor exited unexpectedly".to_owned());
                    }
                    break;
                }
                Err(error) => {
                    record_event(test_control, "control_error");
                    if control_failure.is_none() {
                        control_failure = Some(error);
                    }
                    break;
                }
            },
        }
    }
    drop(control_read);
    drop(control_write);
    // The direct supervisor child is reaped before physical settlement is
    // published, on every path.
    record_event(test_control, "direct_child_wait");
    if let Err(error) = child.wait().await {
        return UnitSettlement::TerminalityUnproven(unproven_reason(
            &format!("cannot reap the direct interactive supervisor child: {error}"),
            control_failure.as_deref(),
        ));
    }
    record_event(test_control, "direct_child_reaped");
    // Release the parent's retained anchor only against this unit's own
    // proven physical terminality; an unproven settlement deliberately
    // keeps the parent's retention alive.
    let settlement = match lifecycle {
        // The owned tree is provably terminal: the authoritative terminal
        // event, or an explicit proof-carrying `NoOwnership`.
        UnitLifecycle::Terminal => UnitSettlement::PhysicallySettled,
        // The startup gate already opened, so the outer may have spawned an
        // inner whose identity rustX never received: there is no anchor to
        // contain and no proof that the pre-anchor child is gone. Bare
        // pre-ownership plus control EOF/error is therefore never a
        // terminal proof. (A unit that never got past the startup gate
        // settles physically, but does so before this loop: an outer that
        // exited before rustX attached it, and a gated outer explicitly
        // killed and reaped after an accept failure, both prove that no
        // inner could ever have been created.)
        UnitLifecycle::PreOwnership => UnitSettlement::TerminalityUnproven(unproven_reason(
            "the interactive supervisor's control channel was lost after the startup gate \
             opened and before the unit anchor was announced: a pre-anchor inner supervisor \
             whose identity rustX never received may exist, so no terminal state can be proven",
            control_failure.as_deref(),
        )),
        UnitLifecycle::OwnershipPossible { pgid } | UnitLifecycle::Owned { pgid } => {
            emergency_settlement(pgid, control_failure.as_deref(), test_control).await
        }
    };
    if matches!(settlement, UnitSettlement::PhysicallySettled) {
        anchor_gate.release().await;
    } else {
        // Keep the anchor retained in the parent: this process could not
        // prove the unit terminal, so the parent's catastrophic containment
        // authority for that exact group must survive.
        anchor_gate.retain_unproven();
    }
    settlement
}

/// The catastrophic fallback settlement of a unit whose supervisor was lost
/// while an owned process tree could exist.
///
/// Only [`EmergencyContainment::TerminalProven`] settles the unit. An
/// unavailable anchor, a containment failure, and a containment-task
/// failure are process-control outcomes without a terminal proof, so they
/// are published as [`UnitSettlement::TerminalityUnproven`].
#[cfg(unix)]
async fn emergency_settlement(
    pgid: i32,
    control_failure: Option<&str>,
    test_control: &InteractiveTestControl,
) -> UnitSettlement {
    #[cfg(test)]
    let anchor_unavailable = test_control
        .force_emergency_anchor_unavailable
        .load(std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(test))]
    let anchor_unavailable = false;
    let contained = tokio::task::spawn_blocking(move || {
        if anchor_unavailable {
            return Ok(EmergencyContainment::AnchorUnavailable);
        }
        emergency_contain_group(pgid)
    })
    .await;
    match contained {
        Ok(Ok(EmergencyContainment::TerminalProven)) => {
            record_event(test_control, "emergency_terminal_proven");
            UnitSettlement::PhysicallySettled
        }
        Ok(Ok(EmergencyContainment::AnchorUnavailable)) => {
            // Anchor loss is never itself a terminal proof: the owned group
            // may still exist, so no physical settlement may be published.
            record_event(test_control, "emergency_anchor_unavailable");
            UnitSettlement::TerminalityUnproven(unproven_reason(
                "the emergency containment anchor is unavailable: the owned unit group's \
                 terminal state cannot be proven",
                control_failure,
            ))
        }
        Ok(Err(error)) => {
            record_event(test_control, "emergency_failed");
            UnitSettlement::TerminalityUnproven(unproven_reason(
                &format!("emergency containment failed: {error}"),
                control_failure,
            ))
        }
        Err(error) => {
            record_event(test_control, "emergency_task_failed");
            UnitSettlement::TerminalityUnproven(unproven_reason(
                &format!("the emergency containment task failed: {error}"),
                control_failure,
            ))
        }
    }
}

/// Composes the unproven-terminality reason, keeping the process-control
/// failure a separate, explicitly labelled fact.
#[cfg(unix)]
fn unproven_reason(reason: &str, control_failure: Option<&str>) -> String {
    control_failure.map_or_else(
        || reason.to_owned(),
        |failure| format!("{reason} (after the process-control failure: {failure})"),
    )
}

#[cfg(all(test, unix))]
mod interactive_tests {
    //! Deterministic regressions of the interactive supervisor unit's
    //! M5-equivalent physical ownership. Process tests run the real supervisor
    //! binary through [`SupervisedInteractiveProcess::spawn`] and uses
    //! marker/pid files with strict deadlock guards — never timing-based
    //! correctness assertions.

    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::{InteractiveProcessSpec, InteractiveTestControl, SupervisedInteractiveProcess};
    use crate::process_runner::MAX_PROCESS_OUTPUT_BYTES;
    use std::sync::Arc;

    const DEADLINE: Duration = Duration::from_secs(20);

    #[test]
    fn cfg233_interactive_process_spec_debug_redacts_environment_values() {
        const SENTINEL: &str = "CFG233_INTERACTIVE_PROCESS_SECRET_SENTINEL";
        let mut spec = InteractiveProcessSpec {
            program: PathBuf::from("/fixture/mcp-server"),
            args: vec!["--stdio".into()],
            cwd: PathBuf::from("/fixture/workspace"),
            environment: vec![
                ("SOURCE_TOKEN".into(), SENTINEL.into()),
                ("PATH".into(), "ordinary_environment_value".into()),
            ],
        };
        for debug in [format!("{spec:?}"), format!("{spec:#?}")] {
            assert!(!debug.contains(SENTINEL));
            assert!(!debug.contains("ordinary_environment_value"));
            for visible in [
                "/fixture/mcp-server",
                "--stdio",
                "/fixture/workspace",
                "SOURCE_TOKEN",
                "PATH",
            ] {
                assert!(debug.contains(visible));
            }
        }
        let debug = format!("{spec:?}");
        assert!(debug.contains("environment_keys: [\"PATH\", \"SOURCE_TOKEN\"]"));
        assert_eq!(
            spec.environment[0].1, SENTINEL,
            "debug does not alter physical delivery"
        );
        spec.environment.reverse();
        assert_eq!(format!("{spec:?}"), debug, "key order is deterministic");
    }

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("fixture dir");
            Self { dir }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn spawn(&self, script: &str) -> Result<SupervisedInteractiveProcess, String> {
            self.spawn_with_control(script, InteractiveTestControl::new())
        }

        /// Spawns the real supervisor unit with typed fixture controls.
        /// Controls are never selected by environment-variable name here, so
        /// no platform-gated constant can turn into a catch-all match arm.
        fn spawn_with_control(
            &self,
            script: &str,
            control: InteractiveTestControl,
        ) -> Result<SupervisedInteractiveProcess, String> {
            let environment = vec![("PATH".to_owned(), "/usr/local/bin:/usr/bin:/bin".to_owned())];
            let spec = InteractiveProcessSpec {
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".to_owned(), script.to_owned()],
                cwd: self.dir.path().to_path_buf(),
                environment,
            };
            SupervisedInteractiveProcess::spawn_with_control(
                spec,
                control,
                crate::signal::ProcessSignal::new(),
            )
        }
    }

    /// A recording nested anchor authority whose acknowledgement the test
    /// releases explicitly (Issue #145).
    ///
    /// The gate is a **level-triggered** `watch` subscribed synchronously
    /// inside `offer`, before the test can observe the offer; an
    /// edge-triggered notification would be lost whenever the returned
    /// future had not been polled yet.
    #[derive(Debug)]
    struct GatedAuthority {
        offers: tokio::sync::mpsc::UnboundedSender<(crate::identity::ProcessUnitId, i32)>,
        releases: tokio::sync::mpsc::UnboundedSender<(crate::identity::ProcessUnitId, i32)>,
        gate: tokio::sync::watch::Sender<bool>,
    }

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
            Box::pin(async move {
                while !*gate.borrow_and_update() {
                    if gate.changed().await.is_err() {
                        return Err(crate::nested_containment::AnchorError::ParentLost);
                    }
                }
                Ok(())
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

    #[tokio::test]
    async fn cancellation_at_the_retained_anchor_prevents_interactive_start() {
        let fixture = Fixture::new();
        let marker = fixture.path("started");
        let (offers_tx, mut offers) = tokio::sync::mpsc::unbounded_channel();
        let (releases_tx, mut releases) = tokio::sync::mpsc::unbounded_channel();
        let (gate, _) = tokio::sync::watch::channel(false);
        let mut control = InteractiveTestControl::new();
        control.nested_authority = Some(Arc::new(GatedAuthority {
            offers: offers_tx,
            releases: releases_tx,
            gate: gate.clone(),
        }));
        let signal = crate::signal::ProcessSignal::new();
        let process = SupervisedInteractiveProcess::spawn_with_control(
            InteractiveProcessSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("echo started > '{}'", marker.display()),
                ],
                cwd: marker.parent().unwrap().to_path_buf(),
                environment: Vec::new(),
            },
            control,
            signal.clone(),
        )
        .expect("spawn");
        let anchor = tokio::time::timeout(DEADLINE, offers.recv())
            .await
            .unwrap()
            .unwrap();
        signal.cancel();
        gate.send_replace(true);
        tokio::time::timeout(DEADLINE, process.wait_for_settlement())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(releases.try_recv().unwrap(), anchor);
        assert!(!marker.exists());
    }

    /// The MCP stdio path is a **supervised interactive unit**, and #145
    /// routes it through exactly the same generic nested containment gate as
    /// the short-lived command runner: the long-lived server may not start
    /// before the parent acknowledges its anchor, and the anchor is released
    /// only against the unit's proven physical terminality.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_interactive_unit_uses_the_same_nested_anchor_gate() {
        let fixture = Fixture::new();
        let marker = fixture.path("started");
        let (offers_tx, mut offers) = tokio::sync::mpsc::unbounded_channel();
        let (releases_tx, mut releases) = tokio::sync::mpsc::unbounded_channel();
        let (gate, _closed) = tokio::sync::watch::channel(false);
        let mut control = InteractiveTestControl::new();
        control.nested_authority = Some(Arc::new(GatedAuthority {
            offers: offers_tx,
            releases: releases_tx,
            gate: gate.clone(),
        }));
        let script = format!("echo started > {}; exec sleep 30", marker.display());
        let process = fixture.spawn_with_control(&script, control).expect("spawn");

        let (unit, pgid) = tokio::time::timeout(DEADLINE, offers.recv())
            .await
            .expect("the interactive unit must offer its anchor")
            .expect("an offer");
        assert!(pgid > 0);
        assert!(
            !marker.exists(),
            "the supervised server must not start before the acknowledgement"
        );

        gate.send_replace(true);
        // The server now starts; its own marker is the proof.
        let deadline = Instant::now() + DEADLINE;
        while !marker.exists() {
            assert!(
                Instant::now() < deadline,
                "the acknowledged unit must start"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        process.request_shutdown();
        tokio::time::timeout(DEADLINE, process.wait_for_settlement())
            .await
            .expect("the unit must settle")
            .expect("the unit settles physically");
        let (released_unit, released_pgid) = tokio::time::timeout(DEADLINE, releases.recv())
            .await
            .expect("the settled unit must release its anchor")
            .expect("a release");
        assert_eq!(released_unit, unit);
        assert_eq!(released_pgid, pgid);
    }

    fn wait_for_file(path: &Path, description: &str) {
        let deadline = Instant::now() + DEADLINE;
        while !path.exists() {
            assert!(
                Instant::now() < deadline,
                "{description} never appeared: {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn read_pid(path: &Path) -> i32 {
        wait_for_file(path, "pid file");
        std::fs::read_to_string(path)
            .expect("pid file")
            .trim()
            .parse()
            .expect("pid")
    }

    /// The live process-group id of `pid` (field 5 of `/proc/<pid>/stat`,
    /// counted after the parenthesized command name).
    #[cfg(target_os = "linux")]
    fn proc_pgid(pid: i32) -> Option<i32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let close = stat.rfind(')')?;
        // After ") ": state, ppid, pgrp, ...
        stat[close + 2..].split_whitespace().nth(2)?.parse().ok()
    }

    /// The kernel state letter of `pid`, or `None` once no process-table
    /// entry remains (the pid was reaped; a zombie still has one).
    #[cfg(target_os = "linux")]
    fn proc_state(pid: i32) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let close = stat.rfind(')')?;
        stat[close + 2..].chars().next()
    }

    /// macOS has no `/proc`: its absence must never read as "reaped", so the
    /// process table is queried through `ps`, which still lists zombies.
    #[cfg(target_os = "macos")]
    fn proc_state(pid: i32) -> Option<char> {
        let output = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .expect("ps queries the process table");
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .chars()
            .next()
    }

    fn wait_for_reaped(pid: i32, description: &str) {
        let deadline = Instant::now() + DEADLINE;
        while proc_state(pid).is_some() {
            assert!(
                Instant::now() < deadline,
                "{description} (pid {pid}) was never reaped"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    async fn settle(process: &mut SupervisedInteractiveProcess) {
        process.request_shutdown();
        tokio::time::timeout(DEADLINE, process.wait_for_settlement())
            .await
            .expect("the unit must settle")
            .expect("the unit must publish proven physical settlement");
    }

    /// Waits until the driver published its settlement and returns it.
    async fn published_settlement(
        process: &SupervisedInteractiveProcess,
        description: &str,
    ) -> Result<(), String> {
        tokio::time::timeout(DEADLINE, process.wait_for_settlement())
            .await
            .unwrap_or_else(|_| panic!("{description}"))
    }

    /// Passive timeout evidence: a `ps` row (state, wait channel, process
    /// group) for the outer supervisor and each of its direct children and,
    /// on macOS, one `sample` call graph of each. It reads process tables
    /// and stacks only; it never waits for, signals, or reaps a unit process.
    fn process_snapshot(outer_pid: u32, scratch: &Path) -> String {
        let table = match std::process::Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,pgid=,stat=,wchan=,command="])
            .output()
        {
            Ok(output) => String::from_utf8_lossy(&output.stdout).into_owned(),
            Err(error) => return format!("ps unavailable: {error}"),
        };
        let mut snapshot = String::from("pid ppid pgid stat wchan command\n");
        let mut pids = Vec::new();
        for row in table.lines() {
            let mut fields = row.split_whitespace().map(str::parse::<u32>);
            if let (Some(Ok(pid)), Some(Ok(ppid))) = (fields.next(), fields.next())
                && (pid == outer_pid || ppid == outer_pid)
            {
                pids.push(pid);
                snapshot.push_str(row.trim());
                snapshot.push('\n');
            }
        }
        #[cfg(target_os = "macos")]
        for pid in pids {
            let report = scratch.join(format!("sample-{pid}.txt"));
            let sampled = std::process::Command::new("sample")
                .arg(pid.to_string())
                .arg("1")
                .arg("-file")
                .arg(&report)
                .output();
            let graph = std::fs::read_to_string(&report).map_or_else(
                |error| format!("no sample report ({sampled:?}): {error}"),
                |text| {
                    text.lines()
                        .skip_while(|line| !line.starts_with("Call graph:"))
                        .take(80)
                        .collect::<Vec<_>>()
                        .join("\n")
                },
            );
            let _ =
                std::fmt::Write::write_fmt(&mut snapshot, format_args!("sample {pid}:\n{graph}\n"));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (pids, scratch);
        snapshot
    }

    /// The escape regressions issue their syscall from `python3` on the
    /// fixed supervised PATH. A missing interpreter fails the regression: it
    /// is a prerequisite of the Linux platform these tests run on, never a
    /// reason to report the containment boundary as passed.
    #[cfg(target_os = "linux")]
    fn require_python() {
        assert!(
            ["/usr/local/bin/python3", "/usr/bin/python3", "/bin/python3"]
                .iter()
                .any(|path| Path::new(path).is_file()),
            "python3 on the fixed supervised PATH is required by the Linux escape regressions"
        );
    }

    #[tokio::test]
    async fn command_environment_cannot_configure_interactive_supervisor() {
        use std::fmt::Write;
        use tokio::io::AsyncReadExt;
        let fixture = Fixture::new();
        let keys = [
            "RUSTX_INTERACTIVE_CONTROL",
            "RUSTX_INTERACTIVE_INNER_CONTROL",
            "RUSTX_TEST_INTERACTIVE_OUTER_FAIL",
            "RUSTX_TEST_INTERACTIVE_FAIL_SERVER_SPAWN",
            "RUSTX_TEST_INTERACTIVE_FAIL_SIGNAL",
            "RUSTX_TEST_INTERACTIVE_FAIL_SIGTERM",
            "RUSTX_INTERACTIVE_ANCHOR_PID_FILE",
            "RUSTX_TEST_INTERACTIVE_INNER_EXIT_BEFORE_CONNECT",
            "RUSTX_TEST_INTERACTIVE_FAIL_SETSID",
            "RUSTX_TEST_INTERACTIVE_INNER_STALL_BEFORE_ANCHOR",
            "RUSTX_TEST_INTERACTIVE_FAIL_PREANCHOR_REAP",
            "RUSTX_TEST_INTERACTIVE_TRACE",
            "RUSTX_COMMAND_ENVIRONMENT_FILE",
            "RUSTX_PHYSICAL_CONTINUATION",
        ];
        let environment = keys
            .iter()
            .map(|key| ((*key).to_owned(), "user-value".to_owned()))
            .collect();
        let mut script = String::new();
        for key in keys {
            write!(script, "test \"${key}\" = user-value || exit 9; ").unwrap();
        }
        script.push_str("printf isolated");
        let mut process = SupervisedInteractiveProcess::spawn(InteractiveProcessSpec {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), script],
            cwd: fixture.dir.path().to_path_buf(),
            environment,
        })
        .unwrap();
        let mut output = String::new();
        process
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut output)
            .await
            .unwrap();
        published_settlement(&process, "isolated server must settle")
            .await
            .unwrap();
        assert_eq!(output, "isolated");
        assert!(!fixture.path("user-value").exists());
    }

    /// Normal server shutdown: `request_shutdown` runs the TERM sequence and
    /// the whole unit settles.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn normal_server_shutdown_settles_the_unit() {
        let fixture = Fixture::new();
        let marker = fixture.path("started");
        let script = format!("echo started > {}; sleep 30", marker.display());
        let mut process = fixture.spawn(&script).expect("spawn");
        wait_for_file(&marker, "server start marker");
        settle(&mut process).await;
        let mut stderr = process.stderr_complete.clone();
        assert_eq!(
            *tokio::time::timeout(DEADLINE, stderr.wait_for(Option::is_some))
                .await
                .unwrap()
                .unwrap(),
            Some(true)
        );
        assert_eq!(process.complete_stderr_preview(), Some(String::new()));
    }

    /// A server child that outlives its server parent stays owned: the unit
    /// does not settle while the in-group descendant lives, and shutdown
    /// terminates it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn server_child_outliving_server_parent_is_contained() {
        let fixture = Fixture::new();
        let marker = fixture.path("started");
        let child_pid_file = fixture.path("child.pid");
        let script = format!(
            "sleep 30 & echo $! > {}; echo started > {}; sleep 5",
            child_pid_file.display(),
            marker.display()
        );
        let mut process = fixture.spawn(&script).expect("spawn");
        wait_for_file(&marker, "server start marker");
        let child_pid = read_pid(&child_pid_file);
        settle(&mut process).await;
        wait_for_reaped(child_pid, "outliving server child");
    }

    /// Runs one in-server escape attempt and returns the three deterministic
    /// observations: the server really reached the syscall, the syscall was
    /// rejected with `EPERM`, and the post-escape marker was never written.
    ///
    /// The `reached` marker is what makes this non-vacuous: an absent escape
    /// marker only proves containment if the attempt actually executed.
    #[cfg(target_os = "linux")]
    async fn assert_escape_is_denied(call: &str) {
        let fixture = Fixture::new();
        let reached = fixture.path("reached");
        let denied = fixture.path("denied");
        let escaped = fixture.path("escaped");
        // The server records that it reached the syscall, then classifies the
        // outcome: exact errno.EPERM (EPERM from the inherited fixed-membership
        // seccomp filter) versus a successful escape.
        let program = format!(
            "import errno, os\n\
             open({reached:?}, 'w').close()\n\
             try:\n\
             \x20   os.{call}\n\
             except OSError as error:\n\
             \x20   if error.errno != errno.EPERM:\n\
             \x20       raise\n\
             \x20   open({denied:?}, 'w').close()\n\
             else:\n\
             \x20   open({escaped:?}, 'w').close()\n",
            reached = reached.display().to_string(),
            denied = denied.display().to_string(),
            escaped = escaped.display().to_string(),
        );
        let script = format!("python3 -c {}", shell_single_quote(&program));
        let process = fixture.spawn(&script).expect("spawn");
        // The reached marker precedes the syscall. Requesting shutdown there
        // races with classification and can kill a correctly contained child.
        // Natural process settlement is the barrier after the result is written.
        tokio::time::timeout(DEADLINE, process.wait_for_settlement())
            .await
            .expect("escape classifier exits")
            .expect("classifier settles");
        assert!(reached.exists(), "escape attempt must actually execute");
        assert!(
            denied.exists(),
            "{call} must be rejected with EPERM by the inherited membership filter"
        );
        assert!(
            !escaped.exists(),
            "{call} must never succeed: nothing may leave the owned group"
        );
    }

    /// Quotes one argument for `/bin/sh -c` as a single-quoted word.
    #[cfg(target_os = "linux")]
    fn shell_single_quote(value: &str) -> String {
        format!("'{}'", value.replace('\'', "'\\''"))
    }

    /// A `setsid` escape attempt fails deterministically with EPERM (the
    /// shared fixed-membership restriction): the attempt provably runs, the
    /// syscall is denied, and nothing leaves the owned group.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn setsid_escape_attempt_fails_deterministically() {
        require_python();
        assert_escape_is_denied("setsid()").await;
    }

    /// A `setpgid` escape attempt fails deterministically with EPERM.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn setpgid_escape_attempt_fails_deterministically() {
        require_python();
        assert_escape_is_denied("setpgid(0, 0)").await;
    }

    /// A TERM-resistant server is killed by the grace-period KILL, and the
    /// unit settles only after the owned group is terminal.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn term_resistant_server_is_killed_after_the_grace_period() {
        let fixture = Fixture::new();
        let marker = fixture.path("started");
        let server_pid_file = fixture.path("server.pid");
        let script = format!(
            "trap '' TERM; echo $$ > {}; echo started > {}; sleep 30",
            server_pid_file.display(),
            marker.display()
        );
        let mut process = fixture.spawn(&script).expect("spawn");
        wait_for_file(&marker, "server start marker");
        let server_pid = read_pid(&server_pid_file);
        settle(&mut process).await;
        wait_for_reaped(server_pid, "TERM-resistant server after KILL");
    }

    /// Inner/supervisor control failure: the inner is killed while the
    /// server lives. The outer observes the abnormal anchor exit, issues
    /// the fallback containment while the anchor is retained, and the unit
    /// settles with the owned group terminal.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn inner_supervisor_loss_is_contained_by_the_outer() {
        let fixture = Fixture::new();
        let marker = fixture.path("started");
        let anchor_pid_file = fixture.path("anchor.pid");
        let server_pid_file = fixture.path("server.pid");
        let script = format!(
            "echo $$ > {}; echo started > {}; sleep 30",
            server_pid_file.display(),
            marker.display()
        );
        let mut control = InteractiveTestControl::new();
        control.anchor_pid_file = Some(anchor_pid_file.display().to_string());
        let process = fixture.spawn_with_control(&script, control).expect("spawn");
        wait_for_file(&marker, "server start marker");
        let server_pid = read_pid(&server_pid_file);
        let inner_pid = read_pid(&anchor_pid_file);
        // Kill the inner supervisor: the outer's dedicated anchor
        // observation sees the abnormal exit and performs the fallback
        // containment of the owned group.
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(inner_pid),
            nix::sys::signal::Signal::SIGKILL,
        )
        .expect("kill the inner supervisor");
        published_settlement(&process, "the outer must contain and settle the unit")
            .await
            .expect("the contained unit must publish proven physical settlement");
        wait_for_reaped(server_pid, "server after inner-supervisor loss");
    }

    /// Dropping the business-facing handle requests shutdown and never
    /// abandons the physical process owner: the unit settles and the server
    /// is terminated.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_the_business_handle_requests_shutdown_and_settles() {
        let fixture = Fixture::new();
        let marker = fixture.path("started");
        let server_pid_file = fixture.path("server.pid");
        let script = format!(
            "echo $$ > {}; echo started > {}; sleep 30",
            server_pid_file.display(),
            marker.display()
        );
        let process = fixture.spawn(&script).expect("spawn");
        wait_for_file(&marker, "server start marker");
        let server_pid = read_pid(&server_pid_file);
        drop(process);
        wait_for_reaped(server_pid, "server after business-handle drop");
    }

    /// A post-spawn handshake failure (the outer dies before connecting)
    /// settles the unit instead of stranding a raw child.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn post_spawn_handshake_failure_settles_without_stranding() {
        let fixture = Fixture::new();
        let mut control = InteractiveTestControl::new();
        control.outer_fail = Some("1".to_owned());
        let process = fixture
            .spawn_with_control("sleep 30", control)
            .expect("spawn");
        published_settlement(&process, "the driver must settle a handshake-failed unit")
            .await
            .expect("a gated outer that exited owns nothing: settlement is proven");
    }

    /// The direct supervisor child is reaped before physical settlement is
    /// published.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn direct_supervisor_child_is_reaped_before_settlement() {
        let fixture = Fixture::new();
        let marker = fixture.path("started");
        let script = format!("echo started > {}; sleep 30", marker.display());
        let mut process = fixture.spawn(&script).expect("spawn");
        wait_for_file(&marker, "server start marker");
        let supervisor_pid = i32::try_from(
            process
                .supervisor_child_pid
                .expect("test-only supervisor pid"),
        )
        .expect("pid fits i32");
        settle(&mut process).await;
        wait_for_reaped(supervisor_pid, "direct supervisor child");
    }

    /// stderr is drained until EOF even far beyond the bounded preview, so a
    /// server that floods stderr keeps operating; the retained preview stays
    /// bounded.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stderr_is_drained_beyond_the_bounded_preview() {
        let fixture = Fixture::new();
        let marker = fixture.path("operating");
        let script = format!(
            "i=0; while [ $i -lt 4096 ]; do echo 'stderr flood line number {{{{i}}}} {}' >&2; i=$((i+1)); done; echo operating > {}; sleep 30",
            "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            marker.display()
        );
        let mut process = fixture.spawn(&script).expect("spawn");
        // The marker appears only if the stderr pipe keeps being drained
        // past the 64 KiB preview bound; a drain that stopped at the bound
        // would block the server on a full pipe forever.
        tokio::time::timeout(DEADLINE, async {
            while !marker.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the server continues after stderr exceeds the preview and pipe capacity");
        let preview_len = process.stderr_preview().len();
        assert!(
            preview_len <= MAX_PROCESS_OUTPUT_BYTES,
            "the retained stderr preview must stay bounded"
        );
        settle(&mut process).await;
        let mut stderr = process.stderr_complete.clone();
        assert_eq!(
            *tokio::time::timeout(DEADLINE, stderr.wait_for(Option::is_some))
                .await
                .unwrap()
                .unwrap(),
            Some(false)
        );
        assert!(process.complete_stderr_preview().is_none());
    }

    /// An injected signaling failure escalates to containment: the unit
    /// still settles with the owned group terminal.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn injected_signal_failure_escalates_to_containment() {
        let fixture = Fixture::new();
        let marker = fixture.path("started");
        let server_pid_file = fixture.path("server.pid");
        let script = format!(
            "echo $$ > {}; echo started > {}; sleep 30",
            server_pid_file.display(),
            marker.display()
        );
        let mut control = InteractiveTestControl::new();
        control.fail_signal = Some("1".to_owned());
        let mut process = fixture.spawn_with_control(&script, control).expect("spawn");
        wait_for_file(&marker, "server start marker");
        let server_pid = read_pid(&server_pid_file);
        settle(&mut process).await;
        wait_for_reaped(server_pid, "server after injected signal failure");
    }

    /// An unavailable emergency anchor is never successful physical
    /// settlement.
    ///
    /// The outer supervisor is killed while the owned group is provably
    /// executing, so the driver escalates to the shared adopted-anchor
    /// emergency containment; the injected seam makes that containment
    /// report `AnchorUnavailable`. The driver must publish an explicit
    /// unproven-terminality settlement — never `PhysicallySettled` — and no
    /// process-group signal may be issued against the unproven numeric id.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unavailable_emergency_anchor_never_publishes_physical_settlement() {
        let fixture = Fixture::new();
        let marker = fixture.path("started");
        let anchor_pid_file = fixture.path("anchor.pid");
        let server_pid_file = fixture.path("server.pid");
        // `exec` replaces the shell, so the owned group holds exactly the
        // inner supervisor and one server process with known pids.
        let script = format!(
            "echo $$ > {}; echo started > {}; exec sleep 30",
            server_pid_file.display(),
            marker.display()
        );
        let mut control = InteractiveTestControl::new();
        control
            .force_emergency_anchor_unavailable
            .store(true, std::sync::atomic::Ordering::SeqCst);
        control.anchor_pid_file = Some(anchor_pid_file.display().to_string());
        let process = fixture
            .spawn_with_control(&script, control.clone())
            .expect("spawn");
        wait_for_file(&marker, "server start marker");
        let server_pid = read_pid(&server_pid_file);
        let inner_pid = read_pid(&anchor_pid_file);
        let outer_pid = i32::try_from(
            process
                .supervisor_child_pid
                .expect("test-only supervisor pid"),
        )
        .expect("pid fits i32");
        // Catastrophic supervisor loss with a live owned group: the driver
        // reaps the lost outer and escalates to emergency containment.
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(outer_pid),
            nix::sys::signal::Signal::SIGKILL,
        )
        .expect("kill the outer supervisor");
        let settlement = published_settlement(
            &process,
            "the driver must publish an explicit settlement, never hang",
        )
        .await;
        let reason =
            settlement.expect_err("an unavailable emergency anchor is never a physical settlement");
        assert!(
            reason.contains("anchor is unavailable"),
            "the settlement must name the unproven terminal state: {reason}"
        );
        let events = control.observed_events();
        assert!(
            events
                .iter()
                .any(|event| event == "emergency_anchor_unavailable"),
            "the containment outcome must be the unavailable anchor: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| event == "emergency_terminal_proven"),
            "no terminal proof may be recorded: {events:?}"
        );
        // The owned group is provably still executing: the unproven state is
        // real, and it was never signalled through the lost anchor.
        assert!(
            proc_state(server_pid).is_some(),
            "the owned server must still exist when the anchor is unavailable"
        );
        // Test-side cleanup: the emergency path correctly consumed nothing,
        // so the test terminates the owned group and reaps the adopted
        // processes directly.
        nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(inner_pid),
            nix::sys::signal::Signal::SIGKILL,
        )
        .expect("test terminates the owned group");
        nix::sys::wait::waitpid(nix::unistd::Pid::from_raw(inner_pid), None)
            .expect("reap the adopted anchor");
        nix::sys::wait::waitpid(nix::unistd::Pid::from_raw(server_pid), None)
            .expect("reap the adopted server");
    }

    /// The inner supervisor exits before connecting its control socket.
    ///
    /// The outer's pre-ownership state machine must observe the inner's
    /// exit instead of blocking forever on an accept that can never
    /// complete: the inner is reaped, the outcome is reported, the outer
    /// exits cleanly and is reaped, no server-owned tree ever exists, and
    /// the runtime reaches a proven pre-ownership settlement.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn inner_exit_before_connecting_reaches_proven_pre_ownership_settlement() {
        let fixture = Fixture::new();
        let inner_pid_file = fixture.path("inner.pid");
        let server_marker = fixture.path("server-started");
        let script = format!("echo started > {}; sleep 30", server_marker.display());
        let mut control = InteractiveTestControl::new();
        control.inner_exit_before_connect = Some(inner_pid_file.display().to_string());
        let process = fixture
            .spawn_with_control(&script, control.clone())
            .expect("spawn");
        let outer_pid = i32::try_from(
            process
                .supervisor_child_pid
                .expect("test-only supervisor pid"),
        )
        .expect("pid fits i32");
        // No hang: the bounded ownership state machine settles the unit.
        published_settlement(
            &process,
            "a one-shot blocking inner accept would hang here forever",
        )
        .await
        .expect("a unit that never owned a process tree settles physically");
        // The inner wrote its pid before exiting; the outer reaped it.
        let inner_pid = read_pid(&inner_pid_file);
        wait_for_reaped(inner_pid, "the pre-ownership inner supervisor");
        wait_for_reaped(outer_pid, "the outer supervisor");
        let events = control.observed_events();
        assert!(
            events
                .iter()
                .any(|event| event == "process_control_failure"),
            "the pre-ownership inner loss is a process-control failure: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| event == &format!("no_ownership_reaped:{inner_pid}")),
            "the proof-carrying no-ownership must name the direct child the outer reaped: \
             {events:?}"
        );
        assert!(
            !events.iter().any(|event| event == "anchor_ready"),
            "no unit anchor may exist: {events:?}"
        );
        // Everything the unit could have spawned is provably reaped, so the
        // absent server marker is conclusive: no server tree ever existed.
        assert!(
            !server_marker.exists(),
            "no server-owned process tree may escape the pre-ownership state"
        );
    }

    /// A runtime-facing accept failure never claims the outer was reaped.
    ///
    /// The startup gate is written only after a successful accept, so the
    /// injected accept failure leaves a live outer that owns nothing. The
    /// driver must transfer into the explicit containment/reap path: the
    /// gated outer is terminated and reaped, no hierarchy is ever created,
    /// and settlement is proven.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn accept_failure_contains_and_reaps_the_gated_outer() {
        let fixture = Fixture::new();
        let server_marker = fixture.path("server-started");
        let script = format!("echo started > {}; sleep 30", server_marker.display());
        let control = InteractiveTestControl::new();
        control
            .force_accept_failure
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let process = fixture
            .spawn_with_control(&script, control.clone())
            .expect("spawn");
        let outer_pid = i32::try_from(
            process
                .supervisor_child_pid
                .expect("test-only supervisor pid"),
        )
        .expect("pid fits i32");
        published_settlement(&process, "the accept failure must settle the unit")
            .await
            .expect("a contained gated outer is a proven physical settlement");
        wait_for_reaped(outer_pid, "the gated outer supervisor");
        let events = control.observed_events();
        assert!(
            events.iter().any(|event| event == "accept_failed"),
            "the accept failure must be the observed startup outcome: {events:?}"
        );
        assert!(
            !events.iter().any(|event| event == "owner_attached"),
            "the startup gate must never open on a failed accept: {events:?}"
        );
        assert!(
            !server_marker.exists(),
            "a gated outer may never create the unit hierarchy"
        );
    }

    /// `setsid()` fails on a **connected** inner, before `AnchorReady`.
    ///
    /// The inner connects its control socket before it runs `setsid()`, so
    /// a connected inner is still only a direct child pid. When its
    /// `setsid()` fails, `PGID == inner_pid` is false, and a group-scoped
    /// `waitid(Id::PGid(inner_pid))` would reach `ECHILD` **without**
    /// reaping the inner. The outer must therefore settle the inner by pid
    /// and must never produce the group-scoped terminal proof.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn setsid_failure_before_the_anchor_settles_by_direct_pid_reap() {
        let fixture = Fixture::new();
        let inner_pid_file = fixture.path("inner.pid");
        let server_marker = fixture.path("server-started");
        let script = format!("echo started > {}; sleep 30", server_marker.display());
        let mut control = InteractiveTestControl::new();
        control.fail_setsid = Some(inner_pid_file.display().to_string());
        let process = fixture
            .spawn_with_control(&script, control.clone())
            .expect("spawn");
        let outer_pid = i32::try_from(
            process
                .supervisor_child_pid
                .expect("test-only supervisor pid"),
        )
        .expect("pid fits i32");
        published_settlement(&process, "the pre-anchor unit must settle, never hang")
            .await
            .expect("a pre-anchor inner proven reaped by pid is a proven physical settlement");
        // The inner wrote its pid after connecting and before failing, so
        // this is the exact direct child the outer had to reap by pid.
        let inner_pid = read_pid(&inner_pid_file);
        wait_for_reaped(inner_pid, "the pre-anchor inner supervisor");
        wait_for_reaped(outer_pid, "the outer supervisor");
        let events = control.observed_events();
        assert!(
            events
                .iter()
                .any(|event| event == "process_control_failure"),
            "the inner's pre-anchor setup failure must be reported: {events:?}"
        );
        // The proof carrier: the outer writes `NoOwnership` with the reaped
        // pid only on the success branch of the direct-child reap, so this
        // event can exist only after that pid was provably reaped.
        assert!(
            events
                .iter()
                .any(|event| event == &format!("no_ownership_reaped:{inner_pid}")),
            "no-ownership must be proof-carrying and name the reaped direct child: {events:?}"
        );
        assert!(
            !events.iter().any(|event| event == "anchor_ready"),
            "a failed setsid can never reach the anchor commit point: {events:?}"
        );
        // The regression proof: with `inner_pid` misused as a process-group
        // id, `waitid(Id::PGid(inner_pid))` reaches ECHILD immediately and
        // the outer would report the authoritative group terminal event
        // without ever having reaped the inner.
        assert!(
            !events.iter().any(|event| event == "all_children_reaped"),
            "the pre-anchor inner pid is not a process-group id: no group-scoped terminal proof \
             may be produced: {events:?}"
        );
        assert!(
            !server_marker.exists(),
            "no server-owned process tree may exist before the anchor commit point"
        );
    }

    /// The outer is lost after the inner exists but before `AnchorReady`.
    ///
    /// rustX attached the outer (the startup gate opened) and the outer
    /// spawned and connected an inner, but the anchor was never announced,
    /// so rustX never learned the unit's identity. Losing the control
    /// channel here is never a physical settlement: there is no anchor to
    /// contain and no proof that the pre-anchor inner is gone.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outer_lost_before_the_anchor_is_terminality_unproven() {
        let fixture = Fixture::new();
        let inner_pid_file = fixture.path("inner.pid");
        let server_marker = fixture.path("server-started");
        let script = format!("echo started > {}; sleep 30", server_marker.display());
        let mut control = InteractiveTestControl::new();
        control.inner_stall_before_anchor = Some(inner_pid_file.display().to_string());
        let process = fixture
            .spawn_with_control(&script, control.clone())
            .expect("spawn");
        let outer_pid = i32::try_from(
            process
                .supervisor_child_pid
                .expect("test-only supervisor pid"),
        )
        .expect("pid fits i32");
        // The ordering proof is the pid file the inner writes immediately
        // after connecting its control socket — never a sleep: once it
        // exists, the inner provably exists and is attached, and it
        // provably cannot have announced the anchor.
        let inner_pid = read_pid(&inner_pid_file);
        // The premise of the whole pre-anchor phase, observed on the live
        // inner: a connected inner that has not announced the anchor is not
        // the leader of a process group whose id is its pid, so its pid may
        // never be used as one.
        assert_ne!(
            proc_pgid(inner_pid),
            Some(inner_pid),
            "a pre-anchor inner's pid must not be a process-group id yet"
        );
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(outer_pid),
            nix::sys::signal::Signal::SIGKILL,
        )
        .expect("kill the outer supervisor before the anchor commit point");
        let settlement = published_settlement(
            &process,
            "the driver must publish an explicit settlement, never hang",
        )
        .await;
        let reason = settlement
            .expect_err("a pre-anchor control loss is never a successful physical settlement");
        assert!(
            reason.contains("before the unit anchor was announced"),
            "the settlement must name the unproven pre-anchor state: {reason}"
        );
        let events = control.observed_events();
        assert!(
            events.iter().any(|event| event == "owner_attached"),
            "the startup gate must have opened for this to be the pre-anchor hole: {events:?}"
        );
        assert!(
            !events.iter().any(|event| event == "anchor_ready"),
            "the anchor must never have been announced: {events:?}"
        );
        assert!(
            !events.iter().any(|event| event == "no_ownership"),
            "a lost outer cannot emit a proof-carrying no-ownership: {events:?}"
        );
        assert!(
            !server_marker.exists(),
            "no server-owned process tree may exist before the anchor commit point"
        );
        // Test-side cleanup: the pre-anchor inner outlived its outer and is
        // now adopted by rustX (the child-subreaper prerequisite), so the
        // test terminates and reaps it by its known pid.
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(inner_pid),
            nix::sys::signal::Signal::SIGKILL,
        )
        .expect("test terminates the adopted pre-anchor inner");
        nix::sys::wait::waitpid(nix::unistd::Pid::from_raw(inner_pid), None)
            .expect("reap the adopted pre-anchor inner");
    }

    /// Fixture controls reach the supervisor as exactly the seams a test
    /// selected, on every platform. The macOS proof-theft regression once
    /// armed the inner stall instead of the reap theft: its controls were
    /// dispatched by environment-variable name, and a Linux-only constant
    /// import turned one match arm into a catch-all binding on macOS.
    #[test]
    fn fixture_controls_configure_exactly_the_selected_supervisor_seams() {
        use crate::interactive_supervisor::{FAIL_PRE_ANCHOR_REAP_ENV, FAIL_SETSID_ENV};
        use std::collections::BTreeMap;
        let mut control = InteractiveTestControl::new();
        control.fail_setsid = Some("/fixture/inner.pid".to_owned());
        control.fail_pre_anchor_reap = true;
        let mut supervisor = tokio::process::Command::new("/bin/true");
        control.configure_supervisor(&mut supervisor);
        let configured: BTreeMap<String, Option<String>> = supervisor
            .as_std()
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert_eq!(
            configured,
            BTreeMap::from([
                (FAIL_PRE_ANCHOR_REAP_ENV.to_owned(), Some("1".to_owned())),
                (
                    FAIL_SETSID_ENV.to_owned(),
                    Some("/fixture/inner.pid".to_owned())
                ),
            ])
        );
    }

    /// A pre-anchor cleanup that cannot prove the direct-inner reap.
    ///
    /// The injected seam models exactly the forbidden state: the outer's
    /// pre-anchor cleanup cannot prove that its direct child was reaped. It
    /// must report the process-control failure and must **not** emit the
    /// proof-carrying `NoOwnership`, so no successful physical settlement
    /// is ever published.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::too_many_lines)] // One causal inner/outer/driver ownership scenario.
    async fn unprovable_pre_anchor_reap_never_settles_physically() {
        let fixture = Fixture::new();
        let inner_pid_file = fixture.path("inner.pid");
        let server_marker = fixture.path("server-started");
        let script = format!("echo started > {}; sleep 30", server_marker.display());
        let mut control = InteractiveTestControl::new();
        control.fail_setsid = Some(inner_pid_file.display().to_string());
        control.fail_pre_anchor_reap = true;
        control.trace = true;
        let process = fixture
            .spawn_with_control(&script, control.clone())
            .expect("spawn");
        let outer_pid = process
            .supervisor_child_pid
            .expect("test-only supervisor pid");
        let settlement = tokio::time::timeout(DEADLINE, process.wait_for_settlement())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "pre-anchor owner did not settle; inner_pid_file_exists: {}; outer_pid: \
                     {outer_pid}; outer_observation: {:?}; driver: {:?}; stderr:\n{}\nprocesses:\n{}",
                    inner_pid_file.exists(),
                    crate::process_wait::waitid(
                        crate::process_wait::Id::Pid(nix::unistd::Pid::from_raw(
                            i32::try_from(outer_pid).unwrap()
                        )),
                        nix::sys::wait::WaitPidFlag::WNOHANG
                            | nix::sys::wait::WaitPidFlag::WEXITED
                            | nix::sys::wait::WaitPidFlag::WNOWAIT,
                    ),
                    control.observed_events(),
                    process.stderr_preview(),
                    process_snapshot(outer_pid, fixture.dir.path()),
                )
            });
        assert!(matches!(
            process.settlement.observed(),
            Some(super::UnitSettlement::TerminalityUnproven(_))
        ));
        let reason = settlement.expect_err(
            "a pre-anchor child whose reap cannot be proven is never a physical settlement",
        );
        assert!(
            reason.contains("before the unit anchor was announced"),
            "the settlement must name the unproven pre-anchor state: {reason}"
        );
        let events = control.observed_events();
        let mut ordered = events.iter();
        for expected in [
            "owner_attached",
            "injected_setsid_failure_received",
            "injected_reap_failure_received",
            "control_eof",
            "direct_child_wait",
            "direct_child_reaped",
            "terminality_unproven_publication",
            "settlement_publication",
        ] {
            assert!(
                ordered.any(|event| event == expected),
                "missing/out-of-order {expected}: {events:?}"
            );
        }

        assert!(
            events
                .iter()
                .any(|event| event == "process_control_failure"),
            "the unprovable reap must be reported as a process-control failure: {events:?}"
        );
        assert!(
            !events.iter().any(|event| event == "no_ownership"),
            "no-ownership may never be emitted without the proven direct-child reap: {events:?}"
        );
        assert!(
            !events.iter().any(|event| event == "all_children_reaped"),
            "no group-scoped terminal proof may exist before the anchor commit point: {events:?}"
        );
        assert!(
            !server_marker.exists(),
            "no server-owned process tree may exist before the anchor commit point"
        );
        assert!(
            !events.iter().any(|event| event == "anchor_ready"),
            "no anchor commit may occur in the pre-anchor failure: {events:?}"
        );
        // The exact foreign reaper consumed the inner before the owner's
        // failing wait. There is no orphan or test-side cleanup obligation.
    }
}

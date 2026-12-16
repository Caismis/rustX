use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(test)]
use super::capture::CaptureHold;
use super::capture::{
    AppendWatch, BackgroundOutputCapture, BashProcessControlError, CapturePark, PreviewCapture,
    SpillCapture, await_drain, capture_stream, consume_background, consume_combined,
};
use super::input::BashInput;
use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::limits::{BASH_TERMINATION_CONFIRMATION, FOREGROUND_TOOL_RESULT_PREVIEW_BYTES};
use crate::tools::native::support::failed_result;
use crate::tools::types::{
    ManagedOutputContinuation, ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus,
    ToolInvocation, ToolInvocationMode, ToolResultContent, TruncationState,
};
#[cfg(all(test, target_os = "linux"))]
use rustx_process_supervisor::process_runner::RunnerLifecycleHook as BashLifecycleHook;
use rustx_process_supervisor::process_runner::RunnerTestControl;
use rustx_process_supervisor::process_runner::{
    ProcessOutcomeIntent, RunnerSpawnError, SupervisedCommandRunner, SupervisedCommandSpec,
    unix_signal_of,
};
#[cfg(test)]
use rustx_process_supervisor::process_runner::{
    RunnerChannelEofHook as ChannelEofHook, RunnerTerminalHold as TerminalHold,
};

pub(crate) struct FixtureBashTool {
    control: Option<BashTestControl>,
}

impl FixtureBashTool {
    /// Explicit internal fixture entry point for external process regressions.
    /// No runtime tool configuration selects this constructor.
    #[doc(hidden)]
    #[must_use]
    pub fn with_diagnostic_fixture(
        diagnostics: rustx_process_supervisor::bash_supervisor::diagnostics::FixtureControl,
    ) -> Self {
        let mut runner = RunnerTestControl::new();
        runner.diagnostics = diagnostics;
        Self {
            control: Some(BashTestControl {
                runner,
                #[cfg(test)]
                capture_hold: None,
                #[cfg(test)]
                spill_started: tokio::sync::watch::channel(false).0,
            }),
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_test_control(control: BashTestControl) -> Self {
        Self {
            control: Some(control),
        }
    }
}

impl ToolExecutor for FixtureBashTool {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        // The kill/wait/reap cancellation ladder stays inside the operation
        // future: the settlement plane drives that same operation to its
        // proven terminal end.
        let cancellation = context.cancellation.clone();
        let control = self.control.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move { run_bash(&invocation, &context, control.as_ref()).await }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

/// The test-only control seams of one Bash invocation.
///
/// Production construction leaves this absent. External diagnostic fixtures
/// explicitly supply only the runner trace/gate capability. In-crate regressions can
/// observe the exact shell-exit boundary, deterministically inject
/// supervisor setup / wait / signal / bash-spawn failures, model the
/// ownership release transition, record every process-group signal attempt,
/// locate the invocation's process-group id, and park the output capture —
/// without an operating-system mocking framework.
///
/// The process-ownership seams live in the shared supervised command runner
/// (`rustx_process_supervisor::process_runner::RunnerTestControl`); this type wraps
/// them together with the Bash-local capture seams.
#[cfg_attr(test, allow(clippy::struct_excessive_bools))]
#[derive(Clone)]
pub(crate) struct BashTestControl {
    runner: RunnerTestControl,
    #[cfg(test)]
    capture_hold: Option<CaptureHold>,
    /// The foreground spill-transition observation seam: signaled the
    /// moment the lazy result spill is allocated, so a test synchronizes
    /// on the exact overflow boundary without polling the filesystem.
    #[cfg(test)]
    spill_started: tokio::sync::watch::Sender<bool>,
}

/// One attempted process-group signal, recorded by the test seam.
///
/// `emitted` is `true` only when the signal actually reached the kernel
/// (`killpg` was invoked by the supervisor); a refused attempt (ownership
/// lost, injected failure) is recorded with `emitted == false`.
#[cfg(test)]
pub(crate) use rustx_process_supervisor::process_runner::RecordedSignal;

#[cfg(test)]
impl BashTestControl {
    /// A control bundle without failures; the lifecycle hook is present but
    /// not armed, so an executor never parks on it unless the test arms it.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            runner: RunnerTestControl::new(),
            capture_hold: None,
            spill_started: tokio::sync::watch::channel(false).0,
        }
    }

    #[must_use]
    pub(crate) fn runner_control(&self) -> RunnerTestControl {
        self.runner.clone()
    }

    #[must_use]
    pub(crate) fn with_diagnostics(
        mut self,
        diagnostics: rustx_process_supervisor::bash_supervisor::diagnostics::FixtureControl,
    ) -> Self {
        self.runner.diagnostics = diagnostics;
        self
    }

    /// Arms the exact shell-exit boundary: the runner parks after the
    /// supervisor reported the shell's natural exit until the test releases
    /// it.
    #[must_use]
    #[cfg(target_os = "linux")]
    pub(crate) fn pause_at_shell_exit(mut self) -> Self {
        self.runner.pause_at_shell_exit = true;
        self
    }

    /// The lifecycle hook; tests subscribe to the exact shell-exit
    /// boundary and release the parked runner through it.
    #[must_use]
    #[cfg(target_os = "linux")]
    pub(crate) fn lifecycle(&self) -> &BashLifecycleHook {
        &self.runner.lifecycle
    }

    /// A shared handle that makes the ownership anchor read as lost from
    /// the start of the invocation: the supervisor then behaves as if the
    /// owned group's lifetime had ended and the numeric pgid might name a
    /// foreign group, so it refuses to signal it.
    #[must_use]
    pub(crate) fn force_anchor_loss_handle(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.runner.force_anchor_loss.clone()
    }

    #[must_use]
    #[cfg(target_os = "linux")]
    pub(crate) fn force_emergency_anchor_unavailable_handle(
        &self,
    ) -> Arc<std::sync::atomic::AtomicBool> {
        self.runner.force_emergency_anchor_unavailable.clone()
    }

    #[must_use]
    pub(crate) fn anchor_pid_file(mut self, path: std::path::PathBuf) -> Self {
        self.runner.anchor_pid_file = Some(path);
        self
    }

    pub(crate) fn stopped_anchor_fixture(
        mut self,
        trace: std::path::PathBuf,
        socket: std::path::PathBuf,
        term_socket: std::path::PathBuf,
    ) -> Self {
        self.runner.diagnostics.before_term_socket = Some(term_socket);
        self.runner.diagnostics.trace = Some(trace);
        self.runner.anchor_stop_socket = Some(socket);
        self
    }

    #[must_use]
    pub(crate) fn recorded_signals(&self) -> Vec<RecordedSignal> {
        self.runner.recorded_signals()
    }

    #[must_use]
    pub(crate) fn fail_supervisor_spawn(mut self) -> Self {
        self.runner.fail_supervisor_spawn = true;
        self
    }

    /// Makes the bash spawn inside the supervisor fail with an injected
    /// error.
    #[must_use]
    pub(crate) fn fail_bash_spawn(mut self) -> Self {
        self.runner.fail_command_spawn = true;
        self
    }

    /// Makes every group signal in the supervisor fail with an injected
    /// error.
    #[must_use]
    pub(crate) fn fail_signal(mut self) -> Self {
        self.runner.fail_signal = true;
        self
    }

    /// Makes the shell wait in the supervisor fail with an injected error.
    #[must_use]
    #[cfg(target_os = "linux")]
    pub(crate) fn fail_wait(mut self) -> Self {
        self.runner.fail_wait = true;
        self
    }

    /// Makes the inner supervisor's SIGTERM handler installation fail with
    /// an injected error (a pre-ownership setup failure).
    #[must_use]
    pub(crate) fn fail_sigterm_handler(mut self) -> Self {
        self.runner.fail_sigterm_handler = true;
        self
    }

    /// Makes the runtime child-subreaper initialization fail with an
    /// injected error (a pre-ownership setup failure: no supervisor unit
    /// is spawned, so no Bash tree can exist).
    #[must_use]
    pub(crate) fn fail_subreaper_init(mut self) -> Self {
        self.runner.fail_subreaper_init = true;
        self
    }

    /// Arms the deterministic stuck-capture seam: the stdout output reader
    /// provably parks after EOF and stays open until the invocation's
    /// bounded settlement path force-finalizes it. Test-only; never a
    /// production configuration.
    #[must_use]
    pub(crate) fn hold_stdout_capture(mut self) -> Self {
        self.capture_hold = Some(CaptureHold::new());
        self
    }

    #[must_use]
    pub(crate) fn spill_started_watcher(&self) -> tokio::sync::watch::Receiver<bool> {
        self.spill_started.subscribe()
    }

    #[must_use]
    pub(crate) fn capture_hold(&self) -> Option<&CaptureHold> {
        self.capture_hold.as_ref()
    }

    #[must_use]
    pub(crate) fn hold_terminal_event(mut self) -> Self {
        self.runner.terminal_hold = Some(TerminalHold::new());
        self
    }

    #[must_use]
    pub(crate) fn terminal_hold(&self) -> Option<&TerminalHold> {
        self.runner.terminal_hold.as_ref()
    }

    #[must_use]
    pub(crate) fn observe_channel_eof(mut self) -> Self {
        self.runner.channel_eof = Some(ChannelEofHook::new());
        self
    }

    pub(crate) fn channel_eof(&self) -> Option<&ChannelEofHook> {
        self.runner.channel_eof.as_ref()
    }
}

#[allow(clippy::too_many_lines)]
async fn run_bash(
    invocation: &ToolInvocation,
    context: &ToolExecutionContext<'_>,
    control: Option<&BashTestControl>,
) -> ToolExecutionResult {
    #[cfg(not(test))]
    let _ = control;
    let background = matches!(invocation.mode, ToolInvocationMode::Background);
    let background_output = if background {
        let Some(execution_id) = context.execution_id else {
            return failed_result(
                "a background bash invocation requires the runtime execution identity of its \
                 dispatch; background dispatch goes through the conversation background registry",
            );
        };
        let locator = context.tool_output.background_output_path(execution_id);
        match context
            .tool_output
            .open_background_output_sink(execution_id)
        {
            Ok(sink) => Some(EstablishedBackgroundOutput { locator, sink }),
            Err(error) => {
                return failed_with_continuation(
                    format!(
                        "the background output file {} cannot be opened for appending \
                         ({error}); the command was not started",
                        locator.display()
                    ),
                    ManagedOutputContinuation::Partial {
                        locator,
                        diagnostic: format!(
                            "the advertised live-output sink cannot be opened: {error}"
                        ),
                    },
                );
            }
        }
    } else {
        None
    };
    let input = match BashInput::parse(&invocation.arguments) {
        Ok(input) => input,
        Err(error) => {
            return match background_output {
                Some(established) => failed_with_complete_empty_output(error, established),
                None => failed_result(error),
            };
        }
    };
    let command = input.command.as_str();
    let timeout = (invocation.mode == ToolInvocationMode::Foreground && !input.run_in_background)
        .then(|| input.explicit_timeout())
        .flatten();

    #[cfg(not(unix))]
    {
        let _ = timeout;
        return match background_output {
            Some(established) => failed_with_complete_empty_output(
                "bash requires a Unix platform with /bin/bash".to_owned(),
                established,
            ),
            None => failed_result("bash requires a Unix platform with /bin/bash"),
        };
    }
    #[cfg(unix)]
    run_bash_unix(
        command,
        timeout,
        invocation.mode,
        context,
        control,
        background_output,
    )
    .await
}

struct EstablishedBackgroundOutput {
    locator: std::path::PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))] // only the Unix pipeline appends
    sink: crate::tools::managed_output::BackgroundOutput,
}

/// A lifecycle-aware failed Bash result: `continuation` is the typed
/// managed-output truth the caller derived from the facts of the
/// failure. Execution status and output completeness are independent
/// axes.
fn failed_with_continuation(
    error: String,
    continuation: ManagedOutputContinuation,
) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Failed { error },
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: Some(Box::new(continuation)),
    }
}

fn failed_with_complete_empty_output(
    error: String,
    established: EstablishedBackgroundOutput,
) -> ToolExecutionResult {
    failed_with_continuation(
        error,
        ManagedOutputContinuation::Complete {
            locator: established.locator,
        },
    )
}

/// The Unix-only half of [`run_bash`]: spawns the invocation supervisor
/// through the shared supervised command runner, supervises the capture,
/// and settles the invocation.
#[cfg(unix)]
#[allow(clippy::too_many_lines)]
async fn run_bash_unix(
    command: &str,
    timeout: Option<Duration>,
    mode: ToolInvocationMode,
    context: &ToolExecutionContext<'_>,
    control: Option<&BashTestControl>,
    background_output: Option<EstablishedBackgroundOutput>,
) -> ToolExecutionResult {
    #[cfg(not(test))]
    let _ = control;
    let background = matches!(mode, ToolInvocationMode::Background);
    // The background live-output lifecycle was established by the caller
    // before any failure path (Issue #86): every decoded output fragment
    // is appended to the dispatch-allocated file from the first byte on,
    // so the model can Read/Grep the output while the execution runs.
    // The process-ownership half of the invocation (supervisor spawn, the
    // control protocol, cancellation/timeout settlement, catastrophic
    // containment, and the direct-child reap) lives in the shared internal
    // supervised command runner; this tool owns the capture and the
    // canonical result formatting.
    let runner_control = control.map(|control| control.runner.clone());
    #[cfg(test)]
    let command_environment = match crate::tools::execution_environment::command_entries(
        context.environment,
        context.workspace,
    ) {
        Ok(entries) => entries,
        Err(message) => {
            return match background_output {
                Some(established) => failed_with_complete_empty_output(message, established),
                None => failed_result(message),
            };
        }
    };
    #[cfg(not(test))]
    let command_environment = context
        .environment
        .child_environment(context.workspace.root());
    let spec = SupervisedCommandSpec {
        command: command.to_owned(),
        cwd: context.workspace.root().to_path_buf(),
        command_environment,
        timeout,
        cancellation: context.cancellation.child_signal().physical(),
    };
    let (mut runner, stdout_pipe, stderr_pipe) =
        match SupervisedCommandRunner::spawn(&spec, runner_control) {
            Ok(parts) => parts,
            Err(error) => {
                return match background_output {
                    Some(established) => failed_with_complete_empty_output(
                        supervisor_spawn_failure(&error),
                        established,
                    ),
                    None => failed_result(supervisor_spawn_failure(&error)),
                };
            }
        };

    let stdout_capture = Arc::new(Mutex::new(PreviewCapture::new(
        FOREGROUND_TOOL_RESULT_PREVIEW_BYTES,
    )));
    let stderr_capture = Arc::new(Mutex::new(PreviewCapture::new(
        FOREGROUND_TOOL_RESULT_PREVIEW_BYTES,
    )));
    let (combined_tx, combined_rx) = tokio::sync::mpsc::channel::<(u8, String)>(32);

    let mut foreground_capture = None;
    let mut background_capture = None;
    let combined_task = if let Some(established) = background_output {
        let sink = established.sink;
        let append_watch: AppendWatch = None;
        let capture = Arc::new(Mutex::new(BackgroundOutputCapture::new(
            FOREGROUND_TOOL_RESULT_PREVIEW_BYTES,
            sink,
            append_watch,
        )));
        background_capture = Some(capture.clone());
        tokio::spawn(consume_background(combined_rx, capture))
    } else {
        let spill_capture = SpillCapture::new();
        #[cfg(test)]
        let spill_capture = match control {
            Some(control) => spill_capture.with_spill_started_watch(control.spill_started.clone()),
            None => spill_capture,
        };
        let capture = Arc::new(Mutex::new(spill_capture));
        foreground_capture = Some(capture.clone());
        tokio::spawn(consume_combined(
            combined_rx,
            context.tool_output.clone(),
            capture,
        ))
    };
    let mut stdout_task = None;
    let mut stderr_task = None;
    if let Some(pipe) = stdout_pipe {
        #[cfg(test)]
        let stdout_park: CapturePark = control
            .and_then(|control| control.capture_hold())
            .map(CaptureHold::reader);
        #[cfg(not(test))]
        let stdout_park: CapturePark = None;
        stdout_task = Some(tokio::spawn(capture_stream(
            pipe,
            stdout_capture.clone(),
            context.stdout_capture.as_ref().map(|io| io.stdout.clone()),
            combined_tx.clone(),
            0,
            "stdout",
            stdout_park,
        )));
    }
    if let Some(pipe) = stderr_pipe {
        let stderr_park: CapturePark = None;
        stderr_task = Some(tokio::spawn(capture_stream(
            pipe,
            stderr_capture.clone(),
            None,
            combined_tx.clone(),
            1,
            "stderr",
            stderr_park,
        )));
    }
    drop(combined_tx);
    let mut combined_task = Some(combined_task);

    // The runner drives the owned process tree to its terminal state. The
    // outcome intent and lifecycle settlement are distinct: the runner
    // returns only when an outcome intent (failure, cancellation/timeout,
    // or the shell's natural status) is known and the owned child set is
    // terminal. Shell-parent exit is not settlement, and neither is a
    // detected failure: owned work must be contained and terminal before
    // any result — `Success`, `Failed`, `Cancelled`, or `TimedOut` — is
    // returned.
    let termination = runner.settle().await;

    let mut capture_failure: Option<String> = None;
    let drain_future = await_drain(&mut stdout_task, &mut stderr_task, &mut combined_task);
    let capture = if let Ok(result) =
        tokio::time::timeout(BASH_TERMINATION_CONFIRMATION, drain_future).await
    {
        Box::new(result)
    } else {
        capture_failure = Some(BashProcessControlError::CaptureTimeout.to_string());
        if let Some(handle) = &stdout_task {
            handle.abort();
        }
        if let Some(handle) = &stderr_task {
            handle.abort();
        }
        if let Some(handle) = &combined_task {
            handle.abort();
        }
        let _ = await_drain(&mut stdout_task, &mut stderr_task, &mut combined_task).await;
        Box::new(Err(
            "the bash output capture was force-finalized after the bounded settlement window"
                .to_owned(),
        ))
    };

    let mut process_failure = match &termination.intent {
        ProcessOutcomeIntent::ProcessControlFailed(message) => Some(message.clone()),
        _ => None,
    };
    let mut capture_error: Option<String> = None;
    if let Err(error) = *capture {
        if let Some(message) = process_failure.as_mut() {
            message.push_str("; output capture: ");
            message.push_str(&error);
        } else if let Some(message) = capture_failure.as_mut() {
            message.push_str("; output capture: ");
            message.push_str(&error);
        }
        let outcome_owned = process_failure.is_some()
            || capture_failure.is_some()
            || !matches!(termination.intent, ProcessOutcomeIntent::Completed);
        if !outcome_owned {
            if background {
                capture_failure = Some(format!("bash output capture failed: {error}"));
            } else {
                capture_failure = Some(format!("bash output capture failed: {error}"));
            }
        }
        capture_error = Some(error);
    }

    let stdout = stdout_capture
        .lock()
        .expect("preview lock")
        .clone()
        .finish();
    let stderr = stderr_capture
        .lock()
        .expect("preview lock")
        .clone()
        .finish();
    let combined = match (foreground_capture, background_capture) {
        (Some(capture), None) => Arc::try_unwrap(capture)
            .expect("the combined capture task settled")
            .into_inner()
            .expect("combined capture lock")
            .finish(capture_error.is_none()),
        (None, Some(capture)) => Arc::try_unwrap(capture)
            .expect("the background capture task settled")
            .into_inner()
            .expect("background capture lock")
            .finish(capture_error.is_none()),
        _ => unreachable!("exactly one combined capture exists per invocation"),
    };
    // Outcome precedence: an explicit process-control/runtime failure wins
    // over cancellation/timeout intent, which wins over the natural shell
    // result — but in every case the owned process tree is already
    // terminal, so the returned status is terminal with respect to the
    // invocation-owned process tree.
    let mut status = ToolExecutionStatus::Success;
    let mut exit_code = None;
    if let Some(failure_message) = process_failure {
        status = ToolExecutionStatus::Failed {
            error: format!("bash process control failed: {failure_message}"),
        };
    } else if let Some(failure_message) = capture_failure {
        status = ToolExecutionStatus::Failed {
            error: format!("bash process control failed: {failure_message}"),
        };
    } else if matches!(termination.intent, ProcessOutcomeIntent::Cancelled) {
        status = ToolExecutionStatus::Cancelled {
            reason: context.cancellation.reason(),
            phase: ToolCancellationPhase::DuringExecution,
        };
    } else if matches!(termination.intent, ProcessOutcomeIntent::TimedOut) {
        status = ToolExecutionStatus::TimedOut;
    } else if let Some(exit) = termination.exit_status {
        if exit.success() {
            status = ToolExecutionStatus::Success;
            exit_code = exit.code();
        } else if let Some(code) = exit.code() {
            status = ToolExecutionStatus::Failed {
                error: format!("command exited with code {code}"),
            };
            exit_code = Some(code);
        } else {
            let signal = unix_signal_of(exit);
            status = ToolExecutionStatus::Failed {
                error: format!("command terminated by signal {signal}"),
            };
        }
    }

    let truncated = stdout.1 || stderr.1 || combined.truncated || !combined.complete;
    let managed_output = match (background, combined.complete, combined.output_locator) {
        (_, true, Some(path)) => Some(ManagedOutputContinuation::Complete { locator: path }),
        (true, false, Some(path)) => Some(ManagedOutputContinuation::Partial {
            locator: path,
            diagnostic: capture_error
                .clone()
                .unwrap_or_else(|| "unknown capture failure".to_owned()),
        }),
        (false, false, Some(path)) => Some(ManagedOutputContinuation::Partial {
            locator: path,
            diagnostic: capture_error
                .clone()
                .unwrap_or_else(|| "the foreground output capture is partial".to_owned()),
        }),
        (false, _, None) => capture_error
            .clone()
            .map(|diagnostic| ManagedOutputContinuation::Unavailable { diagnostic }),
        (true, _, None) => unreachable!("a background capture always owns its live-output file"),
    };
    let result_content = vec![ToolResultContent::Json {
        value: serde_json::json!({
            "exit_code": exit_code,
            "stdout": stdout.0,
            "stderr": stderr.0,
            "combined": combined.preview,
        }),
    }];
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status,
        content: result_content,
        duration_ms: 0,
        exit_code,
        artifacts: Vec::new(),
        truncation: truncated.then_some(TruncationState {
            truncated: true,
            original_bytes: combined.complete.then_some(combined.total_bytes),
        }),
        workflow: None,
        managed_output: managed_output.map(Box::new),
    }
}

fn supervisor_spawn_failure(error: &RunnerSpawnError) -> String {
    match error {
        RunnerSpawnError::Subreaper(message) => {
            format!("cannot establish rustX Bash fallback containment: {message}")
        }
        RunnerSpawnError::ControlChannel(message) => {
            format!("cannot create the bash supervisor control channel: {message}")
        }
        RunnerSpawnError::SupervisorSpawn(message) => {
            format!("cannot spawn the bash supervisor: {message}")
        }
        RunnerSpawnError::InjectedSupervisorSpawn => {
            "injected bash supervisor spawn failure".to_owned()
        }
    }
}

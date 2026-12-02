//! Native Bash tool (M5).
//!
//! Executes one non-interactive `/bin/bash -c <command>` invocation per
//! call. No persistent shell exists and no shell state survives between
//! calls. The current working directory is always the explicit workspace
//! root, and the child environment is explicit: `env_clear()` followed by
//! the runtime-approved basics plus explicitly authorized entries, so
//! parent-process secrets are absent unless explicitly authorized.
//!
//! # Complete lifecycle ownership
//!
//! A Bash invocation is one complete lifecycle: spawn one per-invocation
//! supervisor (see [`supervisor`]), read stdout/stderr, wait for the
//! shell, let the supervisor own the invocation's process group to its
//! kernel-mediated terminal state, handle cancellation/timeout with a
//! `TERM` -> grace -> `KILL` sequence inside the supervisor, complete the
//! output draining, finalize the artifacts, and produce a single canonical
//! result.
//!
//! The process-ownership half of this lifecycle is the shared internal
//! supervised command runner (`crate::runtime::process_runner`): the same
//! supervisor unit, control protocol, process-group ownership, cancellation
//! settlement, and catastrophic containment that native Bash uses is reused
//! by Managed Python, so package-manager work never becomes a second
//! independent subprocess hierarchy. This tool owns the
//! capture half: artifact spooling, bounded previews, and the final
//! canonical result formatting.
//!
//! Shell-parent exit is **not** by itself the Bash settlement boundary:
//! the shell may exit while a descendant still belongs to the
//! invocation-owned process group, with the output pipes either still held
//! or already redirected away. The invocation therefore settles naturally
//! only when all three of the following are true:
//!
//! - the shell's terminal status is known (the supervisor reported it);
//! - the invocation-owned process group is terminal (the supervisor's
//!   group-scoped wait reached `ECHILD` and the outer supervisor reported
//!   the authoritative `AllChildrenReaped`);
//! - the runtime-owned output capture is settled.
//!
//! Cancellation and the invocation deadline remain authoritative until the
//! complete lifecycle settles: they trigger the supervisor's
//! `TERM` -> grace -> `KILL` sequence, so a shell-parent exit can never let
//! owned group work escape the timeout/cancellation contract, even when the
//! descendant no longer holds the rustX pipes.
//!
//! # Fixed invocation process group
//!
//! A Bash invocation executes inside one dedicated rustX-owned process
//! group. On Linux, process-group/session mutation from Bash descendants is
//! rejected by an inherited seccomp policy. On macOS, the same session/group
//! lifecycle and cancellation path are available, but macOS has no seccomp
//! or child-subreaper equivalent; the supervisor wraps Bash with an EXIT
//! `wait` so ordinary background jobs remain attached to the shell lifecycle.
//! macOS therefore does not claim Linux's immutable-membership or
//! supervisor-loss orphan-adoption proof.
//!
//! On Linux this restriction makes the supervisor's kernel child-wait
//! terminal proof complete. macOS retains the real process-group wait and
//! normal cancellation behavior, with the weaker platform guarantees stated
//! above.
//!
//! # Ownership boundary
//!
//! The Bash invocation's ownership boundary is its dedicated process
//! group. The invocation owns, guarantees termination of, and bases its
//! settlement on exactly the processes that remain in that group. On Linux,
//! group membership is immutable for Bash descendants. On macOS, descendants
//! normally remain in the dedicated group, but a command that successfully
//! calls `setsid(2)` can leave it; macOS does not provide the Linux seccomp
//! mechanism used to reject that syscall.
//!
//! # Runtime child-subreaper capability
//!
//! Linux's process-wide `PR_SET_CHILD_SUBREAPER` activation is a runtime
//! coordination-layer capability, not a Bash-local setting or generic
//! reaper. It is owned by [`crate::runtime::process_supervision`] and
//! established before `START` authorizes the Bash spawn. macOS has no
//! equivalent; its normal path relies on Bash waiting for ordinary
//! background jobs, and a lost supervisor cannot claim the Linux
//! adopted-anchor proof.
//!
//! # Terminal results
//!
//! Every Bash `ToolExecutionResult` — `Success`, `Failed`, `Cancelled`,
//! and `TimedOut` alike — is terminal with respect to the invocation-owned
//! process group. `TimedOut` therefore means more than "the deadline
//! expired": it is reported only after the deadline expired AND the
//! invocation-owned process tree was killed, reaped, and proven terminal —
//! the execution was stopped and proven unable to continue. A deadline
//! expiry whose termination cannot be proven is never `TimedOut`. Linux
//! also proves that no descendant can escape that group. macOS has the same
//! normal group cancellation path, but a command that deliberately creates
//! a new session leaves the invocation process group and exits rustX's
//! ownership domain: it is not tracked, contained, reaped, or waited for,
//! and settlement of the owned group does not imply it terminated;
//! process-control failures remain explicit and are never treated as proof
//! of physical settlement.
//!
//! # Output capture
//!
//! stdout, stderr, and the runtime-observed combined multiplex are captured
//! separately with bounded previews (head/tail with an explicit truncation
//! marker). Each byte stream is decoded with its own incremental UTF-8
//! decoder before multiplexing (invalid sequences become U+FFFD; a
//! sequence split across read boundaries is completed by decoder state,
//! never corrupted by interleaving), so every advertised output path holds
//! valid UTF-8 text that Read and Grep can inspect.
//!
//! Text overflow is not an artifact (Issue #86), and the two execution
//! modes own deliberately different storage lifecycles:
//!
//! - **Foreground**: only when the combined output crosses its preview
//!   bound does the capture lazily allocate one result spill in the
//!   conversation's managed tool-output store, write the retained complete
//!   prefix, and stream every subsequent fragment into it; the absolute
//!   spill path is runtime-owned typed metadata
//!   (`ToolExecutionResult::managed_output`, never a magic JSON key and
//!   never a `FileReference`); the canonical result projection presents it
//!   to the model exactly once.
//!   Foreground output at or below the bound creates no file at all, and
//!   a spill write failure is an explicit invocation failure.
//! - **Background**: the live-output file (`e-<16 hex>.output`) is
//!   allocated by the background registry at the dispatch commit point and
//!   advertised in the accepted result; this executor appends every
//!   decoded fragment to it from the first byte on, so the model can
//!   Read/Grep the output while the execution runs. Settlement reuses the
//!   same path as the typed complete-output continuation — no second file
//!   is created for the same payload — and an output-storage failure
//!   settles the invocation as an explicit failure whose typed
//!   continuation is honestly partial, never a false complete-output
//!   claim.
//! - Every post-accept settlement retains the advertised locator in the
//!   typed continuation — execution status and output completeness are
//!   independent axes, and no early return path escapes with
//!   `managed_output: None` once the background dispatch committed. A
//!   settlement whose storage was healthy and whose subprocess never
//!   started (input parse failure, non-unix refusal, supervisor spawn
//!   failure) settles Failed with the locator as COMPLETE EMPTY output;
//!   a settlement whose sink could not be opened settles Failed with the
//!   locator as explicitly PARTIAL and a diagnostic naming the storage
//!   failure.
//!
//! Non-zero exits are failed tool results with the exit code preserved —
//! never attempt-level runtime failures.
//!
//! Capture failures (pipe reads, spill allocation, spill writes, or the
//! combined multiplex) are never silently discarded: when no
//! cancellation/timeout owns the outcome, a capture failure is an explicit
//! failed tool result, so the runtime never reports ordinary success while
//! silently losing the promised retained output. During a
//! cancellation/timeout settlement the terminated-process capture is
//! inherently partial, so the cancellation/timeout status wins.
//!

mod capture;
mod executor;
pub(crate) mod handoff;
mod input;
pub(crate) use rustx_types::tools::native::bash::text;
// The supervisor is not a separate tool: it is an implementation detail of
// Bash execution ownership, owned by this module.
#[cfg(unix)]
#[doc(hidden)]
pub mod supervisor;
#[cfg(not(unix))]
#[doc(hidden)]
pub mod supervisor {
    /// The supervisor role names remain available to the dedicated binary,
    /// which reports the unsupported platform explicitly at runtime.
    pub const ROLE_OUTER: &str = "outer";
    pub const ROLE_INNER: &str = "inner";

    /// Unix is required for the process-group ownership proof used by the
    /// Bash supervisor.
    pub fn run_outer_supervisor() -> ! {
        eprintln!("Bash supervisor requires Unix process supervision");
        std::process::exit(1);
    }

    /// Unix is required for the process-group ownership proof used by the
    /// Bash supervisor.
    pub fn run_inner_supervisor() -> ! {
        eprintln!("Bash supervisor requires Unix process supervision");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests;

use crate::tools::native::registration::{NativeToolRegistration, native_definition};
use crate::tools::types::ToolInvocationPolicy;

use input::BashInput;

#[cfg(test)]
pub(crate) use executor::BashTestControl;
pub(crate) use executor::BashTool;

/// The canonical model-facing name of the tool.
pub const NAME: &str = "bash";

/// The tool-owned registration of the native Bash tool.
#[must_use]
/// The one JSON object a settled foreground command returns (see the
/// executor's result content).
pub(super) fn output_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "exit_code": {"type": "integer"},
            "stdout": {"type": "string"},
            "stderr": {"type": "string"},
            "combined": {"type": "string"},
        },
        "required": ["exit_code", "stdout", "stderr", "combined"],
        "additionalProperties": false,
    })
}

pub(super) fn definition(policy: ToolInvocationPolicy) -> crate::tools::types::ToolDefinition {
    native_definition::<BashInput>(
        "tool-bash",
        NAME,
        "Run one non-interactive /bin/bash command inside the workspace. Provide description \
             before command: a concise explanation of why you are running it, shown in the UI. No shell state \
             survives between calls. A foreground command still running after 120 seconds, or after its \
             timeout if set, moves to a background job instead of being killed. The optional timeout is in \
             seconds, overrides that 120 second budget, and is capped at 600 seconds. Promotion returns \
             the job ID, live output file, and any output captured so far. Use job_status to check the job, \
             or Read or Grep on the absolute output path to inspect the output while it runs.",
        policy,
    )
}

pub(super) fn registration(policy: ToolInvocationPolicy) -> NativeToolRegistration {
    NativeToolRegistration::new(definition(policy), std::sync::Arc::new(BashTool::new()))
}

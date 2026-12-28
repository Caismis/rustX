//! Generic foreground Tool-execution liveness deadlines (Issue #204).
//!
//! One admitted foreground tool execution is bounded by at most two
//! deadlines, both owned by the caller-independent native invocation lifecycle —
//! never independently by an executor:
//!
//! - the **hard deadline** bounds the total execution lifetime, measured
//!   from the executor-start frontier of the call. It is immutable for the
//!   admitted execution: progress evidence never extends it.
//! - the **idle-liveness deadline** bounds the time an execution may go
//!   without meaningful executor progress evidence. Every progress report
//!   refreshes it. It applies only to executions whose executor declares
//!   [`ToolProgressCapability::Meaningful`]: an executor that cannot produce
//!   honest progress runs with the hard deadline only and must never invent
//!   heartbeat reports.
//!
//! A deadline expiring is cancellation/liveness **intent**, not proof that
//! external execution stopped (Issue #202). The lifecycle requests
//! executor-owned physical cancellation and then transitions to the
//! executor's settlement authority: the independent cancellation/settlement
//! control plane of the started execution
//! (`crate::tools::executor::ToolExecutionHandle`), which returns typed
//! `crate::tools::executor::ToolSettlement` evidence and is awaited without
//! a timeout — it is the *normal* settlement mechanism. The settled evidence
//! selects the canonical status: proven terminal settlement after a deadline
//! winner is [`ToolExecutionStatus::TimedOut`], an executor-proven
//! `OutcomeUnknown` (unconfirmed settlement evidence) stays unknown, and a
//! normal completion that won the physical race inside the executor survives
//! untouched. [`TOOL_SETTLEMENT_CONTROL_GUARD`] exists ONLY as protection
//! against a broken executor whose settlement plane never returns; its expiry
//! is a settlement control-plane failure, never settlement evidence, and the
//! canonical result of that failure is `OutcomeUnknown` — never `TimedOut`,
//! because "the settlement plane did not return" is not "physical execution
//! definitely stopped".
//!
//! [`ToolExecutionStatus::TimedOut`]: crate::tools::types::ToolExecutionStatus::TimedOut

use std::time::Duration;

/// The hard execution deadline used when a runtime configuration does not
/// provide another value.
pub const DEFAULT_TOOL_HARD_DEADLINE: Duration = Duration::from_mins(2);

/// The guard bounding the lifecycle's wait for the executor's settlement
/// control plane after cancellation intent (a deadline winner or attempt
/// cancellation) was delivered to the execution (Issue #204).
///
/// This is not a second execution deadline and its expiry is never
/// `TimedOut` — and it is never settlement evidence: the settlement control
/// plane is the normal settlement mechanism and is awaited without a
/// timeout. The guard exists ONLY as liveness protection against a broken
/// executor whose settlement plane never returns after observing
/// cancellation. Conforming executors settle promptly inside their own
/// bounded physical ladders (for example Bash's process-group kill, wait,
/// and reap, bounded well below this window).
///
/// Guard expiry is a settlement control-plane FAILURE and means exactly one
/// thing: the executor violated the settlement contract. It never implies
/// the physical operation stopped, that local cleanup completed, or that
/// remote termination is known or unknown for a protocol reason. On that
/// exceptional path the lifecycle commits `OutcomeUnknown`, journals the
/// typed `crate::events::types::RuntimeEvent::ToolExecutionSettlementControlFailed`
/// fact (never `ToolExecutionSettlementObserved` — no executor evidence was
/// observed), and drops the handle. For
/// `crate::tools::executor::ToolExecutionHandle::settled_by_operation`
/// dropping the handle drops the settlement future, which owns the
/// operation future: all rustX-owned local execution ownership of a
/// conforming executor is consumed by that drop, because a conforming
/// executor never spawns unmanaged local tasks or processes outside its
/// handle futures. A contract-violating executor that still spawned
/// unmanaged local ownership remains the executor's own bug — the runtime
/// cannot reclaim what the executor detached from the handle, and the
/// closed call slot guarantees no late executor state can publish canonical
/// facts.
pub const TOOL_SETTLEMENT_CONTROL_GUARD: Duration = Duration::from_secs(30);

/// Trusted registration-owned selection; never model invocation metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ForegroundPolicy {
    #[default]
    Leaf,
    /// A composite first drains counted native descendants, whose own
    /// settlement guards remain authoritative. It then has the same finite
    /// control guard for its own settlement plane, never a competing timer.
    Composite { total: ToolExecutionDeadlinePolicy },
    /// A composite governed by the runtime's foreground hard deadline.
    RuntimeComposite,
}

impl ForegroundPolicy {
    #[must_use]
    pub const fn is_composite(self) -> bool {
        !matches!(self, Self::Leaf)
    }

    #[must_use]
    pub const fn resolve(
        self,
        runtime: ToolExecutionDeadlinePolicy,
    ) -> ToolExecutionDeadlinePolicy {
        match self {
            Self::Leaf => runtime,
            Self::Composite { total } => total,
            Self::RuntimeComposite => ToolExecutionDeadlinePolicy::new(runtime.hard_deadline, None),
        }
    }
}

/// The immutable execution-liveness policy of one runtime.
///
/// The policy is current launch configuration, never model input, durable
/// state, or executor-owned data. It is copied into the admitted attempt's
/// execution authority at admission, so a running `ToolCall` can never
/// observe a later policy value, and it is inherited by subagent children
/// through their typed startup specification exactly like the model timeout
/// policy (Issue #138). Trusted registrations can use the runtime's hard
/// deadline or select a fixed composite policy through `ForegroundPolicy`.
/// Both use the same native driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolExecutionDeadlinePolicy {
    /// The total maximum execution lifetime of one admitted foreground call,
    /// measured from its executor-start frontier. Progress never extends it.
    pub hard_deadline: Duration,
    host_cap: Option<Duration>,
    /// The maximum time one started execution may go without meaningful
    /// progress evidence; each report starts a fresh idle window. `None`
    /// disables the idle watchdog. The window is additionally gated by the
    /// admitted executor's [`ToolProgressCapability`]: it applies only to
    /// executions whose executor can emit meaningful progress evidence.
    pub idle_liveness: Option<Duration>,
}

impl Default for ToolExecutionDeadlinePolicy {
    fn default() -> Self {
        Self::from_host(None, None)
    }
}

impl ToolExecutionDeadlinePolicy {
    /// Creates one finite execution-liveness policy.
    #[must_use]
    pub const fn new(hard_deadline: Duration, idle_liveness: Option<Duration>) -> Self {
        Self::from_host(Some(hard_deadline), idle_liveness)
    }

    /// Preserve omission separately from a configured limit of the same value.
    #[must_use]
    pub const fn from_host(host_cap: Option<Duration>, idle_liveness: Option<Duration>) -> Self {
        Self {
            hard_deadline: match host_cap {
                Some(cap) => cap,
                None => DEFAULT_TOOL_HARD_DEADLINE,
            },
            host_cap,
            idle_liveness,
        }
    }

    /// A generic fallback is not an operator-imposed command limit.
    #[must_use]
    pub const fn explicit_cap(self) -> Option<Duration> {
        self.host_cap
    }

    /// Replace the fallback with the command duration, preserving any host cap.
    #[must_use]
    pub fn for_command(self, requested: Duration) -> Self {
        Self {
            hard_deadline: self.host_cap.map_or(requested, |cap| cap.min(requested)),
            ..self
        }
    }

    /// Whether every configured deadline can make progress.
    #[must_use]
    pub const fn is_positive(self) -> bool {
        !self.hard_deadline.is_zero()
            && match self.idle_liveness {
                Some(idle) => !idle.is_zero(),
                None => true,
            }
    }

    /// The absolute hard deadline of an execution that crossed its
    /// executor-start frontier at `started_millis` on the runtime monotonic
    /// clock. Immutable after start: progress evidence never extends the
    /// total execution lifetime.
    #[must_use]
    pub fn hard_deadline_millis(&self, started_millis: u64) -> u64 {
        deadline_after(started_millis, self.hard_deadline)
    }

    /// The effective idle-liveness window for one admitted execution
    /// (Issue #204): the configured policy window applies exactly when the
    /// admitted executor declared [`ToolProgressCapability::Meaningful`] at
    /// invocation resolution. An executor without meaningful progress
    /// evidence runs under the hard deadline only — the runtime never
    /// imposes an idle timeout it could only satisfy by fabricating
    /// heartbeats.
    #[must_use]
    pub fn effective_idle_liveness(&self, capability: ToolProgressCapability) -> Option<Duration> {
        match (self.idle_liveness, capability) {
            (Some(idle), ToolProgressCapability::Meaningful) => Some(idle),
            _ => None,
        }
    }
}

/// Whether an executor can emit meaningful progress evidence for one
/// execution (Issue #204).
///
/// This is explicit typed executor state, declared by the executor itself
/// and frozen into the admitted invocation at resolution: it is never
/// inferred from whether progress happened yet, from the executor's name or
/// origin, or from timing. The capability gates only the idle-liveness
/// watchdog; the hard deadline applies to every admitted execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolProgressCapability {
    /// The executor has no meaningful progress protocol. Its executions run
    /// under the hard deadline only, even when the runtime policy configures
    /// an idle-liveness window; the executor must never fabricate heartbeat
    /// reports to satisfy a watchdog it cannot honestly inform.
    None,
    /// The executor can emit semantically meaningful liveness evidence
    /// through the execution's progress reporter (for example an MCP
    /// executor forwarding genuine remote progress notifications), so a
    /// configured idle-liveness window applies to its executions.
    Meaningful,
}

/// The generic liveness deadline that fired for one started execution.
///
/// The kind is observational evidence: it records *which* intent fired, not
/// the settlement outcome. The canonical outcome is selected from the
/// executor's settlement evidence at the terminal result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum ToolDeadlineKind {
    /// The total execution-lifetime bound expired.
    Hard,
    /// The idle-liveness bound expired without progress evidence.
    Idle,
}

/// Why the generic lifecycle requested physical cancellation of one started
/// execution (Issue #204).
///
/// The cause is observational evidence: it records which authority's intent
/// reached the execution, never the settlement outcome. The canonical
/// outcome is selected from the executor's typed settlement evidence at the
/// terminal result.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ToolCancellationCause {
    /// The owning attempt's cancellation won arbitration; the payload is the
    /// attempt authority's absorbing reason.
    Attempt(crate::runtime::types::CancellationReason),
    /// A generic liveness deadline won arbitration.
    Deadline(ToolDeadlineKind),
}

/// The certainty of one observed physical settlement (Issue #204).
///
/// This is the journaled form of the executor's typed
/// `crate::tools::executor::ToolSettlement` evidence: `Confirmed` records
/// executor-proven physical terminality, `Unconfirmed` records that the
/// executor's settlement authority consumed/reclaimed all rustX-owned local
/// execution ownership while terminality past the external-effect frontier
/// stayed unprovable. It is journaled only when the executor's settlement
/// control plane actually returned. A settlement authority that never
/// returned is a settlement control-plane failure and is journaled through
/// its own typed fact
/// (`crate::events::types::RuntimeEvent::ToolExecutionSettlementControlFailed`),
/// never as `Unconfirmed` certainty.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ToolSettlementCertainty {
    /// The executor proved its physical operation terminal.
    Confirmed,
    /// Local rustX execution ownership fully settled, but physical
    /// terminality past the external-effect frontier could not be proven.
    Unconfirmed,
}

/// The absolute monotonic-clock deadline `duration` after `now_millis`,
/// saturating at the representable maximum.
#[must_use]
pub fn deadline_after(now_millis: u64, duration: Duration) -> u64 {
    let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    now_millis.saturating_add(millis)
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_TOOL_HARD_DEADLINE, TOOL_SETTLEMENT_CONTROL_GUARD, ToolDeadlineKind,
        ToolExecutionDeadlinePolicy, ToolProgressCapability, deadline_after,
    };
    use std::time::Duration;

    fn policy() -> ToolExecutionDeadlinePolicy {
        ToolExecutionDeadlinePolicy::new(
            Duration::from_millis(100),
            Some(Duration::from_millis(10)),
        )
    }

    #[test]
    fn default_policy_is_hard_only() {
        let policy = ToolExecutionDeadlinePolicy::default();
        assert_eq!(policy.hard_deadline, DEFAULT_TOOL_HARD_DEADLINE);
        assert_eq!(policy.idle_liveness, None);
        assert!(policy.is_positive());
    }

    #[test]
    fn zero_deadlines_are_not_positive() {
        assert!(
            !ToolExecutionDeadlinePolicy::new(Duration::ZERO, None).is_positive(),
            "a zero hard deadline can never bound an execution"
        );
        assert!(
            !ToolExecutionDeadlinePolicy::new(Duration::from_millis(1), Some(Duration::ZERO))
                .is_positive(),
            "a zero idle deadline would fire at every observation"
        );
    }

    #[test]
    fn settlement_control_guard_is_finite_and_generous() {
        assert!(TOOL_SETTLEMENT_CONTROL_GUARD >= Duration::from_secs(10));
        assert!(TOOL_SETTLEMENT_CONTROL_GUARD <= Duration::from_mins(5));
    }

    #[test]
    fn hard_deadline_starts_at_the_executor_start_frontier() {
        assert_eq!(policy().hard_deadline_millis(40), 140);
        assert_eq!(
            deadline_after(u64::MAX - 1, Duration::from_millis(5)),
            u64::MAX
        );
    }

    #[test]
    fn effective_idle_liveness_is_capability_gated() {
        let policy = policy();
        assert_eq!(
            policy.effective_idle_liveness(ToolProgressCapability::Meaningful),
            Some(Duration::from_millis(10)),
            "configured idle policy plus meaningful progress capability enables the watchdog"
        );
        assert_eq!(
            policy.effective_idle_liveness(ToolProgressCapability::None),
            None,
            "an executor without meaningful progress runs hard-deadline-only"
        );
        let hard_only = ToolExecutionDeadlinePolicy::default();
        assert_eq!(
            hard_only.effective_idle_liveness(ToolProgressCapability::Meaningful),
            None,
            "an absent idle policy never enables the watchdog"
        );
        assert_eq!(
            hard_only.effective_idle_liveness(ToolProgressCapability::None),
            None
        );
    }

    /// The deadline kind vocabulary round-trips through its durable serde
    /// representation.
    #[test]
    fn deadline_kind_round_trips() {
        for kind in [ToolDeadlineKind::Hard, ToolDeadlineKind::Idle] {
            let json = serde_json::to_string(&kind).expect("serialize kind");
            let decoded: ToolDeadlineKind = serde_json::from_str(&json).expect("deserialize kind");
            assert_eq!(decoded, kind);
        }
    }
}

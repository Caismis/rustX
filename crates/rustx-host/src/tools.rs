use rustx_transcript::runtime::monotonic::MonotonicClock;
use rustx_transcript::tools::deadline::{
    TOOL_SETTLEMENT_CONTROL_GUARD, ToolCancellationCause, ToolDeadlineKind,
    ToolExecutionDeadlinePolicy, ToolProgressCapability, ToolSettlementCertainty, deadline_after,
};
use rustx_transcript::tools::types::{
    ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus, ToolProgress,
};

use futures_util::{FutureExt, future::BoxFuture};
use rustx_transcript::runtime::cancellation::{
    ExecutionCancellation, ExecutionCancellationTrigger,
};
/// The canonical progress reporter boundary of one tool execution.
///
/// Executors report bounded progress facts through this narrow seam. For
/// foreground work the agent loop turns the facts into canonical
/// [`RuntimeEvent::ToolExecutionProgress`] events; for background work the
/// conversation background registry updates its latest progress snapshot and
/// emits the corresponding execution fact.
///
/// [`RuntimeEvent::ToolExecutionProgress`]: rustx_events::types::RuntimeEvent::ToolExecutionProgress
pub trait ProgressReporter: Send + Sync {
    /// Reports one bounded progress notification.
    fn report(&self, progress: ToolProgress);
}

#[derive(Clone)]
pub struct NativeChildScope(tokio::sync::watch::Sender<usize>);

impl Default for NativeChildScope {
    fn default() -> Self {
        Self(tokio::sync::watch::Sender::new(0))
    }
}

impl NativeChildScope {
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn active_for_test(&self) -> usize {
        *self.0.borrow()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn drained_for_test(&self) {
        self.drained().await;
    }
    #[must_use]
    pub fn enter(&self) -> NativeChildLease {
        self.0.send_modify(|active| *active += 1);
        NativeChildLease(self.clone())
    }

    async fn drained(&self) {
        let mut receiver = self.0.subscribe();
        receiver
            .wait_for(|active| *active == 0)
            .await
            .expect("scope owns sender");
    }
}

pub struct NativeChildLease(NativeChildScope);
impl Drop for NativeChildLease {
    fn drop(&mut self) {
        self.0.0.send_modify(|active| *active -= 1);
    }
}

#[must_use]
pub fn terminal(status: ToolExecutionStatus) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status,
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

use rustx_transcript::tools::invocation::InvocationFact;

/// The typed settlement evidence of an executor's cancellation/settlement
/// control plane (Issue #204).
///
/// The settlement plane is the executor's own authority over what physical
/// cancellation achieved: it resolves only after the executor observed the
/// cancellation request delivered through its context's
/// [`ExecutionCancellation`] and ran its physical cancellation path to its
/// end. It never means "the owning lifecycle stopped waiting" — that is the
/// lifecycle's guard against a broken executor, and it is never settlement
/// evidence.
pub enum ToolSettlement {
    /// The executor proved its physical operation terminal; the carried
    /// result is that proven terminal outcome (for example Bash's killed and
    /// reaped process tree reported as `Cancelled`).
    Confirmed(ToolExecutionResult),
    /// Cancellation was physically propagated and the executor's local rustX
    /// execution ownership reached its terminal cleanup boundary: no
    /// rustX-owned Tokio task, subprocess, unreaped child process, worker
    /// task, or other executor-owned local physical activity capable of
    /// running remains. Only an external effect beyond rustX's ownership
    /// domain — a dispatched remote MCP call, a remote HTTP operation, the
    /// state of an external service — may still be uncertain. Never means
    /// "we stopped waiting": local execution ownership that is still alive
    /// must keep the settlement plane pending until it is
    /// reclaimed/joined/aborted.
    Unconfirmed {
        /// The executor's own description of the unprovable frontier.
        detail: String,
    },
}

/// One started tool execution: the physical completion plane plus the
/// independent cancellation/settlement control plane (Issue #204).
///
/// The owning lifecycle drives `completion` while no cancellation/deadline
/// intent has won its arbitration. Once intent wins, the lifecycle awaits
/// ONLY the `settlement` plane; it never again polls `completion`. Dropping
/// `completion` after that transition abandons nothing: with
/// [`ToolExecutionHandle::settled_by_operation`] the operation's ownership
/// moved to the settlement plane, and in any conforming executor the
/// completion future is by then an empty poller shell — dropping it is never
/// "cleanup by destructor".
///
/// A settlement future must resolve after cancellation is observed:
/// [`ToolSettlement::Confirmed`] requires the executor to have actually
/// proven physical terminality; [`ToolSettlement::Unconfirmed`] requires the
/// executor's local rustX execution ownership to have fully settled (no
/// rustX-owned task or process remains) while external terminality stays
/// unprovable.
///
/// All rustX-owned local physical execution of one started call lives inside
/// the two futures of this handle: an executor must never spawn an unmanaged
/// local task or process outside them (no detached `JoinHandle`, no child
/// process the futures do not own). The settlement plane carries all local
/// cleanup — kill, wait, reap, join — and stays pending until that cleanup
/// completes. This is a real ownership guarantee, not a comment about
/// destructors: if the lifecycle's settlement control-plane guard
/// ([`rustx_transcript::tools::deadline::TOOL_SETTLEMENT_CONTROL_GUARD`]) ever drops
/// this handle because a broken executor's settlement plane never returned,
/// dropping the futures consumes every local ownership a conforming executor
/// created — with
/// [`ToolExecutionHandle::settled_by_operation`] the hung settlement future
/// owns the operation future, so the drop cancels the in-process operation
/// itself.
pub struct ToolExecutionHandle<'a> {
    /// The physical completion of the operation: the executor's terminal
    /// result when the operation runs to its natural end.
    pub completion: BoxFuture<'a, ToolExecutionResult>,
    /// The settlement authority of the execution: resolves after observed
    /// cancellation with the executor's typed certainty about physical
    /// terminality.
    pub settlement: BoxFuture<'a, ToolSettlement>,
}

impl<'a> ToolExecutionHandle<'a> {
    /// A handle whose settlement authority is genuinely independent of the
    /// physical operation future.
    ///
    /// The split does not relax the local-ownership invariant of
    /// [`ToolSettlement::Unconfirmed`]: a settlement plane that reports
    /// `Unconfirmed` without driving the operation future may do so only
    /// when the operation owns no remaining rustX-owned local execution —
    /// the uncertainty it reports belongs to an external system beyond
    /// rustX's ownership domain (the remote-uncertainty case, for example a
    /// dispatched remote MCP call). Residual rustX-owned local activity
    /// (a spawned task or process) must be reclaimed by the settlement plane
    /// before it reports, never left running past `Unconfirmed`.
    #[must_use]
    pub fn new(
        completion: BoxFuture<'a, ToolExecutionResult>,
        settlement: BoxFuture<'a, ToolSettlement>,
    ) -> Self {
        Self {
            completion,
            settlement,
        }
    }

    /// The standard cooperative pattern for executors whose physical
    /// operation provably settles itself once it observes cancellation
    /// (Bash's kill+wait+reap ladder, the subagent Issue #191 machinery,
    /// native in-process tools, MCP's cancel-notification path).
    ///
    /// The operation lives in one shared ownership slot: the completion
    /// plane drives it before cancellation; once cancellation is observed,
    /// the settlement plane takes exclusive ownership and drives the same
    /// operation to its terminal end. An executor-honest
    /// [`ToolExecutionStatus::OutcomeUnknown`] result *is* unconfirmed
    /// settlement evidence: the executor ran its cancellation path to its
    /// end and still cannot prove terminality past the effect frontier.
    ///
    /// # Panics
    ///
    /// Panics if the operation slot lock is poisoned, or if the settlement
    /// plane is awaited after the operation has already left the shared
    /// ownership slot (a lifecycle-contract violation by the caller).
    #[must_use]
    pub fn settled_by_operation(
        operation: BoxFuture<'a, ToolExecutionResult>,
        cancellation: ExecutionCancellation,
    ) -> Self {
        let operation_cancellation = cancellation.clone();
        let operation = Box::pin(async move {
            if operation_cancellation.is_cancelled() {
                return terminal(ToolExecutionStatus::Cancelled {
                    reason: operation_cancellation.reason(),
                    phase: rustx_transcript::tools::types::ToolCancellationPhase::BeforeStart,
                });
            }
            operation.await
        });
        Self::settled_by_prepared_operation(operation, cancellation)
    }

    #[must_use]
    /// # Panics
    /// Polling the handle panics if the shared operation lock was poisoned or
    /// the caller tries to settle an operation after consuming completion.
    pub fn settled_by_prepared_operation(
        operation: BoxFuture<'a, ToolExecutionResult>,
        cancellation: ExecutionCancellation,
    ) -> Self {
        let operation: BoxFuture<'a, ToolExecutionResult> = Box::pin(async move {
            std::panic::AssertUnwindSafe(operation)
                .catch_unwind()
                .await
                .unwrap_or_else(|_| {
                    terminal(ToolExecutionStatus::OutcomeUnknown {
                        detail: "the tool operation panicked after execution began; its effects \
                                 cannot be confirmed"
                            .to_owned(),
                    })
                })
        });
        let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(operation)));
        let completion_slot = std::sync::Arc::clone(&slot);
        let completion: BoxFuture<'a, ToolExecutionResult> =
            Box::pin(futures_util::future::poll_fn(move |cx| {
                let mut guard = completion_slot.lock().expect("operation slot lock");
                let polled = match guard.as_mut() {
                    Some(operation) => operation.as_mut().poll(cx),
                    None => std::task::Poll::Pending,
                };
                if polled.is_ready() {
                    guard.take();
                }
                polled
            }));
        let settlement: BoxFuture<'a, ToolSettlement> = Box::pin(async move {
            cancellation.cancelled().await;
            let operation =
                slot.lock().expect("operation slot lock").take().expect(
                    "the settlement plane is awaited only while the operation is still owned",
                );
            let result = operation.await;
            match result.status {
                ToolExecutionStatus::OutcomeUnknown { detail } => {
                    ToolSettlement::Unconfirmed { detail }
                }
                _ => ToolSettlement::Confirmed(result),
            }
        });
        Self {
            completion,
            settlement,
        }
    }
}

pub struct ForegroundHandoff {
    pub budget: std::time::Duration,
    transferred: std::sync::atomic::AtomicBool,
}

impl ForegroundHandoff {
    #[must_use]
    pub fn new(budget: std::time::Duration) -> Self {
        Self {
            budget,
            transferred: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn record_transfer(&self) {
        self.transferred
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub fn transferred(&self) -> bool {
        self.transferred.load(std::sync::atomic::Ordering::Acquire)
    }
}

pub struct InvocationOutcome {
    pub result: ToolExecutionResult,
    pub facts: Vec<InvocationFact>,
    pub physical_settlement: Option<ToolSettlementCertainty>,
    pub control_failure: Option<String>,
}

enum Winner {
    Cancellation(ToolCancellationCause),
    Deadline(ToolDeadlineKind),
    Physical(ToolExecutionResult),
}

struct Progress<'a> {
    downstream: &'a dyn ProgressReporter,
    clock: &'a dyn MonotonicClock,
    liveness: Option<(std::time::Duration, tokio::sync::watch::Sender<u64>)>,
}

impl ProgressReporter for Progress<'_> {
    fn report(&self, progress: ToolProgress) {
        // Stamp genuine executor evidence before any observer can delay it.
        if let Some((_, sender)) = &self.liveness {
            sender.send_replace(self.clock.now_millis());
        }
        self.downstream
            .report(rustx_transcript::tools::limits::bound_tool_progress(
                progress,
            ));
    }
}

pub struct ForegroundRun<'a> {
    progress: Progress<'a>,
    trigger: ExecutionCancellationTrigger,
    cancellation: ExecutionCancellation,
    ancestor: ExecutionCancellation,
    hard_deadline: Option<u64>,
    registration: rustx_transcript::tools::deadline::ForegroundPolicy,
    handoff: Option<&'a ForegroundHandoff>,
    on_control_failure: Option<&'a (dyn Fn(&str) + Send + Sync)>,
    #[cfg(any(test, feature = "test-support"))]
    cancellation_won: Option<&'a (dyn Fn() + Send + Sync)>,
    #[cfg(any(test, feature = "test-support"))]
    completion_won: Option<&'a (dyn Fn() + Send + Sync)>,
}

impl<'a> ForegroundRun<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn arm(
        clock: &'a dyn MonotonicClock,
        policy: ToolExecutionDeadlinePolicy,
        registration: rustx_transcript::tools::deadline::ForegroundPolicy,
        handoff: Option<&'a ForegroundHandoff>,
        on_control_failure: Option<&'a (dyn Fn(&str) + Send + Sync)>,
        progress_capability: ToolProgressCapability,
        downstream: &'a dyn ProgressReporter,
        ancestor: ExecutionCancellation,
        code_mode: bool,
    ) -> Self {
        let ingress = tokio::time::Instant::now();
        let started = clock.now_millis();
        let policy = registration.resolve(policy);
        let hard_deadline = ((handoff.is_none() || policy.explicit_cap().is_some()) && !code_mode)
            .then(|| policy.hard_deadline_millis(started));
        let idle = policy.effective_idle_liveness(progress_capability);

        let progress = Progress {
            downstream,
            clock,
            liveness: idle.map(|duration| (duration, tokio::sync::watch::Sender::new(started))),
        };

        let (trigger, mut cancellation) = ancestor.child_execution();
        if let Some(deadline) = hard_deadline {
            cancellation = cancellation.with_hard_deadline(
                ingress + std::time::Duration::from_millis(deadline.saturating_sub(started)),
            );
        }

        Self {
            progress,
            trigger,
            cancellation,
            ancestor,
            hard_deadline,
            registration,
            handoff,
            on_control_failure,
            #[cfg(any(test, feature = "test-support"))]
            cancellation_won: None,
            #[cfg(any(test, feature = "test-support"))]
            completion_won: None,
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_observers(
        mut self,
        deadline_armed: Option<&'a (dyn Fn(u64) + Send + Sync)>,
        cancellation_won: Option<&'a (dyn Fn() + Send + Sync)>,
        completion_won: Option<&'a (dyn Fn() + Send + Sync)>,
    ) -> Self {
        if let (Some(armed), Some(deadline)) = (deadline_armed, self.hard_deadline) {
            armed(deadline);
        }
        self.cancellation_won = cancellation_won;
        self.completion_won = completion_won;
        self
    }
    #[must_use]
    pub fn cancellation(&self) -> ExecutionCancellation {
        self.cancellation.clone()
    }
    #[must_use]
    pub fn progress(&self) -> &dyn ProgressReporter {
        &self.progress
    }
    #[allow(clippy::too_many_lines)]
    pub async fn settle(
        &self,
        handle: ToolExecutionHandle<'_>,
        descendants: Option<NativeChildScope>,
        terminality_failure: impl Fn() -> Option<String> + Send + Sync,
    ) -> InvocationOutcome {
        let hard_deadline = self.hard_deadline;
        let ancestor = &self.ancestor;
        let trigger = &self.trigger;
        let completion = handle.completion;
        let settlement = handle.settlement;
        tokio::pin!(completion);
        tokio::pin!(settlement);
        let hard_wait = async {
            match hard_deadline {
                Some(deadline) => self.progress.clock.wait_until_millis(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
        let idle_wait = async {
            let Some((idle, sender)) = &self.progress.liveness else {
                return std::future::pending::<()>().await;
            };
            let mut receiver = sender.subscribe();
            let mut observed = *receiver.borrow_and_update();
            loop {
                tokio::select! {
                    biased;
                    () = self.progress.clock.wait_until_millis(deadline_after(observed, *idle)) => {
                        let latest = *receiver.borrow_and_update();
                        if latest == observed { break; }
                        observed = latest;
                    },
                    changed = receiver.changed() => {
                        if changed.is_err() { std::future::pending::<()>().await; }
                        observed = *receiver.borrow_and_update();
                    },
                }
            }
        };
        let winner = tokio::select! {
            biased;
            () = ancestor.cancelled() => {
                let reason = ancestor.native_cause();
                #[cfg(any(test, feature="test-support"))]
                if let Some(hook) = self.cancellation_won { hook(); }
                Winner::Cancellation(reason)
            },
            () = hard_wait => Winner::Deadline(ToolDeadlineKind::Hard),
            () = idle_wait => {
                let kind = if hard_deadline.is_some_and(|deadline| self.progress.clock.now_millis() >= deadline) {
                    ToolDeadlineKind::Hard
                } else {
                    ToolDeadlineKind::Idle
                };
                Winner::Deadline(kind)
            },
            result = completion.as_mut() => {
                #[cfg(any(test, feature="test-support"))]
                if let Some(hook) = self.completion_won { hook(); }
                Winner::Physical(result)
            },
        };
        let mut facts = Vec::new();
        let cause = match winner {
            Winner::Physical(mut result) => {
                if let Some(reason) = terminality_failure() {
                    return failed_control(facts, reason);
                }
                if let ToolExecutionStatus::Cancelled { phase, .. } = &mut result.status {
                    *phase = ToolCancellationPhase::DuringExecution;
                }
                let physical_settlement =
                    (!self.handoff.is_some_and(ForegroundHandoff::transferred)).then_some({
                        if matches!(result.status, ToolExecutionStatus::OutcomeUnknown { .. }) {
                            ToolSettlementCertainty::Unconfirmed
                        } else {
                            ToolSettlementCertainty::Confirmed
                        }
                    });
                return InvocationOutcome {
                    result,
                    facts,
                    physical_settlement,
                    control_failure: None,
                };
            }
            Winner::Cancellation(cause) => cause,
            Winner::Deadline(kind) => {
                facts.push(rustx_transcript::tools::invocation::InvocationFact::Deadline { kind });
                ToolCancellationCause::Deadline(kind)
            }
        };
        trigger.cancel(cause);
        facts.push(
            rustx_transcript::tools::invocation::InvocationFact::CancellationRequested { cause },
        );
        let guard = deadline_after(
            self.progress.clock.now_millis(),
            TOOL_SETTLEMENT_CONTROL_GUARD,
        );
        let guard_wait = async {
            if self.registration.is_composite() {
                if let Some(scope) = descendants {
                    scope.drained().await;
                }
                self.progress
                    .clock
                    .wait_until_millis(deadline_after(
                        self.progress.clock.now_millis(),
                        TOOL_SETTLEMENT_CONTROL_GUARD,
                    ))
                    .await;
            } else {
                self.progress.clock.wait_until_millis(guard).await;
            }
        };
        let evidence = tokio::select! {
            biased;
            evidence = settlement.as_mut() => Some(evidence),
            () = guard_wait => None,
        };
        if let Some(reason) = terminality_failure() {
            return failed_control(facts, reason);
        }
        let (result, physical_settlement) = match evidence {
            Some(ToolSettlement::Confirmed(result))
                if self.handoff.is_some_and(ForegroundHandoff::transferred) =>
            {
                return InvocationOutcome {
                    result,
                    facts: Vec::new(),
                    physical_settlement: None,
                    control_failure: None,
                };
            }
            Some(ToolSettlement::Confirmed(mut result)) => {
                facts.push(
                    rustx_transcript::tools::invocation::InvocationFact::SettlementObserved {
                        certainty: ToolSettlementCertainty::Confirmed,
                    },
                );
                if matches!(result.status, ToolExecutionStatus::Cancelled { .. }) {
                    result.status = match cause {
                        ToolCancellationCause::Attempt(reason) => ToolExecutionStatus::Cancelled {
                            reason,
                            phase: ToolCancellationPhase::DuringExecution,
                        },
                        ToolCancellationCause::Deadline(_) => ToolExecutionStatus::TimedOut,
                    };
                }
                (result, ToolSettlementCertainty::Confirmed)
            }
            Some(ToolSettlement::Unconfirmed { detail }) => {
                facts.push(
                    rustx_transcript::tools::invocation::InvocationFact::SettlementObserved {
                        certainty: ToolSettlementCertainty::Unconfirmed,
                    },
                );
                (unknown(detail), ToolSettlementCertainty::Unconfirmed)
            }
            None => {
                let reason = "the executor's settlement control plane did not return within the guard window after the cancellation request; this is an executor settlement-contract violation, not proof about the physical operation".to_owned();
                if let Some(failed) = self.on_control_failure {
                    failed(&reason);
                    let _ = settlement.as_mut().await;
                }
                return failed_control(facts, reason);
            }
        };
        InvocationOutcome {
            result,
            facts,
            physical_settlement: Some(physical_settlement),
            control_failure: None,
        }
    }
}

fn failed_control(mut facts: Vec<InvocationFact>, reason: String) -> InvocationOutcome {
    facts.push(
        rustx_transcript::tools::invocation::InvocationFact::SettlementControlFailed {
            reason: reason.clone(),
        },
    );
    InvocationOutcome {
        result: unknown(reason.clone()),
        facts,
        physical_settlement: None,
        control_failure: Some(reason),
    }
}

fn unknown(detail: String) -> ToolExecutionResult {
    terminal(ToolExecutionStatus::OutcomeUnknown { detail })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cancellation::AgentCancellation;
    use rustx_transcript::runtime::{monotonic::ManualMonotonicClock, types::CancellationReason};
    use rustx_transcript::tools::deadline::ForegroundPolicy;

    struct NoProgress;
    impl ProgressReporter for NoProgress {
        fn report(&self, _: ToolProgress) {
            panic!("operation never reports progress");
        }
    }

    #[tokio::test]
    async fn cancellation_awaits_independent_settlement_without_polling_completion() {
        let owner = AgentCancellation::new(CancellationReason::UserRequested);
        let clock = ManualMonotonicClock::new();
        let run = ForegroundRun::arm(
            &clock,
            ToolExecutionDeadlinePolicy::default(),
            ForegroundPolicy::Leaf,
            None,
            None,
            ToolProgressCapability::None,
            &NoProgress,
            owner.execution_cancellation(),
            false,
        );
        let cancellation = run.cancellation();
        let (release, ready) = tokio::sync::oneshot::channel();
        let handle = ToolExecutionHandle::new(
            Box::pin(async { panic!("completion polled after cancellation") }),
            Box::pin(async move {
                cancellation.cancelled().await;
                ready.await.unwrap();
                ToolSettlement::Unconfirmed {
                    detail: "remote outcome unavailable".into(),
                }
            }),
        );
        owner.cancel();
        let pending = run.settle(handle, None, || None);
        tokio::pin!(pending);
        assert!(futures_util::poll!(pending.as_mut()).is_pending());
        release.send(()).unwrap();
        let outcome = pending.await;
        assert_eq!(
            outcome.physical_settlement,
            Some(ToolSettlementCertainty::Unconfirmed)
        );
        assert!(matches!(
            outcome.result.status,
            ToolExecutionStatus::OutcomeUnknown { .. }
        ));
        assert!(matches!(
            outcome.facts.as_slice(),
            [
                InvocationFact::CancellationRequested { .. },
                InvocationFact::SettlementObserved {
                    certainty: ToolSettlementCertainty::Unconfirmed
                }
            ]
        ));
    }
}

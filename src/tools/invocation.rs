//! Caller-independent foreground execution and physical settlement authority.
//!
//! Fixed callers submit through one native leaf boundary. Their orchestration
//! and publication remain outside the driver.

mod bash;
pub(crate) use bash::{BashHandoff, dispatch_bash, is_native_bash, resolve_background};
mod leaf;
mod programmatic;

pub(crate) use leaf::{
    FixedLeafArguments, InvocationControlFailure, LeafInvocationError, LeafInvocationEvent,
    NativeInvocationScope, WorkflowBashIo, invoke_fixed_leaf,
};
pub(crate) use programmatic::ProgrammaticInvocationScope;
pub(crate) use programmatic::{ProgrammaticOutput, ProgrammaticResultContent};

use crate::runtime::MonotonicClock;
use crate::tools::deadline::{
    TOOL_SETTLEMENT_CONTROL_GUARD, ToolCancellationCause, ToolDeadlineKind,
    ToolExecutionDeadlinePolicy, ToolProgressCapability, ToolSettlementCertainty, deadline_after,
};
use crate::tools::executor::{
    ProgressReporter, ToolExecutionContext, ToolExecutor, ToolSettlement,
};
use crate::tools::types::{
    ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolProgress,
};

/// Attempt-frozen native invocation resources. They confer neither canonical
/// history mutation nor model-call authority on a fixed-program caller.
#[derive(Clone)]
pub(crate) struct NativeInvocationServices {
    pub task: Option<std::sync::Arc<crate::runtime::permission::PermissionTaskEvidence>>,
    pub lifecycle: crate::agent::AttemptLifecycle,
    pub runtime: crate::tools::runtime::ConversationToolRuntime,
    pub clock: std::sync::Arc<dyn MonotonicClock>,
    pub leaf_policy: ToolExecutionDeadlinePolicy,
    pub execution: crate::runtime::interaction::InteractionExecution,
    pub descendants: NativeChildScope,
}

/// Local ownership accounting only: no outcomes, graph or physical execution.
/// A composite's control guard starts after these native owners have drained.
#[derive(Clone)]
pub(crate) struct NativeChildScope(tokio::sync::watch::Sender<usize>);

impl Default for NativeChildScope {
    fn default() -> Self {
        Self(tokio::sync::watch::Sender::new(0))
    }
}

impl NativeChildScope {
    #[cfg(test)]
    pub(crate) fn active_for_test(&self) -> usize {
        *self.0.borrow()
    }

    #[cfg(test)]
    pub(crate) async fn drained_for_test(&self) {
        self.drained().await;
    }
    pub(crate) fn enter(&self) -> NativeChildLease {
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

pub(crate) struct NativeChildLease(NativeChildScope);
impl Drop for NativeChildLease {
    fn drop(&mut self) {
        self.0.0.send_modify(|active| *active -= 1);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Review {
    ModeCleared,
    HumanApproved,
}

pub(crate) enum Authorization {
    Granted(Review),
    Stopped(ToolExecutionResult),
}

pub(crate) fn resource_permission(
    prepared: &crate::tools::executor::PreparedInvocation,
    subagent: Option<&crate::runtime::subagent::NativeExecutionContext>,
    mode: crate::runtime::permission::ExecutionPermissionMode,
) -> crate::runtime::permission::ResourcePermissionValue {
    let mut permission_arguments = prepared.invocation.arguments.clone();
    // `send_message` authorizes against durable agent_id; bind it to the
    // named profile used by frozen resource_permission_targets first.
    if prepared.invocation.tool_name == crate::tools::native::agents::NAMES[1]
        && let Some(agent_id) = permission_arguments
            .get("agent_id")
            .and_then(serde_json::Value::as_str)
        && let Ok(parsed) = crate::runtime::identity::AgentId::parse(agent_id)
        && let Some(name) = subagent.and_then(|context| context.named_agent_for_id(&parsed))
        && let Some(object) = permission_arguments.as_object_mut()
    {
        object.insert("agent".into(), serde_json::Value::String(name));
    }
    crate::runtime::permission::effective_invocation_resource_permission(
        prepared.resource_permissions,
        &prepared.resource_permission_targets,
        &permission_arguments,
        mode,
    )
}

impl Review {
    fn authorize_child(
        self,
        permission: crate::runtime::permission::ResourcePermissionValue,
    ) -> Authorization {
        use crate::runtime::permission::ResourcePermissionValue;
        let reason = match permission {
            ResourcePermissionValue::Deny => "This resource is denied by the active policy.",
            ResourcePermissionValue::Ask if self != Self::HumanApproved => {
                "Human approval of the entire codemode input is required for this resource. Request approval with an outer elevation_reason. Earlier actions may already have taken effect."
            }
            _ => return Authorization::Granted(self),
        };
        Authorization::Stopped(terminal(ToolExecutionStatus::Denied {
            reason: reason.into(),
        }))
    }
}

/// One permission gate over immutable, already prepared invocation facts.
/// The interaction response has no replacement argument or selector channel.
pub(crate) async fn authorize(
    lifecycle: &crate::agent::lifecycle::AttemptLifecycle,
    view: &crate::agent::lifecycle::PreToolView<'_>,
    cancellation: &crate::runtime::cancellation::ExecutionCancellation,
) -> Result<Authorization, crate::runtime::interaction::InteractionFailure> {
    use crate::agent::lifecycle::PreToolDecision;
    use crate::runtime::interaction::{ApprovalDecision, InteractionOutcome, InteractionResponse};
    let cancelled = || terminal(cancellation.native_status(ToolCancellationPhase::BeforeStart));
    if cancellation.is_cancelled() {
        return Ok(Authorization::Stopped(cancelled()));
    }
    let policy = lifecycle.pre_tool_policy();
    // Await evaluate to completion so Automatic Review can cancel and settle
    // its Auxiliary worker before this future returns Cancelled. Racing the
    // signal here would drop the review join and orphan conversation-general
    // capacity while a sibling already started.
    let raw = policy.evaluate(view, cancellation).await;
    if cancellation.is_cancelled() {
        return Ok(Authorization::Stopped(cancelled()));
    }
    let decision = raw.unwrap_or_else(|error| PreToolDecision::Deny {
        reason: format!("pre-tool policy failed closed: {}", error.message),
    });
    let reason = match decision {
        PreToolDecision::Allow => return Ok(Authorization::Granted(Review::ModeCleared)),
        PreToolDecision::Deny { reason } => reason,
        PreToolDecision::Ask { reason } => {
            let response = lifecycle
                .request_approval(
                    view.execution.clone(),
                    view.approval_facts(lifecycle.approval_mode(), reason),
                    cancellation.clone(),
                )
                .await;
            if cancellation.is_cancelled() {
                return Ok(Authorization::Stopped(cancelled()));
            }
            match response {
                Ok(InteractionOutcome::DeadlineExpired { .. }) => {
                    return Ok(Authorization::Stopped(terminal(
                        ToolExecutionStatus::TimedOut,
                    )));
                }
                Ok(InteractionOutcome::Responded {
                    response:
                        InteractionResponse::Approval {
                            decision: ApprovalDecision::Allow,
                        },
                }) => return Ok(Authorization::Granted(Review::HumanApproved)),
                Ok(InteractionOutcome::Responded {
                    response:
                        InteractionResponse::Approval {
                            decision: ApprovalDecision::Deny { reason },
                        },
                }) => reason,
                Ok(InteractionOutcome::Responded { .. }) => {
                    "approval interaction returned a mismatched response".into()
                }
                Ok(InteractionOutcome::Cancelled { reason }) => {
                    return Ok(Authorization::Stopped(terminal(
                        ToolExecutionStatus::Cancelled {
                            reason,
                            phase: ToolCancellationPhase::BeforeStart,
                        },
                    )));
                }
                Err(failure) if failure.is_unavailable() => {
                    "interaction provider unavailable; approval failed closed".into()
                }
                Err(failure) => return Err(failure),
            }
        }
    };
    Ok(Authorization::Stopped(terminal(
        ToolExecutionStatus::Denied { reason },
    )))
}

pub(crate) fn terminal(status: ToolExecutionStatus) -> ToolExecutionResult {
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

pub use rustx_types::tools::invocation::{InvocationFact, NativeInvocationFact};

/// Frozen policy and clock authority for one foreground invocation.
pub(crate) struct ForegroundInvocation<'a> {
    pub clock: &'a dyn MonotonicClock,
    pub policy: ToolExecutionDeadlinePolicy,
    pub registration: crate::tools::deadline::ForegroundPolicy,
    pub handoff: Option<&'a ForegroundHandoff>,
    pub on_control_failure: Option<&'a (dyn Fn(&str) + Send + Sync)>,
    #[cfg(test)]
    pub deadline_armed: Option<&'a (dyn Fn(u64) + Send + Sync)>,
    #[cfg(test)]
    pub cancellation_won: Option<&'a (dyn Fn() + Send + Sync)>,
    #[cfg(test)]
    pub completion_won: Option<&'a (dyn Fn() + Send + Sync)>,
}

/// A foreground budget and its durable ownership-transfer proof. The
/// transferred operation has no foreground physical settlement yet.
pub(crate) struct ForegroundHandoff {
    pub budget: std::time::Duration,
    transferred: std::sync::atomic::AtomicBool,
}

impl ForegroundHandoff {
    pub(crate) fn new(budget: std::time::Duration) -> Self {
        Self {
            budget,
            transferred: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn record_transfer(&self) {
        self.transferred
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn transferred(&self) -> bool {
        self.transferred.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Execution status and physical certainty are independent owner-produced facts.
pub(crate) struct InvocationOutcome {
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
    liveness: Option<tokio::sync::watch::Sender<u64>>,
}

impl ProgressReporter for Progress<'_> {
    fn report(&self, progress: ToolProgress) {
        // Stamp genuine executor evidence before any observer can delay it.
        if let Some(sender) = &self.liveness {
            sender.send_replace(self.clock.now_millis());
        }
        self.downstream
            .report(crate::tools::limits::bound_tool_progress(progress));
    }
}

impl ForegroundInvocation<'_> {
    /// The caller has committed its start frontier. Construction and the first
    /// operation poll still independently reject observable cancellation.
    #[allow(clippy::too_many_lines)] // Keep the single arbitration/settlement state machine linear.
    pub(crate) async fn execute(
        &self,
        executor: &dyn ToolExecutor,
        invocation: ToolInvocation,
        progress_capability: ToolProgressCapability,
        context: ToolExecutionContext<'_>,
    ) -> InvocationOutcome {
        let code_control = context.code_mode.map(|code| code.control_failure);
        let programmatic = context.programmatic_output;
        let descendants = context
            .native
            .as_ref()
            .map(|services| services.descendants.clone());
        let ingress = tokio::time::Instant::now();
        let started = self.clock.now_millis();
        let policy = self.registration.resolve(self.policy);
        // The handoff budget covers the foreground wait. Ownership commit
        // can still be in progress after that budget expires.
        let hard_deadline = (self.handoff.is_none() && context.code_mode.is_none())
            .then(|| policy.hard_deadline_millis(started));
        #[cfg(test)]
        if let (Some(armed), Some(hard_deadline)) = (self.deadline_armed, hard_deadline) {
            armed(hard_deadline);
        }
        let idle = policy.effective_idle_liveness(progress_capability);
        let (sender, mut receiver) = tokio::sync::watch::channel(started);
        let progress = Progress {
            downstream: context.progress,
            clock: self.clock,
            liveness: idle.map(|_| sender),
        };
        let ancestor = context.cancellation.clone();
        let (trigger, mut cancellation) = ancestor.child_execution();
        if let Some(deadline) = hard_deadline {
            cancellation = cancellation.with_hard_deadline(
                ingress + std::time::Duration::from_millis(deadline.saturating_sub(started)),
            );
        }
        let context = context.reborrow(cancellation, &progress);
        let handle = crate::tools::executor::start_tool_execution(executor, invocation, context);
        let completion = handle.completion;
        let settlement = handle.settlement;
        tokio::pin!(completion);
        tokio::pin!(settlement);
        let hard_wait = async {
            match hard_deadline {
                Some(deadline) => self.clock.wait_until_millis(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
        let idle_wait = async {
            let Some(idle) = idle else {
                return std::future::pending::<()>().await;
            };
            let mut observed = *receiver.borrow_and_update();
            loop {
                tokio::select! {
                    biased;
                    () = self.clock.wait_until_millis(deadline_after(observed, idle)) => {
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
        // Sole terminal winner: cancellation, hard, idle, physical completion.
        // The pinned settlement plane retains operation ownership after select.
        let winner = tokio::select! {
            biased;
            () = ancestor.cancelled() => {
                let reason = ancestor.native_cause();
                #[cfg(test)]
                if let Some(hook) = self.cancellation_won { hook(); }
                Winner::Cancellation(reason)
            },
            () = hard_wait => Winner::Deadline(ToolDeadlineKind::Hard),
            () = idle_wait => {
                // Biased polling is not an atomic clock cut: time can advance
                // after the hard future returned Pending, before idle is polled.
                // Commit deadline priority from one current logical-clock read.
                let kind = if hard_deadline.is_some_and(|deadline| self.clock.now_millis() >= deadline) {
                    ToolDeadlineKind::Hard
                } else {
                    ToolDeadlineKind::Idle
                };
                Winner::Deadline(kind)
            },
            result = completion.as_mut() => {
                #[cfg(test)]
                if let Some(hook) = self.completion_won { hook(); }
                Winner::Physical(result)
            },
        };
        let mut facts = Vec::new();
        let cause = match winner {
            Winner::Physical(mut result) => {
                if let Some(reason) = code_control.and_then(std::sync::OnceLock::get)
                    .or_else(|| programmatic.and_then(crate::tools::invocation::programmatic::ProgrammaticOutput::terminality_failure)) {
                    return failed_control(facts, reason.clone());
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
                facts.push(InvocationFact::Deadline { kind });
                ToolCancellationCause::Deadline(kind)
            }
        };
        trigger.cancel(cause);
        facts.push(InvocationFact::CancellationRequested { cause });
        let guard = deadline_after(self.clock.now_millis(), TOOL_SETTLEMENT_CONTROL_GUARD);
        let guard_wait = async {
            if self.registration.is_composite() {
                if let Some(scope) = descendants {
                    scope.drained().await;
                }
                // Once native child ownership is gone, the composite's
                // own control plane has the same finite guard as a leaf.
                self.clock
                    .wait_until_millis(deadline_after(
                        self.clock.now_millis(),
                        TOOL_SETTLEMENT_CONTROL_GUARD,
                    ))
                    .await;
            } else {
                self.clock.wait_until_millis(guard).await;
            }
        };
        let evidence = tokio::select! {
            biased;
            evidence = settlement.as_mut() => Some(evidence),
            () = guard_wait => None,
        };
        if let Some(reason) = code_control.and_then(std::sync::OnceLock::get).or_else(|| {
            programmatic.and_then(
                crate::tools::invocation::programmatic::ProgrammaticOutput::terminality_failure,
            )
        }) {
            return failed_control(facts, reason.clone());
        }
        let (result, physical_settlement) = match evidence {
            Some(ToolSettlement::Confirmed(result))
                if self.handoff.is_some_and(ForegroundHandoff::transferred) =>
            {
                // Transfer won before the foreground requested cancellation.
                // The job owns the process, so there is no foreground stop or
                // physical settlement to record.
                return InvocationOutcome {
                    result,
                    facts: Vec::new(),
                    physical_settlement: None,
                    control_failure: None,
                };
            }
            Some(ToolSettlement::Confirmed(mut result)) => {
                facts.push(InvocationFact::SettlementObserved {
                    certainty: ToolSettlementCertainty::Confirmed,
                });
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
                facts.push(InvocationFact::SettlementObserved {
                    certainty: ToolSettlementCertainty::Unconfirmed,
                });
                (unknown(detail), ToolSettlementCertainty::Unconfirmed)
            }
            None => {
                let reason = "the executor's settlement control plane did not return within the guard window after the cancellation request; this is an executor settlement-contract violation, not proof about the physical operation".to_owned();
                if let Some(failed) = self.on_control_failure {
                    failed(&reason);
                    // Keep the original owner and its permits until local cleanup
                    // returns. The already-raised control failure is absorbing.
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
    facts.push(InvocationFact::SettlementControlFailed {
        reason: reason.clone(),
    });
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

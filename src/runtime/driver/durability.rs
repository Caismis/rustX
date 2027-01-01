use super::attempt::{NativeAttemptOutcome, NativeAttemptSettlement};
use super::{
    ConversationObservation, CoordinatorState, DurableOperation, RuntimeInner, SessionDriver, Weak,
};
use crate::runtime::AttemptId;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct AdmissionRetryBudget {
    pub(super) select_retry_used: bool,
    pub(super) adopt_retry_used: bool,
}

impl AdmissionRetryBudget {
    pub(super) fn try_consume(&mut self, operation: DurableOperation) -> bool {
        let used = match operation {
            DurableOperation::SelectPendingBatch => &mut self.select_retry_used,
            DurableOperation::AdoptPendingBatch => &mut self.adopt_retry_used,
            _ => unreachable!("only transient operations have an admission retry budget"),
        };
        if *used {
            false
        } else {
            *used = true;
            true
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingDurabilityRetry {
    pub(super) operation: DurableOperation,
    pub(super) diagnostic: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AdmissionDurabilityCycle {
    pub(super) budget: AdmissionRetryBudget,
    pub(super) pending_retry: Option<PendingDurabilityRetry>,
}

pub(super) struct BackgroundFailureSink {
    pub(super) inner: Weak<RuntimeInner>,
}

impl rustx_transcript::tools::background::BackgroundDurabilityFailureSink
    for BackgroundFailureSink
{
    fn terminal_publication_failed(
        &self,
        execution_id: &crate::runtime::identity::ToolExecutionId,
        diagnostic: String,
    ) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        #[cfg(test)]
        let background_failure_gate = inner
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.background_failure_gate.clone());
        #[cfg(test)]
        if let Some(gate) = background_failure_gate {
            gate.enter();
        }
        let mut state = inner.lock_state();
        inner.record_durability_failure(
            &mut state,
            DurableOperation::BackgroundTerminalPublication,
            format!("background execution {execution_id}: {diagnostic}"),
        );
    }
}

pub(super) struct SubagentFailureSink {
    pub(super) inner: Weak<RuntimeInner>,
}

impl crate::runtime::subagent::SubagentDurabilityFailureSink for SubagentFailureSink {
    fn terminal_publication_failed(
        &self,
        subagent_id: &crate::runtime::identity::SubagentId,
        diagnostic: &str,
    ) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut state = inner.lock_state();
        inner.record_durability_failure(
            &mut state,
            DurableOperation::SubagentTerminalPublication,
            format!("subagent {subagent_id}: {diagnostic}"),
        );
        drop(state);
        #[cfg(test)]
        let gate = inner
            .probe
            .lock()
            .expect("probe lock")
            .as_ref()
            .and_then(|probe| probe.subagent_failure_published_gate.clone());
        #[cfg(test)]
        if let Some(gate) = gate {
            gate.enter();
        }
    }
}

impl RuntimeInner {
    pub(super) fn durability_failure_diagnostic(&self) -> Option<String> {
        self.durability_gate
            .failure()
            .map(|failure| failure.diagnostic)
    }

    pub(super) fn record_durability_failure(
        &self,
        state: &mut CoordinatorState,
        operation: DurableOperation,
        diagnostic: String,
    ) {
        if !operation.is_transient() {
            self.commit_failure_and_observe(operation, diagnostic);
            return;
        }
        if self.durability_gate.is_failed() {
            return;
        }
        let unretried_diagnostic = {
            let cycle = &mut state.foreground.admission_durability_cycle;
            if cycle.budget.try_consume(operation) {
                cycle.pending_retry = Some(PendingDurabilityRetry {
                    operation,
                    diagnostic,
                });
                None
            } else {
                Some(diagnostic)
            }
        };
        if let Some(diagnostic) = unretried_diagnostic {
            self.commit_failure_and_observe(operation, diagnostic);
        } else {
            self.observe(ConversationObservation::DurableFailure);
            self.wake.notify.notify_one();
        }
    }

    /// Poisons the foreground when the attempt task identified by
    /// `attempt_id` unwound before returning the conversation state: the
    /// slot becomes `Poisoned` (blocking all future admission, publication,
    /// and `claim_idle`), the absorbing `DurabilityFailed` fact is recorded,
    /// and every waiter is notified so drain can finish instead of hanging
    /// on a phantom owner (Issue #606).
    pub(super) fn poison_foreground_for_task(&self, attempt_id: &AttemptId) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owns = matches!(
            state.foreground.slot.as_attempt(),
            Some(current) if current.attempt_id == *attempt_id
        );
        if !owns {
            return;
        }
        if state.foreground.slot.poison() {
            state.foreground.latest_settlement = Some(NativeAttemptSettlement {
                ordinal: state.foreground.admitted_attempts,
                attempt_id: attempt_id.clone(),
                outcome: NativeAttemptOutcome::RuntimeFailed,
            });
            if let Some(fanout) = self.pending.get() {
                fanout.child_settled();
            }
            self.commit_failure_and_observe(
                DurableOperation::CanonicalCommit,
                format!(
                    "the attempt task {attempt_id} exited without returning the conversation state"
                ),
            );
        }
        drop(state);
        self.settlement.notify_waiters();
        self.wake.notify.notify_one();
    }

    pub(super) fn commit_failure_and_observe(
        &self,
        operation: DurableOperation,
        diagnostic: String,
    ) {
        let _ = self.durability_gate.commit_failure(operation, diagnostic);
    }

    pub(super) fn record_durability_success(
        state: &mut CoordinatorState,
        operation: DurableOperation,
    ) {
        if let Some(pending_retry) = &mut state.foreground.admission_durability_cycle.pending_retry
            && pending_retry.operation == operation
        {
            state.foreground.admission_durability_cycle.pending_retry = None;
        }
    }

    pub(super) fn complete_admission_cycle(state: &mut CoordinatorState) {
        state.foreground.admission_durability_cycle.budget = AdmissionRetryBudget::default();
        state.foreground.admission_durability_cycle.pending_retry = None;
    }
}

impl SessionDriver {
    #[cfg(test)]
    pub(crate) fn durability_failure(
        &self,
    ) -> Option<rustx_transcript::runtime::types::DurabilityFailure> {
        self.inner.durability_gate.failure()
    }
}

#[cfg(test)]
mod tests;

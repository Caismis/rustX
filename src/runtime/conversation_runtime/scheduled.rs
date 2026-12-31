use super::{Arc, ConversationRuntime, RuntimeInner};
use crate::runtime::workflow::scheduled::lifecycle::{
    ClaimedScheduledWorkflow, ScheduledWorkflowStartId,
};

impl ConversationRuntime {
    pub(crate) fn scheduled_wake(&self) -> Arc<tokio::sync::Notify> {
        self.inner.mailbox.wake()
    }
}

pub(crate) struct ScheduledReservation {
    pub(crate) start: crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStart,
    pub(crate) recovered_writer: bool,
    pub(crate) resources: Arc<crate::runtime::RuntimeResourceSnapshot>,
    pub(crate) model: crate::model::session::SessionModelConfig,
    pub(crate) approval: crate::runtime::ApprovalMode,
    pub(crate) owner: String,
    pub(crate) cancellation: Arc<super::ScheduledCancellation>,
    pub(crate) admission: crate::runtime::types::LifecycleAdmission,
}

pub(crate) struct ScheduledSnapshot {
    pub(crate) resources: Arc<crate::runtime::RuntimeResourceSnapshot>,
    pub(crate) model: crate::model::session::SessionModelConfig,
    pub(crate) approval: crate::runtime::ApprovalMode,
}

pub(crate) enum ScheduledClaim {
    Claimed {
        claim: Box<ClaimedScheduledWorkflow>,
        lease: crate::capabilities::AttemptCapabilityLease,
        auxiliary_invocation: Box<crate::model::ResolvedModelInvocation>,
    },
    Stale,
    /// The runtime stopped running or the cancellation signal fired before
    /// the Claim committed; the caller just retires its owner.
    Refused,
}

pub(crate) struct ScheduledOwnerProbe {
    pub(crate) graph_finished: bool,
    pub(crate) recovered_writer: bool,
    pub(crate) settlement_wake: Arc<tokio::sync::Notify>,
}

impl RuntimeInner {
    pub(crate) fn reserve_scheduled_start(&self) -> Option<ScheduledReservation> {
        use crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowState;
        let mut state = self.lock_state();
        state.foreground.scheduled_retry_at = None;
        if state.config.configuration_commit_waiting {
            state.config.configuration_admission_deferred = true;
            self.wake.eligibility.notify_one();
            return None;
        }
        if !self.lifecycle.is_running()
            || state.foreground.slot.is_foreground_active()
            || state.foreground.manual_tail.is_unreaped()
            || self.durability_gate.is_failed()
            || self.store.admission_stopped().unwrap_or(true)
        {
            return None;
        }
        let binding = self.tool_runtime.schedule().binding().cloned()?;
        let pending = self
            .tool_runtime
            .sqlite_store()
            .scheduled_workflow_pending(256)
            .ok()?;
        let recovered = pending
            .iter()
            .find(|head| matches!(head.state, ScheduledWorkflowState::Claimed { .. }))
            .cloned();
        if recovered.is_none() && !matches!(self.mailbox.select_idle_batch(), Ok(None)) {
            return None;
        }
        let next = recovered.or_else(|| {
            self.scheduled_executor
                .next_accepted(pending, &mut state.foreground.scheduled_retry_at)
        })?;
        if next.binding != binding {
            return None;
        }
        if matches!(next.state, ScheduledWorkflowState::Accepted { .. })
            && let Some(gate) = self.membership_gate.get()
            && gate.pending()
        {
            gate.requested.notify_one();
            return None;
        }
        let start = self
            .tool_runtime
            .sqlite_store()
            .scheduled_workflow_get(&next.id)
            .ok()??;
        let resources = state.config.resources.clone();
        let model = state.config.model.config().clone();
        let approval = state.config.effective_approval_mode;
        let owner = format!("scheduled:{}", uuid::Uuid::now_v7());
        let cancellation = super::ScheduledCancellation::new();
        let recovered_writer = matches!(next.state, ScheduledWorkflowState::Claimed { .. });
        let claimed = state
            .foreground
            .slot
            .start_scheduled(super::foreground::CurrentScheduled {
                id: next.id.clone(),
                owner: owner.clone(),
                cancellation: cancellation.clone(),
                graph_finished: recovered_writer,
                recovered_writer,
                settlement_wake: Arc::default(),
            });
        debug_assert!(claimed, "foreground idleness proven under this lock");
        let admission = self
            .lifecycle
            .try_enter_running()
            .expect("native scheduled admission owns coordinator fence");
        Some(ScheduledReservation {
            start,
            recovered_writer,
            resources,
            model,
            approval,
            owner,
            cancellation,
            admission,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn claim_scheduled_start(
        &self,
        id: &ScheduledWorkflowStartId,
        contract: &crate::runtime::workflow::scheduled::PinnedScheduledWorkflow,
        snapshot: &ScheduledSnapshot,
        owner: &str,
        cancellation: &Arc<super::ScheduledCancellation>,
        acquire_lease: impl FnOnce() -> crate::capabilities::AttemptCapabilityLease,
    ) -> Result<ScheduledClaim, String> {
        let state = self.lock_state();
        if !self.lifecycle.is_running() || cancellation.signal.is_cancelled() {
            return Ok(ScheduledClaim::Refused);
        }
        if !Arc::ptr_eq(&snapshot.resources, &state.config.resources)
            || state.config.model.config() != &snapshot.model
            || state.config.effective_approval_mode != snapshot.approval
        {
            return Ok(ScheduledClaim::Stale);
        }
        let auxiliary_invocation = state
            .config
            .model
            .snapshot()
            .map_err(|error| error.to_string())?
            .summary_invocation()
            .clone();
        let lease = acquire_lease();
        let claim = self
            .lifecycle
            .with_running_commit(|| {
                self.tool_runtime.sqlite_store().scheduled_workflow_claim(
                    id,
                    contract,
                    owner,
                    self.clock.now(),
                )
            })
            .map_err(|e| format!("scheduled Claim lifecycle: {e:?}"))?
            .map_err(|e| e.to_string())?;
        Ok(
            claim.map_or(ScheduledClaim::Refused, |claim| ScheduledClaim::Claimed {
                claim: Box::new(claim),
                lease,
                auxiliary_invocation: Box::new(auxiliary_invocation),
            }),
        )
    }

    /// The exact-owner slot release, the settlement wake, and the admission
    /// worker wake, sequenced exactly once per native owner.
    pub(crate) fn finish_scheduled(&self, owner: &str) {
        self.lock_state().foreground.slot.finish_scheduled(owner);
        self.settlement.notify_waiters();
        self.mailbox.wake().notify_one();
    }

    pub(crate) fn probe_scheduled_owner(
        &self,
        id: &ScheduledWorkflowStartId,
    ) -> Option<ScheduledOwnerProbe> {
        let state = self.lock_state();
        Self::probe_scheduled_owner_locked(&state, id)
    }

    pub(crate) fn reconcile_scheduled<R>(
        &self,
        id: &ScheduledWorkflowStartId,
        ownerless: impl FnOnce() -> R,
    ) -> (Option<ScheduledOwnerProbe>, Option<R>) {
        let state = self.lock_state();
        if let Some(probe) = Self::probe_scheduled_owner_locked(&state, id) {
            return (Some(probe), None);
        }
        let result = ownerless();
        drop(state);
        (None, Some(result))
    }

    fn probe_scheduled_owner_locked(
        state: &super::CoordinatorState,
        id: &ScheduledWorkflowStartId,
    ) -> Option<ScheduledOwnerProbe> {
        state
            .foreground
            .slot
            .as_scheduled()
            .filter(|owner| &owner.id == id)
            .map(|owner| ScheduledOwnerProbe {
                graph_finished: owner.graph_finished,
                recovered_writer: owner.recovered_writer,
                settlement_wake: owner.settlement_wake.clone(),
            })
    }

    pub(crate) fn mark_scheduled_graph_finished(&self, owner: &str) {
        if let Some(current) = self
            .lock_state()
            .foreground
            .slot
            .as_scheduled_mut()
            .filter(|current| current.owner == owner)
        {
            current.graph_finished = true;
        }
    }

    pub(crate) fn cancel_scheduled_owner(&self, id: &ScheduledWorkflowStartId) {
        if let Some(current) = self
            .lock_state()
            .foreground
            .slot
            .as_scheduled()
            .filter(|owner| &owner.id == id)
        {
            current
                .cancellation
                .cancel(crate::runtime::types::CancellationReason::UserRequested);
        }
    }

    pub(crate) fn scheduled_snapshot(&self) -> ScheduledSnapshot {
        let state = self.lock_state();
        ScheduledSnapshot {
            resources: state.config.resources.clone(),
            model: state.config.model.config().clone(),
            approval: state.config.effective_approval_mode,
        }
    }
}

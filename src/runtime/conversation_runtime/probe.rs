#[cfg(test)]
use super::{
    AgentId, Arc, ConversationId, ConversationRuntimeError, DurableOperation, MessageBlock,
    MessageId, Mutex, PendingObservations, RuntimeBootstrapError, RuntimeBootstrapSnapshot,
    RuntimeConversationConfig, Weak,
};
use super::{ConversationRuntime, RuntimeInner};

#[cfg(test)]
#[derive(Debug, Default)]
#[allow(clippy::struct_field_names)]
pub(crate) struct CoordinatorProbe {
    pub(crate) activity_capture_gate: Option<Arc<Gate>>,
    pub(crate) title_source_reads: Option<Arc<std::sync::atomic::AtomicUsize>>,
    pub(crate) fail_configuration_record: bool,
    pub(crate) admission_gate: Option<Arc<Gate>>,
    /// Signals only after admission proves the coordinator lock is held by
    /// a competitor. Consumed once, immediately before normal lock acquisition.
    pub(crate) admission_contended: Option<Arc<tokio::sync::Notify>>,
    pub(crate) admission_committed_gate: Option<Arc<Gate>>,
    pub(crate) attempt_execution_gate: Option<Arc<Gate>>,
    /// Signals only after model selection proves the coordinator lock is held
    /// by a competitor. Consumed once before normal lock acquisition.
    pub(crate) selection_contended: Option<Arc<tokio::sync::Notify>>,
    pub(crate) selection_locked_gate: Option<Arc<Gate>>,
    pub(crate) selection_commit_gate: Option<Arc<Gate>>,
    pub(crate) settlement_gate: Option<Arc<Gate>>,
    pub(crate) scheduled_settlement_gate: Option<Arc<Gate>>,
    pub(crate) scheduled_awaiting_proof_gate: Option<Arc<Gate>>,
    pub(crate) before_restore_gate: Option<Arc<Gate>>,
    pub(crate) activation_gate: Option<Arc<Gate>>,
    pub(crate) manual_compaction_settlement_gate: Option<Arc<Gate>>,
    /// Parks a reaper that just claimed the `JoinHandle` — `Joining` is
    /// already published — before its join starts, so a concurrent reaper
    /// provably walks `WaitJoined` against it (Issue #606).
    pub(crate) manual_tail_joining_gate: Option<Arc<Gate>>,
    /// Parks a reaper just as it enters `WaitJoined` — proving a second
    /// reaper is actually parked on the shared completion while the first
    /// still holds the `JoinHandle` (Issue #606).
    pub(crate) manual_tail_waitjoined_gate: Option<Arc<Gate>>,
    pub(crate) scheduled_prep_gate: Option<Arc<Gate>>,
    pub(crate) title_publication_gate: Option<Arc<Gate>>,
    pub(crate) drain_host_task_gate: Option<Arc<Gate>>,
    /// Panics the manual-compaction worker task after `run_manual_compaction`
    /// returns — a real task unwind that resolves the `JoinHandle` with a
    /// `JoinError`, exercising the reaper's panic path (Issue #606).
    pub(crate) manual_compaction_worker_panic: bool,
    pub(crate) submit_gate: Option<Arc<Gate>>,
    /// Signals entry to `submit_inbound` before it attempts the coordinator
    /// lock. This lets a race test prove that a competing submit was started
    /// while a failure-drain critical section still owns that lock.
    pub(crate) submit_arrival: Option<Arc<tokio::sync::Notify>>,
    /// Signals that `shutdown` reached the point just before it attempts the
    /// coordinator lock. This makes the submit-vs-shutdown ordering provable
    /// by mutex exclusion instead of a timing assumption.
    pub(crate) shutdown_arrival: Option<Arc<tokio::sync::Notify>>,
    pub(crate) mcp_failure_drain_gate: Option<Arc<Gate>>,
    /// Signals immediately after `Running -> Draining` linearizes.
    pub(crate) drain_linearization: Option<Arc<tokio::sync::Notify>>,
    /// Signals immediately before the drain task **parks on one concrete
    /// runtime-owned owner** (the current attempt, or one background
    /// execution's settlement). Observing it proves supervision is committed
    /// to awaiting that owner: a drain that short-circuited on an
    /// already-known failure could never reach the park.
    pub(crate) drain_supervision: Option<Arc<tokio::sync::Notify>>,
    pub(crate) attempt_exit_gate: Option<Arc<Gate>>,
    pub(crate) parent_guidance_seal_gate: Option<Arc<Gate>>,
    pub(crate) background_failure_gate: Option<Arc<Gate>>,
    pub(crate) subagent_failure_published_gate: Option<Arc<Gate>>,
    pub(crate) start_boundary_pause: Option<crate::agent::execution::test_sync::StartBoundaryPause>,
    pub(crate) model_arbitration_pause:
        Option<crate::agent::execution::test_sync::ModelArbitrationPause>,
    pub(crate) tool_start_pause: Option<crate::agent::execution::test_sync::ToolStartPause>,
}

#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct Gate {
    pub(super) state: Mutex<GateState>,
    pub(super) condvar: std::sync::Condvar,
    entered: tokio::sync::Notify,
}

#[cfg(test)]
#[derive(Debug, Default)]
pub(super) struct GateState {
    pub(super) armed: bool,
    pub(super) entered: bool,
    pub(super) proceed: bool,
}

#[cfg(test)]
impl Gate {
    pub(super) fn enter_attempt_execution(&self) {
        tokio::task::block_in_place(|| self.enter());
    }

    pub(crate) fn arm_scoped(self: &Arc<Self>) -> GateRelease {
        self.arm();
        GateRelease(self.clone())
    }
    /// Signals that the boundary was entered; when armed, parks until
    /// [`Gate::release`]. An unarmed gate never blocks.
    pub(crate) fn enter(&self) {
        let mut state = self.state.lock().expect("coordinator probe lock poisoned");
        if !state.armed {
            return;
        }
        state.entered = true;
        self.condvar.notify_all();
        self.entered.notify_waiters();
        while !state.proceed {
            state = self
                .condvar
                .wait(state)
                .expect("coordinator probe wait poisoned");
        }
        state.armed = false;
    }

    pub(crate) fn arm(&self) {
        let mut state = self.state.lock().expect("coordinator probe lock poisoned");
        state.armed = true;
        state.entered = false;
        state.proceed = false;
    }

    pub(crate) fn wait_entered(&self) {
        let mut state = self.state.lock().expect("coordinator probe lock poisoned");
        while !state.entered {
            state = self
                .condvar
                .wait(state)
                .expect("coordinator probe wait poisoned");
        }
    }

    pub(crate) async fn wait_entered_async(&self) {
        loop {
            let entered = self.entered.notified();
            tokio::pin!(entered);
            entered.as_mut().enable();
            if self
                .state
                .lock()
                .expect("coordinator probe lock poisoned")
                .entered
            {
                return;
            }
            entered.await;
        }
    }

    pub(crate) fn release(&self) {
        let mut state = self.state.lock().expect("coordinator probe lock poisoned");
        state.proceed = true;
        self.condvar.notify_all();
    }
}

#[cfg(test)]
pub(crate) struct GateRelease(Arc<Gate>);
#[cfg(test)]
impl Drop for GateRelease {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[cfg(test)]
impl ConversationRuntime {
    #[cfg(target_os = "linux")]
    pub(crate) fn hold_auxiliary_resource_release_for_test(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        self.inner
            .external_auxiliary
            .hold_resource_release_for_test()
    }

    pub(crate) fn hold_auxiliary_retirement_for_test(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        self.inner.external_auxiliary.hold_retirement_for_test()
    }

    pub(crate) fn hold_auxiliary_settlement_for_test(
        &self,
    ) -> crate::runtime::auxiliary::executor::AuxiliaryWriteTestGates {
        self.inner.external_auxiliary.hold_settlement_for_test()
    }

    pub(crate) async fn join_auxiliary_for_test(&self) {
        self.inner.external_auxiliary.drain().await;
    }

    pub(crate) fn install_durability_mutation_probe(
        &self,
        submit: Option<Arc<Gate>>,
        selection: Option<Arc<Gate>>,
    ) {
        let mut probe = self.inner.probe.lock().expect("probe lock");
        let probe = probe.get_or_insert_with(CoordinatorProbe::default);
        probe.submit_gate = submit;
        probe.selection_commit_gate = selection;
    }

    pub(super) fn install_fixture_observation_bridge(
        &self,
        queue: &Arc<PendingObservations>,
    ) -> Result<RuntimeBootstrapSnapshot, RuntimeBootstrapError> {
        let seed = self.install_observation_bridge(queue.clone())?;
        let through = self
            .inner
            .store
            .presentation_frontier()
            .map_err(|error| RuntimeBootstrapError::Durable(error.to_string()))?;
        let recorder = crate::scripted_suites::support::native_journal::NativeJournalRecorder::bind(
            self,
            &self.inner.store,
            queue,
            through,
        );
        queue.bind_fixture_journal(recorder, through);
        Ok(seed)
    }

    pub(crate) fn admit_now_for_test(&self) {
        self.inner.admit_next_attempt();
    }

    pub(crate) fn force_durability_failure_for_test(
        &self,
        operation: DurableOperation,
        diagnostic: &str,
    ) {
        let mut state = self.inner.lock_state();
        self.inner
            .record_durability_failure(&mut state, operation, diagnostic.to_owned());
    }

    pub(crate) fn settled_ledger(&self) -> Option<Vec<MessageBlock>> {
        self.inner
            .state
            .lock()
            .expect("runtime lock")
            .foreground
            .slot
            .hydrate(self.inner.store.as_ref())
            .expect("hydrate the coordinator conversation")
            .map(|conversation| conversation.ledger().audit_records())
    }

    pub(crate) fn coordinator_ledger(&self) -> Option<Vec<MessageBlock>> {
        self.settled_ledger()
    }

    pub(crate) fn coordinator_active_ids(&self) -> Option<Vec<MessageId>> {
        self.inner
            .state
            .lock()
            .expect("runtime lock")
            .foreground
            .slot
            .hydrate(self.inner.store.as_ref())
            .expect("hydrate the coordinator conversation")
            .map(|conversation| conversation.active_ids())
    }

    #[cfg(test)]
    pub(crate) fn has_manual_compaction(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("runtime lock")
            .foreground
            .slot
            .as_manual_compaction()
            .is_some()
    }

    pub(crate) fn weak_inner(&self) -> Weak<RuntimeInner> {
        Arc::downgrade(&self.inner)
    }

    #[cfg(test)]
    pub(crate) fn install_worker_exit_probe(&self, sender: std::sync::mpsc::Sender<()>) {
        *self
            .inner
            .wake
            .worker_exit
            .lock()
            .expect("worker exit probe lock poisoned") = Some(sender);
    }

    #[cfg(test)]
    pub(crate) fn install_test_pre_tool_policy(
        &self,
        policy: Arc<dyn crate::agent::PreToolPolicy>,
    ) {
        *self
            .inner
            .test_pre_tool_policy
            .lock()
            .expect("test pre-tool policy lock") = Some(policy);
    }
}

#[cfg(test)]
pub(crate) async fn runtime_with_recovered_registry_for_test(
    dir: &tempfile::TempDir,
    conversation: &ConversationId,
    agent: &AgentId,
    store: Arc<crate::durable::SqliteConversationStore>,
    registry: crate::runtime::subagent::SubagentRegistry,
) -> (
    ConversationRuntime,
    crate::runtime::subagent::SubagentRegistry,
) {
    let (_, mut config, _) = super::test_support::subagent_runtime_config_with_registry(
        dir,
        conversation.as_str(),
        store,
        conversation,
        agent,
        agent,
    )
    .await;
    let registry = registry.fresh_with_mailbox_for_test(config.tool_runtime.mailbox());
    config.subagents = Some(registry.clone());
    (ConversationRuntime::new(config).unwrap(), registry)
}

impl RuntimeInner {
    #[cfg(test)]
    pub(super) fn enter_attempt_execution_probe(&self) {
        let gate = self
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.attempt_execution_gate.clone());
        if let Some(gate) = gate {
            gate.enter_attempt_execution();
        }
    }

    #[cfg(test)]
    pub(super) fn enter_probe_gate(
        &self,
        select: impl FnOnce(&CoordinatorProbe) -> Option<Arc<Gate>>,
    ) {
        let gate = self
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(select);
        if let Some(gate) = gate {
            gate.enter();
        }
    }
}

impl ConversationRuntime {
    #[cfg(test)]
    pub(crate) fn with_probe(
        config: RuntimeConversationConfig,
        probe: CoordinatorProbe,
    ) -> Result<Self, ConversationRuntimeError> {
        let runtime = Self::new(config)?;
        *runtime
            .inner
            .probe
            .lock()
            .expect("coordinator probe lock poisoned") = Some(probe);
        Ok(runtime)
    }

    #[cfg(test)]
    pub(crate) fn pause_next_attempt_before_request_start(
        &self,
    ) -> crate::agent::execution::test_sync::PhasePauseControl {
        let (pause, control, _) =
            crate::agent::execution::test_sync::StartBoundaryPause::install(true, false);
        self.inner
            .probe
            .lock()
            .expect("coordinator probe")
            .get_or_insert_with(Default::default)
            .start_boundary_pause = Some(pause);
        control.expect("request start pause enabled")
    }

    #[cfg(test)]
    pub(crate) fn lifecycle_for_test(&self) -> crate::runtime::ConversationLifecycle {
        self.inner.lifecycle.clone()
    }

    #[cfg(test)]
    pub(crate) fn fail_next_configuration_record(&self) {
        self.inner
            .probe
            .lock()
            .expect("probe")
            .get_or_insert_with(Default::default)
            .fail_configuration_record = true;
    }

    #[cfg(test)]
    pub(crate) fn configuration_admission_deferred(&self) -> bool {
        self.inner
            .state
            .try_lock()
            .is_ok_and(|state| state.config.configuration_admission_deferred)
    }

    #[cfg(test)]
    pub(crate) fn install_configuration_admission_gate(&self, gate: Arc<Gate>) {
        self.inner
            .probe
            .lock()
            .expect("probe")
            .get_or_insert_with(Default::default)
            .admission_gate = Some(gate);
    }

    #[cfg(test)]
    pub(crate) fn install_drain_signals(
        &self,
        arrival: Arc<tokio::sync::Notify>,
        linearization: Arc<tokio::sync::Notify>,
    ) {
        let mut probe = self.inner.probe.lock().expect("probe lock");
        let probe = probe.get_or_insert_with(CoordinatorProbe::default);
        probe.shutdown_arrival = Some(arrival);
        probe.drain_linearization = Some(linearization);
    }

    #[cfg(test)]
    pub(crate) fn install_admission_gate(&self, gate: Arc<Gate>) {
        self.inner
            .probe
            .lock()
            .expect("probe lock")
            .get_or_insert_with(CoordinatorProbe::default)
            .admission_gate = Some(gate);
    }

    #[cfg(test)]
    pub(crate) fn wake_admission_for_test(&self) {
        self.inner.wake.notify.notify_one();
    }

    #[cfg(test)]
    pub(crate) fn install_attempt_execution_gate(&self, gate: Arc<Gate>) {
        self.inner
            .probe
            .lock()
            .expect("probe lock")
            .get_or_insert_with(CoordinatorProbe::default)
            .attempt_execution_gate = Some(gate);
    }

    #[cfg(test)]
    pub(crate) fn install_model_selection_race_probe(
        &self,
        admission_contended: Option<Arc<tokio::sync::Notify>>,
        admission_committed: Option<Arc<Gate>>,
        selection_contended: Option<Arc<tokio::sync::Notify>>,
        selection_locked: Option<Arc<Gate>>,
    ) {
        let mut probe = self.inner.probe.lock().expect("probe lock");
        let probe = probe.get_or_insert_with(CoordinatorProbe::default);
        probe.admission_contended = admission_contended;
        probe.admission_committed_gate = admission_committed;
        probe.selection_contended = selection_contended;
        probe.selection_locked_gate = selection_locked;
    }

    #[cfg(test)]
    pub(crate) fn install_activation_gate(&self, gate: Arc<Gate>) {
        self.inner
            .probe
            .lock()
            .expect("probe lock")
            .get_or_insert_with(CoordinatorProbe::default)
            .activation_gate = Some(gate);
    }

    #[cfg(test)]
    pub(crate) fn install_residency_probe(
        &self,
        submit: Option<Arc<Gate>>,
        attempt_exit: Option<Arc<Gate>>,
    ) {
        let mut probe = self.inner.probe.lock().expect("probe lock");
        let probe = probe.get_or_insert_with(CoordinatorProbe::default);
        probe.submit_gate = submit;
        probe.attempt_exit_gate = attempt_exit;
    }

    #[cfg(test)]
    pub(crate) fn fail_residency_settlement(&self) {
        self.inner
            .fence_mcp_settlement_failure("residency test settlement failure".into());
    }

    #[cfg(test)]
    #[cfg(test)]
    pub(crate) fn install_manual_compaction_worker_panic(&self) {
        self.inner
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .get_or_insert_with(CoordinatorProbe::default)
            .manual_compaction_worker_panic = true;
    }

    #[cfg(test)]
    pub(crate) fn install_scheduled_prep_gate(&self, gate: Arc<Gate>) {
        self.inner
            .probe
            .lock()
            .unwrap()
            .get_or_insert_with(CoordinatorProbe::default)
            .scheduled_prep_gate = Some(gate);
    }

    #[cfg(test)]
    pub(crate) fn install_scheduled_settlement_gate(&self, gate: Arc<Gate>) {
        self.inner
            .probe
            .lock()
            .unwrap()
            .get_or_insert_with(CoordinatorProbe::default)
            .scheduled_settlement_gate = Some(gate);
    }

    #[cfg(test)]
    pub(crate) fn install_before_restore_gate(&self, gate: Arc<Gate>) {
        self.inner
            .probe
            .lock()
            .unwrap()
            .get_or_insert_with(CoordinatorProbe::default)
            .before_restore_gate = Some(gate);
    }
}

#[cfg(test)]
mod tests;

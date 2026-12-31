use super::compaction::ManualCompactionCompletion;
use super::*;

#[derive(Debug, Default)]
pub(super) struct DrainCompletion {
    pub(super) completed: AtomicBool,
    pub(super) result: Mutex<Option<NativeDrainOutcome>>,
    pub(super) notify: tokio::sync::Notify,
}

#[derive(Debug, Clone)]
pub(crate) struct NativeDrainOutcome {
    pub(crate) logical: Result<(), ShutdownError>,
    pub(crate) physical: Result<(), Vec<String>>,
}

impl NativeDrainOutcome {
    pub(super) fn failed(
        failures: &std::collections::BTreeSet<String>,
        physical_failures: std::collections::BTreeSet<String>,
    ) -> Self {
        Self {
            logical: Err(ShutdownError::RuntimeOwnedSettlement {
                detail: aggregate_settlement_failures(failures),
            }),
            physical: if physical_failures.is_empty() {
                Ok(())
            } else {
                Err(physical_failures.into_iter().collect())
            },
        }
    }
}

pub(super) enum DrainTrigger {
    RuntimeShutdown,
    ParentLost,
    PreparationRollback,
    McpSettlementFailure(String),
}

impl DrainCompletion {
    pub(super) fn complete(&self, result: NativeDrainOutcome) {
        *self.result.lock().expect("drain completion lock poisoned") = Some(result);
        self.completed.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    pub(super) async fn wait_outcome(&self) -> NativeDrainOutcome {
        loop {
            if self.completed.load(Ordering::Acquire) {
                return self
                    .result
                    .lock()
                    .expect("drain completion lock poisoned")
                    .clone()
                    .expect("completed drain has a result");
            }
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.completed.load(Ordering::Acquire) {
                return self
                    .result
                    .lock()
                    .expect("drain completion lock poisoned")
                    .clone()
                    .expect("completed drain has a result");
            }
            notified.await;
        }
    }
}

pub(super) fn aggregate_settlement_failures(
    failures: &std::collections::BTreeSet<String>,
) -> String {
    if failures.len() == 1 {
        return failures
            .iter()
            .next()
            .expect("a single-element set has one element")
            .clone();
    }
    format!(
        "{} runtime-owned settlement failures: {}",
        failures.len(),
        failures.iter().cloned().collect::<Vec<_>>().join("; ")
    )
}

/// A runtime shutdown failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShutdownError {
    /// The runtime has not been activated: an inert conversation has no
    /// runtime lifecycle to end, so the request is refused and nothing is
    /// published.
    Inactive,
    /// Supervision reached every settleable owner's native terminal boundary,
    /// but at least one required ownership/physical/durable terminal
    /// condition stayed unproven, so the lifecycle remains `Draining` and
    /// successful quiescence is not claimed.
    ///
    /// The detail is a bounded deterministic aggregation of every collected
    /// failure, in identity order. It is never returned while a known
    /// runtime-owned operation is merely in flight and has not been awaited.
    RuntimeOwnedSettlement {
        /// The owner-provided settlement diagnostic.
        detail: String,
    },
}

impl RuntimeInner {
    pub(super) fn fence_mcp_settlement_failure(self: &Arc<Self>, detail: String) {
        let _ = self.begin_drain_internal(DrainTrigger::McpSettlementFailure(detail));
    }

    pub(super) fn begin_drain(self: &Arc<Self>) -> Result<Arc<DrainCompletion>, ShutdownError> {
        self.begin_drain_internal(DrainTrigger::RuntimeShutdown)
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn begin_drain_internal(
        self: &Arc<Self>,
        trigger: DrainTrigger,
    ) -> Result<Arc<DrainCompletion>, ShutdownError> {
        #[cfg(test)]
        if let Some(arrival) = self
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.shutdown_arrival.clone())
        {
            arrival.notify_one();
        }
        let mut first = false;
        let mut pending_catalog = None;
        let mcp_failure = matches!(&trigger, DrainTrigger::McpSettlementFailure(_));
        let parent_lost = matches!(&trigger, DrainTrigger::ParentLost);
        let preparation_rollback = matches!(&trigger, DrainTrigger::PreparationRollback);
        let mut interaction_cancel_reason = CancellationReason::RuntimeShutdown;
        {
            let mut state = self.lock_state();
            let lifecycle_state = self.lifecycle.state();
            assert!(
                !(mcp_failure && lifecycle_state == ConversationLifecycleState::Quiescent),
                "an MCP physical-settlement failure arrived after Quiescent; the retirement ownership invariant is broken"
            );
            if let DrainTrigger::McpSettlementFailure(detail) = trigger
                && state.health.mcp_settlement_failure.is_none()
            {
                state.health.mcp_settlement_failure = Some(detail);
                self.activity.pulse();
            }
            match lifecycle_state {
                ConversationLifecycleState::Inactive => {
                    if !mcp_failure && !preparation_rollback {
                        return Err(ShutdownError::Inactive);
                    }
                    let transitioned = self.lifecycle.begin_inactive_drain();
                    debug_assert!(
                        transitioned,
                        "the coordinator lock owns the inactive drain transition"
                    );
                    first = true;
                }
                ConversationLifecycleState::Running => {
                    if parent_lost {
                        self.interaction.abandon_after_parent_loss();
                    }
                    if let Some(hooks) = &self.tool_runtime.hooks {
                        hooks.after_run_shutdown.cancel();
                    }
                    state.foreground.slot.cancel_for_drain();
                    interaction_cancel_reason = state.foreground.slot.attempt_cancel_reason();
                    self.cancel_async_compaction();
                    let transitioned = self.lifecycle.begin_drain();
                    self.mailbox
                        .steering
                        .lock()
                        .expect("steering admission")
                        .waiting
                        .clear();
                    debug_assert!(
                        transitioned,
                        "the coordinator lock owns the runtime drain transition"
                    );
                    self.external_auxiliary.begin_drain();
                    first = true;
                    self.observe(ConversationObservation::Shutdown);
                    #[cfg(test)]
                    if let Some(linearized) = self
                        .probe
                        .lock()
                        .expect("coordinator probe lock poisoned")
                        .as_ref()
                        .and_then(|probe| probe.drain_linearization.clone())
                    {
                        linearized.notify_one();
                    }
                    self.wake.close();
                }
                ConversationLifecycleState::Draining => {
                    first = !self.drain_started.load(Ordering::Acquire);
                    if first {
                        self.cancel_async_compaction();
                        self.observe(ConversationObservation::Shutdown);
                    }
                    self.wake.close();
                }
                ConversationLifecycleState::Quiescent => {}
            }
            if first {
                first = !self.drain_started.swap(true, Ordering::AcqRel);
                if first {
                    pending_catalog = state.config.pending_runtime_catalog.take();
                    state.config.catalog_commit_blocked = false;
                    state.config.catalog_admission_deferred = false;
                }
            }
            #[cfg(test)]
            let mcp_failure_drain_gate = self
                .probe
                .lock()
                .expect("coordinator probe lock poisoned")
                .as_ref()
                .and_then(|probe| probe.mcp_failure_drain_gate.clone());
            #[cfg(test)]
            if mcp_failure
                && first
                && let Some(gate) = mcp_failure_drain_gate
            {
                gate.enter();
            }
        }

        let completion = self
            .drain
            .get_or_init(|| Arc::new(DrainCompletion::default()))
            .clone();
        if first {
            for execution in self.tool_runtime.background().active_snapshot() {
                self.tool_runtime.background().cancel_with_reason(
                    &execution.execution_id,
                    CancellationReason::RuntimeShutdown,
                );
            }
            self.tool_runtime.background().abort_prepared_for_drain();
            // Same containment for the subagent plane (Issue #60):
            // cancellation intent is committed synchronously; the registry
            // and its driver tasks own escalation, reap, and terminal
            // settlement, awaited by the drain task below.
            if let Some(subagents) = &self.subagents {
                subagents.cancel_all(CancellationReason::RuntimeShutdown);
                subagents.cancel_child_jobs();
            }
            self.capability.cancel_conversation_preparation();
            self.capability.retire_current_mcp_runtimes();
            let inner = Arc::clone(self);
            let completion_for_task = completion.clone();
            self.executor.spawn(async move {
                if let Some(candidate) = pending_catalog {
                    candidate.candidate.retire_uncommitted().await;
                }
                let result = inner
                    .drain_to_quiescence(completion_for_task.clone(), interaction_cancel_reason)
                    .await;
                drop(inner);
                completion_for_task.complete(result);
            });
        }
        Ok(completion)
    }

    pub(super) async fn wait_for_foreground_operation(&self) {
        loop {
            let idle = {
                let state = self.lock_state();
                state.foreground.slot.drain_settled() && !state.foreground.manual_tail.is_unreaped()
            };
            if idle {
                return;
            }
            let notified = self.settlement.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let idle = {
                let state = self.lock_state();
                state.foreground.slot.drain_settled() && !state.foreground.manual_tail.is_unreaped()
            };
            if idle {
                return;
            }
            #[cfg(test)]
            self.signal_drain_supervision();
            notified.await;
        }
    }

    /// Test barrier: this reaper is provably parked on the shared
    /// completion while the `JoinHandle` holder is still joining (Issue #606).
    #[cfg(test)]
    fn enter_waitjoined_probe_gate(&self) {
        let waitjoined_gate = self
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.manual_tail_waitjoined_gate.clone());
        if let Some(gate) = waitjoined_gate {
            gate.enter();
        }
    }

    /// Reaps the manual compaction tail under the coordinator lock.
    ///
    /// `Pending` means the post-compaction callback has not published
    /// `ready_to_join` yet: without `wait` the tail stays; with `wait` the
    /// drain joins the worker anyway (a panicked worker can never mark
    /// `ready_to_join`). `Joining` means another reaper already awaits the
    /// worker — this call only waits for `joined`.
    pub(super) async fn reap_manual_tail(self: &Arc<Self>, wait: bool) {
        enum Reap {
            Work(ManualTail),
            WaitJoined(Arc<ManualCompactionCompletion>),
            Idle,
        }
        let reap = {
            let mut state = self.lock_state();
            match &state.foreground.manual_tail {
                super::foreground::ManualTailState::Pending(tail)
                    if wait
                        || tail.completion.ready_to_join.load(Ordering::Acquire)
                        || tail.worker.is_finished() =>
                {
                    let pending = std::mem::replace(
                        &mut state.foreground.manual_tail,
                        super::foreground::ManualTailState::None,
                    );
                    let super::foreground::ManualTailState::Pending(tail) = pending else {
                        unreachable!("matched Pending above")
                    };
                    state.foreground.manual_tail =
                        super::foreground::ManualTailState::Joining(tail.completion.clone());
                    Reap::Work(tail)
                }
                super::foreground::ManualTailState::Joining(completion) => {
                    Reap::WaitJoined(completion.clone())
                }
                _ => Reap::Idle,
            }
        };
        match reap {
            Reap::Idle => {}
            Reap::WaitJoined(completion) => {
                #[cfg(test)]
                self.enter_waitjoined_probe_gate();
                loop {
                    let notified = completion.notify.notified();
                    if completion.joined.load(Ordering::Acquire) {
                        break;
                    }
                    notified.await;
                }
            }
            Reap::Work(tail) => {
                #[cfg(test)]
                {
                    let joining_gate = self
                        .probe
                        .lock()
                        .expect("coordinator probe lock poisoned")
                        .as_ref()
                        .and_then(|probe| probe.manual_tail_joining_gate.clone());
                    // Test barrier: `Joining` is already published, the join
                    // has not started — a concurrent reaper provably walks
                    // `WaitJoined` while this one holds the JoinHandle.
                    if let Some(gate) = joining_gate {
                        gate.enter();
                    }
                }
                if let Err(error) = tail.worker.await {
                    let diagnostic = format!("native manual Compaction task failed: {error}");
                    self.commit_failure_and_observe(
                        DurableOperation::CanonicalCommit,
                        diagnostic.clone(),
                    );
                    self.external_auxiliary.drain().await;
                    {
                        let mut state = self
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if state.foreground.slot.poison() {
                            self.commit_failure_and_observe(
                                DurableOperation::CanonicalCommit,
                                diagnostic.clone(),
                            );
                        }
                    }
                    if !tail.completion.completed.load(Ordering::Acquire) {
                        tail.completion
                            .complete(Err(ManualCompactionError::Durable {
                                message: diagnostic,
                            }));
                    }
                }
                {
                    let mut state = self.lock_state();
                    if matches!(
                        state.foreground.manual_tail,
                        super::foreground::ManualTailState::Joining(_)
                    ) {
                        state.foreground.manual_tail = super::foreground::ManualTailState::None;
                    }
                }
                tail.completion.joined.store(true, Ordering::Release);
                tail.completion.notify.notify_waiters();
                self.settlement.notify_waiters();
                self.wake.notify.notify_one();
            }
        }
    }

    /// Supervises every runtime-owned operation to its strongest honest
    /// settlement, then publishes `Quiescent` only if nothing prevents it.
    ///
    /// # Failure is evidence, not a stop signal
    ///
    /// A settlement or durability failure is **collected**, never returned
    /// early. Returning at the first failure would release the supervisor
    /// from siblings — an active provider turn, another background
    /// execution, a retained MCP process — that are still externally capable
    /// of acting. The drain therefore runs the full supervision sequence
    /// (current attempt → background executions → counted subsystem
    /// admissions → admission worker → capability/MCP processes) and only
    /// afterwards decides between `Quiescent` and an aggregated settlement
    /// failure.
    ///
    /// Every waited-for owner has a *native terminal boundary*: a background
    /// record settles terminally or explicitly abandons its bounded durable
    /// publication (its runner has returned either way), an MCP runtime
    /// closes and proves or disproves physical settlement, and a counted
    /// admission is released by its owner. No wait here depends on a global
    /// health flag, so one owner's failure can never be mistaken for
    /// another's settlement.
    #[allow(clippy::too_many_lines)]
    pub(super) async fn drain_to_quiescence(
        self: &Arc<Self>,
        _completion: Arc<DrainCompletion>,
        interaction_cancel_reason: CancellationReason,
    ) -> NativeDrainOutcome {
        let mut failures: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut physical_failures = std::collections::BTreeSet::new();
        self.interaction
            .cancel_pending_async(interaction_cancel_reason)
            .await;
        if let Some(subagents) = &self.subagents {
            for child in subagents.unsettled_snapshot() {
                let _ = subagents.cancel(&child.subagent_id, CancellationReason::RuntimeShutdown);
            }
        }
        for execution in self.tool_runtime.background().unsettled_snapshot() {
            self.tool_runtime
                .background()
                .cancel_with_reason(&execution.execution_id, CancellationReason::RuntimeShutdown);
        }
        self.external_auxiliary.drain().await;
        let title_task = self.host_task.lock().expect("Session title owner").take();
        if let Some(task) = title_task {
            #[cfg(test)]
            {
                let host_task_gate = self
                    .probe
                    .lock()
                    .expect("coordinator probe lock poisoned")
                    .as_ref()
                    .and_then(|probe| probe.drain_host_task_gate.clone());
                if let Some(gate) = host_task_gate {
                    gate.enter();
                }
            }
            if task.await.is_err() {
                tracing::warn!("Session title owner exited without publishing its optional label");
            }
        }
        self.reap_manual_tail(true).await;
        loop {
            self.wait_for_foreground_operation().await;
            self.settle_abandoned_async_capture(None);
            self.reap_async_compaction(true).await;

            if let Some(subagents) = &self.subagents {
                let active = subagents.unsettled_snapshot();
                if !active.is_empty() {
                    for subagent in &active {
                        let _ = subagents
                            .cancel(&subagent.subagent_id, CancellationReason::RuntimeShutdown);
                    }
                    for subagent in active {
                        subagents.wait_until_settled(&subagent.subagent_id).await;
                    }
                    continue;
                }
                for (id, error) in subagents.drain_child_jobs().await {
                    let detail = format!("child Job {id}: {error:?}");
                    if !matches!(
                        error,
                        crate::tools::background::JobControlError::PublicationAbandoned
                    ) {
                        physical_failures.insert(detail.clone());
                    }
                    failures.insert(detail);
                }
            }

            let active = self.tool_runtime.background().unsettled_snapshot();
            if !active.is_empty() {
                for execution in &active {
                    self.tool_runtime.background().cancel_with_reason(
                        &execution.execution_id,
                        CancellationReason::RuntimeShutdown,
                    );
                }
                for execution in active {
                    #[cfg(test)]
                    self.signal_drain_supervision();
                    self.tool_runtime
                        .background()
                        .wait_until_settled(&execution.execution_id)
                        .await;
                }
                continue;
            }

            self.lifecycle.wait_for_no_admissions().await;
            self.tool_runtime.background().abort_prepared_for_drain();
            if !self
                .tool_runtime
                .background()
                .unsettled_snapshot()
                .is_empty()
            {
                continue;
            }
            if self.worker_started.load(Ordering::Acquire) {
                self.wake.wait_until_exited().await;
            }
            self.lifecycle.wait_for_no_admissions().await;
            if let Err(details) = self.capability.drain_conversation_owned().await {
                physical_failures.extend(details.iter().cloned());
                failures.extend(details);
            }
            self.lifecycle.wait_for_no_admissions().await;

            for execution_id in self.tool_runtime.background().abandoned_publications() {
                failures.insert(format!(
                    "background execution {execution_id}: the durable terminal publication is unresolved"
                ));
            }
            if let Some(subagents) = &self.subagents {
                for snapshot in subagents.abandoned_publications() {
                    failures.insert(format!(
                        "subagent {}: the durable terminal publication is unresolved",
                        snapshot.subagent_id
                    ));
                }
            }
            if let Some(subagents) = &self.subagents {
                subagents.wait_recovery_reconciliation().await;
                for activation_id in subagents.unproven_settlements() {
                    let detail =
                        format!("subagent {activation_id}: physical settlement is unresolved");
                    physical_failures.insert(detail.clone());
                    failures.insert(detail);
                }
            }
            if let Some(detail) = self.durability_failure_diagnostic() {
                failures.insert(format!("durable authority: {detail}"));
            }
            if let Some(detail) = self.lock_state().health.mcp_settlement_failure.clone() {
                physical_failures.insert(detail.clone());
                failures.insert(detail);
            }
            if !failures.is_empty() {
                if physical_failures.is_empty() {
                    drop(self.execution_lease.lock().expect("execution lease").take());
                }
                return NativeDrainOutcome::failed(&failures, physical_failures);
            }
            if self.lifecycle.mark_quiescent() {
                drop(self.execution_lease.lock().expect("execution lease").take());
                return NativeDrainOutcome {
                    logical: Ok(()),
                    physical: Ok(()),
                };
            }
        }
    }

    #[cfg(test)]
    pub(super) fn signal_drain_supervision(&self) {
        if let Some(signal) = self
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.drain_supervision.clone())
        {
            signal.notify_one();
        }
    }
}

impl ConversationRuntime {
    /// Drains the conversation runtime to quiescence.
    ///
    /// Successful completion means the current attempt, all conversation-
    /// owned background executions, required durable terminal publication,
    /// counted subsystem commits, and the admission worker have settled. It
    /// is therefore stronger than cancellation request acceptance.
    ///
    /// # Lifecycle
    ///
    /// The `Running -> Draining` transition is linearized under the same
    /// coordinator lock as inbound acceptance and attempt admission. Repeated
    /// callers join the same drain completion, and only the first transition
    /// publishes `ConversationObservation::Shutdown`.
    ///
    /// # Errors
    ///
    /// Returns [`ShutdownError::Inactive`] before activation. After
    /// activation, repeated shutdown calls are idempotent.
    ///
    /// `Ok(())` means exactly one thing: the lifecycle reached `Quiescent`,
    /// so no runtime-owned model, tool, background, capability, MCP,
    /// process, preparation, attempt task, or stale callback source can still
    /// produce an external effect or call back into the conversation.
    ///
    /// [`ShutdownError::RuntimeOwnedSettlement`] means admission is closed
    /// and supervision ran **every** settleable owner to its strongest
    /// available boundary, but rustX could not truthfully prove all required
    /// ownership/physical/durable terminal conditions. It never means
    /// supervision stopped early: a failure in one participant is collected
    /// as evidence and never releases the supervisor from a sibling that can
    /// still act.
    ///
    /// # Panics
    ///
    /// Panics only if the test-only coordinator probe lock is poisoned,
    /// which would mean a previous test hook panicked while holding it.
    pub async fn shutdown(&self) -> Result<(), ShutdownError> {
        self.shutdown_outcome().await?.logical?;
        self.inner.lifecycle.wait_until_quiescent().await;
        Ok(())
    }

    pub(crate) fn begin_initialization_retirement(&self) -> Result<(), ShutdownError> {
        self.inner
            .begin_drain_internal(DrainTrigger::PreparationRollback)
            .map(|_| ())
    }

    pub(crate) async fn rollback_preparation_outcome(
        &self,
    ) -> Result<NativeDrainOutcome, ShutdownError> {
        let completion = self
            .inner
            .begin_drain_internal(DrainTrigger::PreparationRollback)?;
        Ok(completion.wait_outcome().await)
    }

    pub(crate) async fn shutdown_outcome(&self) -> Result<NativeDrainOutcome, ShutdownError> {
        let completion = self.inner.begin_drain()?;
        Ok(completion.wait_outcome().await)
    }
}

#[cfg(test)]
mod tests;

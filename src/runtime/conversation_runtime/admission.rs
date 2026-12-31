use super::*;
use crate::durable::observation::NativeObservationBatch;

/// The runtime admission worker's wake boundary.
///
/// A leaf: one `Notify` plus a closed flag, owned by the worker task and the
/// runtime. The mailbox observer wakes it on every enqueue, so an idle
/// conversation admits asynchronous inbound without any client request.
pub(super) struct WakeGate {
    pub(super) notify: tokio::sync::Notify,
    pub(super) closed: AtomicBool,
    pub(super) exited: AtomicBool,
    pub(super) exit_notify: tokio::sync::Notify,
    pub(super) eligibility: tokio::sync::Notify,
    /// Test-only worker-exit signal.
    #[cfg(test)]
    pub(super) worker_exit: Mutex<Option<std::sync::mpsc::Sender<()>>>,
}

impl WakeGate {
    pub(super) fn new() -> Self {
        Self {
            notify: tokio::sync::Notify::new(),
            closed: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            exit_notify: tokio::sync::Notify::new(),
            eligibility: tokio::sync::Notify::new(),
            #[cfg(test)]
            worker_exit: Mutex::new(None),
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.notify.notify_one();
    }

    pub(super) fn mark_exited(&self) {
        self.exited.store(true, Ordering::Release);
        self.exit_notify.notify_waiters();
    }

    pub(super) async fn wait_until_exited(&self) {
        loop {
            if self.exited.load(Ordering::Acquire) {
                return;
            }
            let notified = self.exit_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.exited.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }

    /// Fires the test-only worker-exit signal, once.
    #[cfg(test)]
    pub(crate) fn signal_worker_exit(&self) {
        if let Some(sender) = self
            .worker_exit
            .lock()
            .expect("worker exit probe lock poisoned")
            .take()
        {
            let _ = sender.send(());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdleBusyReason {
    LifecycleOwner,
    Foreground,
    Recovery,
    Durability,
    AutonomousExtension,
    Inbound,
    Interaction,
    Background,
    Subagent,
    AdmissionChanged,
}

/// The accepted identity of one submitted inbound message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundAdmission {
    /// The runtime-assigned message identity.
    pub message_id: MessageId,
    /// The mailbox-assigned inbound sequence.
    pub inbound_sequence: InboundSequence,
}

pub(crate) struct TurnInputAdmission {
    pub(crate) accepted: InboundAdmission,
    pub(crate) started: bool,
    pub(crate) attempt: tokio::sync::oneshot::Receiver<AttemptId>,
}

/// An inbound publish failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundAdmissionError {
    HookGate {
        reason: String,
    },
    /// The precise native target is no longer the steerable active Attempt.
    StaleAttempt,
    /// Malformed or already accepted caller correlation; repair by lookup.
    InvalidInputId,
    /// Cancellation or native terminal arbitration already closed steering.
    NotSteerable,

    /// The runtime was not activated: an inert conversation accepts no
    /// inbound work.
    Inactive,
    /// The conversation's parent-authored guidance admission is sealed
    /// (Issue #193): its terminal linearization point already committed, so
    /// no further semantic input can reach an Agent Loop boundary.
    GuidanceSealed,
    /// Runtime drain has begun: no further inbound admission occurs.
    Shutdown,
    /// Inbound content must not be empty.
    EmptyContent,
    /// The runtime's durable authority failed persistently: no new inbound
    /// work may be accepted until the runtime is reconstructed.
    DurabilityFailed {
        /// The human-readable failure diagnostic.
        message: String,
    },
    /// The Session's published Model Catalog does not admit its configured
    /// selection: no work is accepted until a valid selection is committed.
    ModelUnavailable {
        /// Why the selection is unavailable.
        diagnostic: String,
    },
    /// The authoritative mailbox rejected the message.
    Mailbox(MailboxError),
}

impl core::fmt::Display for InboundAdmissionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::HookGate { reason } => {
                write!(f, "submission refused by lifecycle hook: {reason}")
            }
            Self::InvalidInputId => {
                f.write_str("input ID is invalid or already accepted; use inbound/submissionLookup")
            }
            Self::StaleAttempt => f.write_str("the expected Turn is not active"),
            Self::NotSteerable => f.write_str("the active Turn is not steerable"),
            Self::Inactive => f.write_str("the conversation runtime is not activated"),
            Self::GuidanceSealed => {
                f.write_str("the child conversation already committed its terminal seal")
            }
            Self::Shutdown => f.write_str("the conversation runtime is shutting down"),
            Self::EmptyContent => f.write_str("inbound content must not be empty"),
            Self::DurabilityFailed { message } => write!(
                f,
                "the conversation runtime durability authority failed: {message}"
            ),
            Self::ModelUnavailable { diagnostic } => {
                write!(
                    f,
                    "the configured session model is unavailable: {diagnostic}"
                )
            }
            Self::Mailbox(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for InboundAdmissionError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SemanticInboundClass {
    Ordinary,
    ParentGuidance,
}

impl SemanticInboundClass {
    pub(super) const fn is_parent_guidance(self) -> bool {
        matches!(self, Self::ParentGuidance)
    }
}

impl RuntimeInner {
    /// The one native residency idle rule.
    ///
    /// The coordinator lock serializes the lifecycle transition with inbound
    /// acceptance, model updates, and attempt admission. The shared
    /// lifecycle admission guards serialize it with background ownership and
    /// capability commits that have their own native synchronization owner.
    /// Configuration commit uses its own narrower safety rule, so pending
    /// work never makes a ready configuration ineligible.
    pub(super) fn idle_epoch_locked(
        &self,
        state: &CoordinatorState,
    ) -> Result<u64, IdleBusyReason> {
        self.idle_epoch_probed(state, IdleProbe::Durable)
    }

    pub(super) fn idle_epoch_probed(
        &self,
        state: &CoordinatorState,
        probe: IdleProbe,
    ) -> Result<u64, IdleBusyReason> {
        use IdleBusyReason as Busy;
        let epoch = self.lifecycle.idle_epoch().ok_or(Busy::LifecycleOwner)?;
        if state.foreground.slot.is_foreground_active()
            || state.foreground.manual_tail.is_unreaped()
        {
            return Err(Busy::Foreground);
        }
        let admissible = state.config.model.unavailable().is_none();
        if admissible && state.foreground.recovered_continuation.is_some() {
            return Err(Busy::Recovery);
        }
        if self.durability_gate.is_failed()
            || state.health.mcp_settlement_failure.is_some()
            || state
                .foreground
                .admission_durability_cycle
                .pending_retry
                .is_some()
        {
            return Err(Busy::Durability);
        }
        if matches!(probe, IdleProbe::Durable)
            && admissible
            && self
                .goal_owns_future_work(state)
                .map_err(|_| Busy::Durability)?
        {
            return Err(Busy::AutonomousExtension);
        }
        if matches!(probe, IdleProbe::Durable)
            && admissible
            && self
                .mailbox
                .has_admissible_input()
                .map_err(|_| Busy::Durability)?
        {
            return Err(Busy::Inbound);
        }
        if self.interaction.pending_count() != 0 {
            return Err(Busy::Interaction);
        }
        if self.tool_runtime.background().owns_idle_work() {
            return Err(Busy::Background);
        }
        if self
            .subagents
            .as_ref()
            .is_some_and(crate::runtime::subagent::SubagentRegistry::owns_idle_work)
        {
            return Err(Busy::Subagent);
        }
        if self.lifecycle.idle_epoch() != Some(epoch) {
            return Err(Busy::AdmissionChanged);
        }
        Ok(epoch)
    }

    pub(super) fn goal_owns_future_work(
        &self,
        state: &CoordinatorState,
    ) -> Result<bool, crate::durable::ConversationStoreError> {
        let Some(domain) = self.composed_goal(state) else {
            return Ok(false);
        };
        domain.authorizes_continuation()
    }

    pub(super) fn composed_goal<'a>(
        &'a self,
        state: &CoordinatorState,
    ) -> Option<&'a crate::goal::GoalDomain> {
        self.tool_runtime.goal().filter(|_| {
            self.role.is_root()
                && state
                    .config
                    .resources
                    .root_profile()
                    .is_some_and(|profile| {
                        use crate::capabilities::selection::CodeMode;
                        profile.extensions.goal().is_some()
                            && (profile.tool_selection.mode != CodeMode::Direct
                                || self.store.direct_declarations().is_ok_and(|previous| {
                                    previous.is_none_or(|boundary| {
                                        boundary.mode != CodeMode::Direct
                                            || crate::tools::native::GOAL_TOOL_NAMES.iter().all(
                                                |name| {
                                                    boundary
                                                        .tools
                                                        .iter()
                                                        .any(|tool| tool.name == *name)
                                                },
                                            )
                                    })
                                }))
                    })
        })
    }

    #[cfg(test)]
    pub(super) fn take_model_arbitration_pause(
        &self,
    ) -> Option<crate::agent::execution::test_sync::ModelArbitrationPause> {
        self.probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_mut()
            .and_then(|probe| probe.model_arbitration_pause.take())
    }

    pub(super) fn context_runtime_with_assembly(
        &self,
        model: &AttemptModelSnapshot,
        assembly: crate::context::ContextAssembly,
        model_timeout_policy: ModelTimeoutPolicy,
        resources: &RuntimeResourceSnapshot,
        summary_backend: Arc<dyn crate::context::summarizer::SummaryBackend>,
    ) -> Result<ContextRuntime, crate::context::ContextError> {
        let configuration = resources.configuration();
        let status_engine = match configuration {
            Some(generation) => generation
                .config
                .extension_composition()
                .agent_status_engine(Arc::clone(&self.context.status_clock)),
            None => self
                .context
                .status_engine
                .as_ref()
                .map(AgentStatusEngine::for_attempt),
        };
        let mut context = ContextRuntime::for_attempt_with_assembly(
            Arc::clone(&self.context.estimator),
            status_engine,
            assembly,
            model,
            model_timeout_policy,
            Arc::clone(&self.monotonic_clock),
        )?;
        context
            .summarizer
            .bind_backend(summary_backend, resources.revision().get());
        if let Some(owner) = &self.tool_runtime.uploads {
            context.engine.set_upload_resolver(owner.clone());
        }
        context.engine.set_image_projection(
            self.tool_runtime.artifacts().clone(),
            model.primary().capabilities().request_image_budget(),
        );
        Ok(context)
    }

    pub(super) fn ensure_worker(self: &Arc<Self>) {
        if self.worker_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak = Arc::downgrade(self);
        let wake = Arc::clone(&self.wake);
        let lifecycle = self.lifecycle.clone();
        let mut catalog_changes = self.capability.catalog_changes();
        let mailbox_wake = self.mailbox.wake();
        self.executor.spawn(async move {
            let mut admit = false;
            let mut check_idle_install = true;
            loop {
                let lifecycle_changed = lifecycle.changed();
                tokio::pin!(lifecycle_changed);
                lifecycle_changed.as_mut().enable();
                let commit_blocked;
                let scheduled_retry;
                {
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    inner.reap_manual_tail(false).await;
                    inner.reap_async_compaction(false).await;
                    {
                        let mut state = inner.lock_state();
                        let revision = state.config.resources.revision();
                        inner.publish_runtime_catalogs_locked(&mut state);
                        inner.commit_staged_configuration_locked(&mut state);
                        check_idle_install |= state.config.resources.revision() != revision;
                        if !state.config.configuration_commit_waiting
                            && std::mem::take(&mut state.config.configuration_admission_deferred)
                        {
                            admit = true;
                        }
                    }
                    if admit && !inner.scheduled_executor.admit_next() {
                        inner.admit_next_attempt();
                    }
                    if check_idle_install {
                        inner.install_ready_async_when_idle().await;
                    }
                    let state = inner.lock_state();
                    commit_blocked = state.config.catalog_commit_blocked
                        || state.config.configuration_commit_waiting;
                    scheduled_retry = state
                        .foreground
                        .scheduled_retry_at
                        .map(|at| inner.monotonic_clock.wait_until_millis(at));
                }
                check_idle_install = true;
                admit = tokio::select! {
                    biased;
                    () = wake.notify.notified() => true,
                    () = mailbox_wake.notified() => true,
                    Some(()) = futures_util::future::OptionFuture::from(scheduled_retry) => true,
                    () = wake.eligibility.notified() => false,
                    () = &mut lifecycle_changed => { check_idle_install = false; false },
                    () = lifecycle.commit_available(), if commit_blocked => false,
                    result = catalog_changes.changed() => {
                        if result.is_err() { break; }
                        false
                    },
                };
                if wake.is_closed() {
                    break;
                }
            }
            if let Some(inner) = weak.upgrade() {
                let mut state = inner.lock_state();
                inner.commit_staged_configuration_locked(&mut state);
            }
            wake.mark_exited();
            #[cfg(test)]
            wake.signal_worker_exit();
        });
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn admit_next_attempt(self: &Arc<Self>) {
        #[cfg(test)]
        let admission_gate = self
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.admission_gate.clone());
        #[cfg(test)]
        if let Some(gate) = admission_gate {
            gate.enter();
        }
        #[cfg(test)]
        if let Some(contended) = self
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_mut()
            .and_then(|probe| probe.admission_contended.take())
        {
            assert!(matches!(
                self.state.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            contended.notify_one();
        }
        let mut state = self.lock_state();
        if !self.ready_for_attempt(&mut state, false) {
            return;
        }
        if let Some(retained) = state.foreground.retained_inbox {
            match self.store.conversation_read_cut() {
                Ok(cut) if retained == (cut.pending_through, cut.mutation_revision) => return,
                Ok(_) => state.foreground.retained_inbox = None,
                Err(error) => {
                    self.record_durability_failure(
                        &mut state,
                        DurableOperation::SelectPendingBatch,
                        error.to_string(),
                    );
                    return;
                }
            }
        }
        if matches!(
            state.foreground.recovered_continuation,
            Some(AttemptProvenance::RecoveredStop(_) | AttemptProvenance::RecoveredTools(_))
        ) {
            self.admit_continuation(state);
            return;
        }
        let batch = match self.mailbox.select_idle_batch() {
            Ok(Some(batch)) => {
                Self::record_durability_success(&mut state, DurableOperation::SelectPendingBatch);
                batch
            }
            Ok(None) => {
                Self::record_durability_success(&mut state, DurableOperation::SelectPendingBatch);
                Self::complete_admission_cycle(&mut state);
                if state.foreground.recovered_continuation.is_some() {
                    self.admit_continuation(state);
                    return;
                }
                if let Some(goal) = self.composed_goal(&state) {
                    let admission = self
                        .tool_runtime
                        .background()
                        .with_goal_idle(|| {
                            let request = || {
                                crate::goal::GoalRoundDriver::request(
                                    goal,
                                    &self.mailbox,
                                    self.clock.now(),
                                )
                            };
                            match &self.subagents {
                                Some(registry) => registry.with_goal_idle(request),
                                None => Some(request()),
                            }
                        })
                        .flatten();
                    if let Some(Err(error)) = admission {
                        self.record_durability_failure(
                            &mut state,
                            DurableOperation::GoalRoundAdmission,
                            error.to_string(),
                        );
                    }
                }
                return;
            }
            Err(error) => {
                self.record_durability_failure(
                    &mut state,
                    DurableOperation::SelectPendingBatch,
                    error.to_string(),
                );
                return;
            }
        };
        if batch.items().iter().any(|item| {
            item.message.kind == InboundKind::QueuedMessage
                && item
                    .delivery
                    .as_ref()
                    .and_then(|d| d.correlation.as_deref())
                    .is_some_and(|key| key.starts_with("background-terminal:"))
        }) && !batch
            .items()
            .iter()
            .any(|item| item.message.source == crate::message::types::UserSource::Human)
        {
            let now = tokio::time::Instant::now();
            let until = state.foreground.job_batch_until.get_or_insert_with(|| {
                let deadline = now + std::time::Duration::from_millis(500);
                let wake = self.mailbox.wake();
                self.executor.spawn(async move {
                    tokio::time::sleep_until(deadline).await;
                    wake.notify_one();
                });
                deadline
            });
            if now < *until {
                return;
            }
        }
        state.foreground.job_batch_until = None;
        {
            let conversation = match state.foreground.slot.hydrate(self.store.as_ref()) {
                Ok(conversation) => {
                    &*conversation.expect("the coordinator owns the conversation state while idle")
                }
                Err(error) => {
                    self.record_durability_failure(
                        &mut state,
                        DurableOperation::HydrateConversation,
                        error.to_string(),
                    );
                    return;
                }
            };
            for item in batch.items() {
                let block = crate::durable::canonical_block(item.message());
                match conversation.prepare_commit(&block) {
                    Ok(_) => {}
                    Err(error) => {
                        self.record_durability_failure(
                            &mut state,
                            DurableOperation::PrepareAdoption,
                            format!(
                                "a pending inbound item cannot be prepared for canonical adoption: {error}"
                            ),
                        );
                        return;
                    }
                }
            }
        }
        if batch.requires_request_commit()
            || batch
                .items()
                .iter()
                .any(|item| item.message().kind == InboundKind::QueuedMessage)
        {
            let fresh = FreshInboundTurn::new(
                batch
                    .items()
                    .iter()
                    .map(|item| item.message().id.clone())
                    .collect(),
            )
            .expect("selected pending input is nonempty");
            let provenance = adopted_provenance(batch.items());
            state.foreground.recovered_continuation = None;
            Self::complete_admission_cycle(&mut state);
            let conversation = state.foreground.slot.lend().expect("idle conversation");
            self.publish_attempt(
                state,
                conversation,
                Some(fresh),
                provenance,
                None,
                Some(batch),
            );
            return;
        }
        let adopted = match self.mailbox.adopt_pending_batch(&batch, None) {
            Ok(adopted) => adopted,
            Err(error) => {
                self.record_durability_failure(
                    &mut state,
                    DurableOperation::AdoptPendingBatch,
                    error.to_string(),
                );
                return;
            }
        };
        self.publish_adoption(state, adopted, None);
    }

    fn publish_adoption(
        self: &Arc<Self>,
        mut state: MutexGuard<'_, CoordinatorState>,
        adopted: crate::runtime::inbound::AdoptedInbound,
        start_events: Option<[crate::events::types::RuntimeEventEnvelope; 2]>,
    ) {
        let adoption = adopted.adoption;
        let canonical_receipts = adopted.canonical_receipts;
        let adopted = adopted.items;
        if adopted.is_empty() {
            Self::complete_admission_cycle(&mut state);
            self.mailbox.wake().notify_one();
            return;
        }
        state.foreground.recovered_continuation = None;
        let conversation = state.foreground.slot.owned().expect("idle conversation");
        let prepared_commits: Vec<_> = adopted
            .iter()
            .map(|item| {
                conversation
                    .prepare_commit(&crate::durable::canonical_block(item.message()))
                    .expect("adopted identity was validated under exclusive ownership")
            })
            .collect();
        let fresh = FreshInboundTurn::new(
            adopted
                .iter()
                .map(|item| item.message().id.clone())
                .collect(),
        )
        .expect("nonempty ordered committed identities");
        let provenance = adopted_provenance(&adopted);
        Self::complete_admission_cycle(&mut state);
        let mut conversation = state
            .foreground
            .slot
            .lend()
            .expect("the coordinator owns the conversation state while idle");
        for ((prepared, _item), receipt) in prepared_commits
            .into_iter()
            .zip(&adopted)
            .zip(canonical_receipts)
        {
            conversation.install_prepared(prepared);
            self.observe(ConversationObservation::CanonicalCommitted {
                attempt_id: None,
                receipt,
            });
        }
        if let Some(adoption) = adoption
            && let Some(fanout) = self.pending.get()
        {
            if let Some(receipt) = adoption
                .observation
                .as_ref()
                .and_then(|ephemeral| ephemeral.get::<NativeObservationBatch>())
            {
                RuntimeObserver::publish_native_batch(fanout, receipt, adoption.sequence);
            } else {
                fanout.source_failed();
            }
        }
        self.publish_attempt(
            state,
            conversation,
            Some(fresh),
            provenance,
            start_events,
            None,
        );
    }

    pub(super) fn admit_continuation(
        self: &Arc<Self>,
        mut state: MutexGuard<'_, CoordinatorState>,
    ) {
        if matches!(
            state.foreground.recovered_continuation,
            Some(AttemptProvenance::RecoveredTools(_))
        ) {
            let crate::runtime::recovery::ResumeDisposition::ResumeToolBatch(batch) =
                self.recovery.resume()
            else {
                unreachable!("recovered tool batch has an assistant")
            };
            if matches!(
                batch.phase,
                crate::runtime::recovery::RecoveredToolPhase::Open(..)
            ) {
                match super::ConversationRuntime::open_tool_turn(
                    self.store.as_ref(),
                    &batch.assistant,
                ) {
                    Ok(conversation) => {
                        state.foreground.slot = super::foreground::ForegroundSlot::Idle(
                            super::foreground::IdleConversation::Owned(conversation),
                        );
                    }
                    Err(error) => {
                        self.record_durability_failure(
                            &mut state,
                            DurableOperation::HydrateConversation,
                            error.to_string(),
                        );
                        return;
                    }
                }
            }
        }
        let conversation = match state.foreground.slot.hydrate(self.store.as_ref()) {
            Ok(_) => state
                .foreground
                .slot
                .lend()
                .expect("the coordinator owns the conversation state while idle"),
            Err(error) => {
                self.record_durability_failure(
                    &mut state,
                    DurableOperation::HydrateConversation,
                    error.to_string(),
                );
                return;
            }
        };
        let provenance = state
            .foreground
            .recovered_continuation
            .take()
            .expect("recovered answer obligation");
        self.publish_attempt(state, conversation, None, provenance, None, None);
    }

    fn ready_for_attempt(&self, state: &mut CoordinatorState, submitting: bool) -> bool {
        if !self.lifecycle.is_running()
            || state.foreground.slot.is_foreground_active()
            || state.foreground.manual_tail.is_unreaped()
            || state
                .child()
                .and_then(|child| child.parent_turn_permits)
                .is_some_and(|permits| state.foreground.admitted_attempts >= permits)
        {
            return false;
        }
        match self.store.admission_stopped() {
            Ok(true) => return false,
            Ok(false) => {}
            Err(error) => {
                self.record_durability_failure(
                    state,
                    DurableOperation::SelectPendingBatch,
                    error.to_string(),
                );
                return false;
            }
        }
        if let Some(gate) = self.membership_gate.get()
            && gate.pending()
            && (submitting
                || state.foreground.recovered_continuation.is_some()
                || self.goal_owns_future_work(state).unwrap_or(true)
                || self.mailbox.has_admissible_input().unwrap_or(true))
        {
            if submitting
                && gate.failed.swap(0, std::sync::atomic::Ordering::AcqRel) == gate.desired()
            {
                gate.retry.notify_one();
            } else {
                gate.requested.notify_one();
            }
            return false;
        }
        self.publish_runtime_catalogs_locked(state);
        self.commit_staged_configuration_locked(state);
        if state.config.configuration_commit_waiting {
            state.config.configuration_admission_deferred = true;
            return false;
        }
        if self.runtime_catalog_preparer.get().is_some()
            && (state.config.catalog_commit_blocked
                || state.config.pending_runtime_catalog.is_some()
                || state.config.catalog_revision != self.capability.catalog_revision())
        {
            state.config.catalog_admission_deferred = true;
            self.wake.eligibility.notify_one();
            return false;
        }
        if self.durability_gate.is_failed() {
            return false;
        }
        if state.config.model.unavailable().is_some() {
            return false;
        }
        if matches!(
            state.foreground.recovered_continuation,
            Some(AttemptProvenance::RecoveredTools(_))
        ) {
            return true;
        }
        match self.store.unsettled_canonical_tool_calls(Some(1)) {
            Ok(calls) if !calls.is_empty() => {
                self.record_durability_failure(
                    state,
                    DurableOperation::IncompleteToolTurn,
                    format!(
                        "canonical Tool occurrence {:?} has no committed ToolResult",
                        calls[0].0
                    ),
                );
                return false;
            }
            Err(error) => {
                self.record_durability_failure(
                    state,
                    DurableOperation::IncompleteToolTurn,
                    error.to_string(),
                );
                return false;
            }
            Ok(_) => {}
        }
        true
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn publish_attempt(
        self: &Arc<Self>,
        mut state: MutexGuard<'_, CoordinatorState>,
        conversation: ConversationState,
        fresh: Option<FreshInboundTurn>,
        provenance: AttemptProvenance,
        start_events: Option<[crate::events::types::RuntimeEventEnvelope; 2]>,
        staged: Option<crate::runtime::inbound::InboundBatch>,
    ) {
        let attempt_id = if let AttemptProvenance::RecoveredStop(id)
        | AttemptProvenance::RecoveredTools(id) = &provenance
        {
            id.clone()
        } else {
            let id = AttemptId::for_conversation(
                &self.conversation_id,
                state.foreground.next_attempt_seq,
            );
            state.foreground.next_attempt_seq = state.foreground.next_attempt_seq.saturating_add(1);
            id
        };
        let mut capability = state.config.resources.capability().clone();
        Arc::make_mut(&mut capability).permission_mode = state.config.effective_approval_mode;
        if !matches!(
            provenance,
            AttemptProvenance::RecoveredStop(_) | AttemptProvenance::RecoveredTools(_)
        ) {
            match capability.with_collaboration(&self.role, &self.tool_runtime, &attempt_id) {
                Ok(Some(snapshot)) => capability = Arc::new(snapshot),
                Ok(None) => {}
                Err(error) => eprintln!("Collaboration tools unavailable: {error}"),
            }
        }
        Arc::make_mut(&mut capability).restrict_code_mode();
        // The coordinator-owned cancellation handle is the exact trigger
        // `cancel_current_attempt` requests on: the attempt task runs
        // against the same signal, so protocol cancellation always reaches
        // the loop.
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        if let Some(reason) = state.foreground.one_shot_cancel.take() {
            // First winner by construction: the fresh attempt signal has no
            // prior cause.
            let _ = cancellation.request_cancel(reason);
        }
        let configuration = AdmittedConfiguration {
            approval_mode: state.config.effective_approval_mode,
            model_timeout: state
                .config
                .resources
                .configuration()
                .map(|generation| generation.config.model_timeout_policy),
            tool_deadline: state
                .config
                .resources
                .configuration()
                .map(|generation| generation.config.tool_deadline_policy),
            attempt: attempt_id.clone(),
            generation: state.config.resources.revision(),
            model: state.config.model.view(),
            resources: state.config.resources.inspection().clone(),
        };
        state
            .foreground
            .slot
            .start_attempt(CurrentAttempt {
                configuration,
                attempt_id: attempt_id.clone(),
                cancellation: cancellation.clone(),
                provenance,
            })
            .map_err(|_| ())
            .expect("foreground idleness proven under this lock");
        state.foreground.admitted_attempts = state.foreground.admitted_attempts.saturating_add(1);
        {
            let mut steering = self.mailbox.steering.lock().expect("steering admission");
            steering.active = Some(attempt_id.clone());
            steering.open = true;
            if let Some(fresh) = &fresh {
                for message in fresh.message_ids() {
                    if let Some(receipt) = steering.waiting.remove(message) {
                        let _ = receipt.send(attempt_id.clone());
                    }
                }
            }
        }

        let model = state
            .config
            .model
            .snapshot()
            .expect("admission checked the selection under this lock");
        let model_config = state.config.model.config().clone();
        let model_registry = state.config.model.registry().cloned();
        let model_timeout_policy = state.config.resources.configuration().map_or(
            self.model_timeout_policy,
            |generation| {
                generation
                    .config
                    .timeout_policy()
                    .expect("validated generation")
            },
        );
        let tool_deadline_policy = state.config.resources.configuration().map_or(
            self.tool_deadline_policy,
            |generation| {
                generation
                    .config
                    .tool_deadline_policy()
                    .expect("validated generation")
            },
        );
        let approval_mode = state.config.effective_approval_mode;
        let resources = state.config.resources.clone();
        let lease = self
            .capability
            .acquire_attempt_lease_for(capability)
            .with_instance_code_directory(self.instance_code_directory.as_ref());
        self.observe(ConversationObservation::AttemptAdmitted {
            attempt_id: attempt_id.clone(),
            model: crate::model::session::AttemptModelReadSource::new(model.clone()),
            resource_revision: resources.revision(),
            approval_mode,
        });
        if let Some([_, turn]) = &start_events
            && let Some(fanout) = self.pending.get()
        {
            if let Some(batch) = turn
                .observation
                .as_ref()
                .and_then(|o| o.get::<NativeObservationBatch>())
            {
                RuntimeObserver::publish_native_batch(fanout, batch, turn.sequence);
            } else {
                fanout.source_failed();
            }
        }
        #[cfg(test)]
        self.enter_probe_gate(|probe| probe.admission_committed_gate.clone());
        let attempt_admission = self
            .lifecycle
            .try_enter_running()
            .expect("the coordinator lock owns the attempt admission boundary");
        let activity = self.activity.lease();
        drop(state);
        let inner = Arc::clone(self);
        self.executor.spawn(async move {
            #[cfg(test)]
            inner.enter_attempt_execution_probe();
            let mut poison_guard = AttemptTaskPoisonGuard::arm(&inner, attempt_id.clone());
            let result = inner
                .run_attempt(
                    attempt_id.clone(),
                    conversation,
                    fresh,
                    start_events.is_some(),
                    staged,
                    &cancellation,
                    model,
                    model_timeout_policy,
                    tool_deadline_policy,
                    approval_mode,
                    resources,
                    model_config,
                    model_registry,
                    lease,
                )
                .await;
            inner.finish_attempt(attempt_id, result);
            poison_guard.disarm();
            drop(inner);
            drop(attempt_admission);
            drop(activity);
        });
    }
}

fn adopted_provenance(items: &[crate::runtime::inbound::InboundItem]) -> AttemptProvenance {
    items
        .iter()
        .find_map(|item| {
            let InboundKind::GoalContinuation(reference) = &item.message().kind else {
                return None;
            };
            let mut admitted = reference.clone();
            admitted.revision = admitted
                .revision
                .checked_add(1)
                .expect("accepted Goal round advanced its revision");
            Some(AttemptProvenance::GoalContinuation(admitted))
        })
        .unwrap_or(AttemptProvenance::Inbound)
}

impl ConversationRuntime {
    /// Submits one ordinary inbound user message.
    ///
    /// The durable Pending Inbound Inbox owns authoritative metadata: the
    /// message identity (deterministic from the allocated sequence), the
    /// inbound sequence, the persisted timestamp, and the provenance are
    /// all owner-assigned and commit in one durable acceptance transaction.
    /// Success means durably accepted, never assistant-finished: the runtime
    /// wake gate admits the next attempt when the runtime is idle, and while
    /// an attempt is running the message stays durably pending for the next
    /// safe-boundary adoption.
    ///
    /// # Errors
    ///
    /// Returns [`InboundAdmissionError::Inactive`] before activation,
    /// [`InboundAdmissionError::Shutdown`] after shutdown,
    /// [`InboundAdmissionError::EmptyContent`] for empty content,
    /// [`InboundAdmissionError::DurabilityFailed`] while the runtime's
    /// durable authority is in the explicit failed state, and
    /// [`InboundAdmissionError::Mailbox`] for a durable acceptance failure.
    ///
    /// # Panics
    ///
    /// Panics only if the test-only coordinator probe lock is poisoned,
    /// which would mean a previous test hook panicked while holding it.
    pub async fn submit_inbound(
        &self,
        content: Vec<UserContentBlock>,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        let key = format!("app-server:{}", uuid::Uuid::new_v4());
        let vetted = self
            .vet_human(
                key.clone(),
                &content,
                crate::durable::hooks::HookInputAction::Submit,
            )
            .await?;
        if vetted.is_none() {
            return self.submit_sourced_inbound(UserSource::Human, content);
        }
        let result = self.submit_or_queue(
            UserSource::Human,
            content,
            SemanticInboundClass::Ordinary,
            Some(key),
        );
        self.finish_vetted(vetted.as_ref(), result)
    }

    pub(crate) fn current_peer_attempt(&self) -> Option<AttemptId> {
        self.inner
            .lock_state()
            .foreground
            .slot
            .as_attempt()
            .map(|a| a.attempt_id.clone())
    }

    pub(crate) fn peer_answers(
        &self,
        entries: usize,
        bytes: usize,
    ) -> Result<Vec<rustx_durable::PeerAnswer>, String> {
        self.inner
            .store
            .peer_answers(entries, bytes)
            .map_err(|e| e.to_string())
    }

    pub(crate) fn lookup_peer(
        &self,
        key: &str,
    ) -> Result<Option<rustx_durable::PeerReceipt>, String> {
        self.inner.store.lookup_peer(key).map_err(|e| e.to_string())
    }

    pub(crate) fn accept_peer(
        &self,
        key: &str,
        session_id: &str,
        name: &str,
        text: &str,
        expected: Option<&AttemptId>,
    ) -> Result<rustx_durable::PeerReceipt, String> {
        let state = self.inner.lock_state();
        let content = vec![UserContentBlock::Text(crate::message::content::TextBlock {
            text: text.to_owned(),
        })];
        let _permission = self
            .allow_inbound(&state, SemanticInboundClass::Ordinary, &content)
            .map_err(|e| e.to_string())?;
        let steering = self
            .inner
            .mailbox
            .steering
            .lock()
            .expect("steering admission");
        let steer =
            expected.is_some()
                && steering.open
                && steering.active.as_ref() == expected
                && !state.foreground.slot.steering_blocked()
                && state.foreground.slot.as_attempt().is_some_and(|a| {
                    Some(&a.attempt_id) == expected && !a.cancellation.is_cancelled()
                });
        let draft = InboundDraft {
            message_id: None,
            source: UserSource::Session {
                session_id: session_id.into(),
                name: name.into(),
            },
            kind: InboundKind::Message,
            content,
            timestamp: self.inner.clock.now(),
            correlation: Some(key.into()),
        };
        let accepted = self
            .inner
            .mailbox
            .accept_pending(|| {
                self.inner
                    .store
                    .accept_peer(draft, expected.filter(|_| steer).cloned())
            })
            .map_err(|e| e.to_string())?;
        if accepted.retried {
            return self
                .lookup_peer(key)?
                .ok_or_else(|| "peer receipt unavailable".into());
        }
        Ok(rustx_durable::PeerReceipt {
            message_id: accepted.message_id,
            inbound_sequence: accepted.sequence,
            steering: accepted.message.kind == InboundKind::Message,
        })
    }

    pub(crate) fn lookup_fleet(
        &self,
        key: &str,
        text: &str,
    ) -> Result<Option<InboundAdmission>, String> {
        self.inner
            .store
            .lookup_fleet(key, text)
            .map(|receipt| {
                receipt.map(|receipt| InboundAdmission {
                    message_id: receipt.message_id,
                    inbound_sequence: receipt.inbound_sequence,
                })
            })
            .map_err(|error| error.to_string())
    }

    pub(crate) fn accept_fleet(&self, key: &str, text: &str) -> Result<InboundAdmission, String> {
        if let Some(receipt) = self.lookup_fleet(key, text)? {
            return Ok(receipt);
        }
        self.submit_or_queue(
            UserSource::Fleet,
            vec![UserContentBlock::Text(crate::message::content::TextBlock {
                text: text.to_owned(),
            })],
            SemanticInboundClass::Ordinary,
            Some(key.to_owned()),
        )
        .map_err(|error| error.to_string())
    }

    pub(crate) fn submit_sourced_inbound(
        &self,
        source: UserSource,
        content: Vec<UserContentBlock>,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        self.admit_sourced_inbound(source, content, SemanticInboundClass::Ordinary, None)
    }

    pub(super) fn admit_sourced_inbound(
        &self,
        source: UserSource,
        content: Vec<UserContentBlock>,
        class: SemanticInboundClass,
        correlation: Option<String>,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        if matches!(source, UserSource::Fleet | UserSource::Session { .. }) {
            return Err(InboundAdmissionError::InvalidInputId);
        }
        if content.is_empty() {
            return Err(InboundAdmissionError::EmptyContent);
        }
        #[cfg(test)]
        let submit_arrival = self
            .inner
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.submit_arrival.clone());
        #[cfg(test)]
        if let Some(arrival) = submit_arrival {
            arrival.notify_one();
        }
        self.submit_or_queue(source, content, class, correlation)
    }

    fn submit_or_queue(
        &self,
        source: UserSource,
        content: Vec<UserContentBlock>,
        class: SemanticInboundClass,
        correlation: Option<String>,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        let mut state = self.inner.lock_state();
        #[cfg(test)]
        let admission_parked = self
            .inner
            .probe
            .lock()
            .expect("coordinator probe")
            .as_ref()
            .is_some_and(|probe| {
                probe
                    .admission_gate
                    .as_ref()
                    .is_some_and(|gate| gate.state.lock().expect("admission gate").armed)
                    || probe
                        .admission_committed_gate
                        .as_ref()
                        .is_some_and(|gate| gate.state.lock().expect("admission gate").armed)
            });
        #[cfg(not(test))]
        let admission_parked = false;
        let permission = self.allow_inbound(&state, class, &content)?;
        if matches!(source, UserSource::Agent { .. }) {
            return self.accept_permitted_inbound_locked(
                source,
                content,
                rustx_types::message::types::ProducerTrigger::Actionable.inbound_kind(),
                correlation,
                permission,
            );
        }
        if admission_parked
            || state.foreground.retained_inbox.is_some()
            || state.config.staged_configuration.is_some()
            || state.config.pending_runtime_catalog.is_some()
            || state.foreground.recovered_continuation.is_some()
            || !self.inner.ready_for_attempt(&mut state, true)
        {
            return self.accept_permitted_inbound_locked(
                source,
                content,
                InboundKind::Message,
                correlation,
                permission,
            );
        }
        state
            .foreground
            .slot
            .hydrate(self.inner.store.as_ref())
            .map_err(|error| InboundAdmissionError::DurabilityFailed {
                message: error.to_string(),
            })?;
        let attempt_id = AttemptId::for_conversation(
            &self.inner.conversation_id,
            state.foreground.next_attempt_seq,
        );
        let publication = self.inner.mailbox.pending_publication();
        let _journal = self
            .inner
            .pending
            .get()
            .map(|fanout| fanout.admission_publication());
        let draft = InboundDraft {
            message_id: None,
            source,
            kind: InboundKind::Message,
            content,
            timestamp: self.inner.clock.now(),
            correlation,
        };
        let (accepted, started) = if draft.source == UserSource::Fleet {
            self.inner.store.accept_fleet(draft, Some(attempt_id))
        } else {
            self.inner.store.accept_and_start_attempt(draft, attempt_id)
        }
        .map_err(|error| InboundAdmissionError::Mailbox(MailboxError::Durable(error)))?;
        let Some((adopted, events)) = started else {
            if accepted.transcript_cursor.is_none()
                && !(accepted.retried && accepted.message.source == UserSource::Fleet)
            {
                publication.publish_acceptance(&accepted);
                self.inner.mailbox.wake().notify_one();
            }
            return Ok(InboundAdmission {
                message_id: accepted.message_id,
                inbound_sequence: accepted.sequence,
            });
        };
        publication.publish_acceptance(&accepted);
        let adopted = publication.publish_adoption(adopted);
        drop(publication);
        drop(permission);
        self.inner.publish_adoption(state, adopted, Some(events));
        Ok(InboundAdmission {
            message_id: accepted.message_id,
            inbound_sequence: accepted.sequence,
        })
    }

    pub(super) fn accept_sourced_inbound_locked(
        &self,
        state: &CoordinatorState,
        source: UserSource,
        content: Vec<UserContentBlock>,
        class: SemanticInboundClass,
        kind: InboundKind,
        correlation: Option<String>,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        if matches!(source, UserSource::Fleet | UserSource::Session { .. }) {
            return Err(InboundAdmissionError::InvalidInputId);
        }
        let permission = self.allow_inbound(state, class, &content)?;
        self.accept_permitted_inbound_locked(source, content, kind, correlation, permission)
    }

    fn accept_permitted_inbound_locked(
        &self,
        source: UserSource,
        content: Vec<UserContentBlock>,
        kind: InboundKind,
        correlation: Option<String>,
        permission: crate::runtime::types::DurabilityCommitGuard,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        let draft = InboundDraft {
            message_id: None,
            source,
            kind,
            content,
            timestamp: self.inner.clock.now(),
            correlation,
        };
        let accepted = if draft.source == UserSource::Fleet {
            self.inner.mailbox.accept_pending(|| {
                self.inner
                    .store
                    .accept_fleet(draft, None)
                    .map(|(accepted, _)| accepted)
            })
        } else {
            self.inner.mailbox.accept_draft(draft)
        }
        .map_err(InboundAdmissionError::Mailbox)?;
        drop(permission);
        Ok(InboundAdmission {
            message_id: accepted.message_id,
            inbound_sequence: accepted.sequence,
        })
    }

    fn allow_inbound(
        &self,
        state: &CoordinatorState,
        class: SemanticInboundClass,
        content: &[UserContentBlock],
    ) -> Result<crate::runtime::types::DurabilityCommitGuard, InboundAdmissionError> {
        if content.is_empty() {
            return Err(InboundAdmissionError::EmptyContent);
        }
        if class.is_parent_guidance()
            && state
                .child()
                .is_some_and(|child| child.parent_guidance_sealed)
        {
            return Err(InboundAdmissionError::GuidanceSealed);
        }
        match self.inner.lifecycle.state() {
            ConversationLifecycleState::Inactive => {
                return Err(InboundAdmissionError::Inactive);
            }
            ConversationLifecycleState::Draining | ConversationLifecycleState::Quiescent => {
                return Err(InboundAdmissionError::Shutdown);
            }
            ConversationLifecycleState::Running => {}
        }
        let permission = self
            .inner
            .durability_gate
            .enter_coordinator_commit()
            .map_err(|failure| InboundAdmissionError::DurabilityFailed {
                message: failure.diagnostic,
            })?;
        if let Some(error) = state.config.model.unavailable() {
            return Err(InboundAdmissionError::ModelUnavailable {
                diagnostic: error.to_string(),
            });
        }
        #[cfg(test)]
        let submit_gate = self
            .inner
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.submit_gate.clone());
        #[cfg(test)]
        if let Some(gate) = submit_gate {
            gate.enter();
        }
        Ok(permission)
    }

    pub(crate) fn start_or_steer_vetted(
        &self,
        content: Vec<UserContentBlock>,
        expected: Option<&AttemptId>,
        input_id: &str,
        vetted: Option<&crate::durable::hooks::HookSubmission>,
    ) -> Result<TurnInputAdmission, InboundAdmissionError> {
        let state = self.inner.lock_state();
        if let Some(crate::durable::hooks::HookSubmission {
            action: crate::durable::hooks::HookInputAction::StartOrSteer { target },
            ..
        }) = vetted
            && state.foreground.slot.as_attempt().map(|a| &a.attempt_id) != target.as_ref()
        {
            return Err(InboundAdmissionError::StaleAttempt);
        }
        let correlation = input_correlation(input_id)?;
        self.require_new_input(&correlation)?;
        let mut steering = self
            .inner
            .mailbox
            .steering
            .lock()
            .expect("steering admission");
        steering.waiting.retain(|_, sender| !sender.is_closed());
        if steering.waiting.len() >= 128 {
            return Err(InboundAdmissionError::NotSteerable);
        }
        let current = state.foreground.slot.as_attempt();
        if let Some(expected) = expected
            && current.is_none_or(|current| current.attempt_id != *expected)
        {
            return Err(InboundAdmissionError::StaleAttempt);
        }
        if state.foreground.slot.steering_blocked()
            || current.is_some_and(|current| {
                current.cancellation.is_cancelled()
                    || !steering.open
                    || steering.active.as_ref() != Some(&current.attempt_id)
            })
        {
            return Err(InboundAdmissionError::NotSteerable);
        }
        let started = current.is_none() && steering.waiting.is_empty();
        let accepted = self.accept_sourced_inbound_locked(
            &state,
            UserSource::Human,
            content,
            SemanticInboundClass::Ordinary,
            InboundKind::Message,
            Some(correlation),
        )?;
        let (sender, attempt) = tokio::sync::oneshot::channel();
        if let Some(current) = current {
            let _ = sender.send(current.attempt_id.clone());
        } else {
            steering.waiting.insert(accepted.message_id.clone(), sender);
        }
        drop(steering);
        drop(state);
        self.inner.admit_next_attempt();
        Ok(TurnInputAdmission {
            accepted,
            started,
            attempt,
        })
    }

    pub(crate) fn queue_inbound(
        &self,
        content: Vec<UserContentBlock>,
        input_id: &str,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        let state = self.inner.lock_state();
        let correlation = input_correlation(input_id)?;
        self.require_new_input(&correlation)?;
        self.accept_sourced_inbound_locked(
            &state,
            UserSource::Human,
            content,
            SemanticInboundClass::Ordinary,
            InboundKind::QueuedMessage,
            Some(correlation),
        )
    }

    pub(crate) fn steer_queued(
        &self,
        expected: &AttemptId,
        scope: &crate::durable::PendingSteerScope,
    ) -> Result<crate::durable::PendingMutationOutcome, InboundAdmissionError> {
        let state = self.inner.lock_state();
        let steering = self
            .inner
            .mailbox
            .steering
            .lock()
            .expect("steering admission");
        let current = state.foreground.slot.as_attempt();
        if current.is_none_or(|current| current.attempt_id != *expected) {
            return Err(InboundAdmissionError::StaleAttempt);
        }
        if state.foreground.slot.steering_blocked()
            || current.is_some_and(|current| {
                current.cancellation.is_cancelled()
                    || !steering.open
                    || steering.active.as_ref() != Some(&current.attempt_id)
            })
        {
            return Err(InboundAdmissionError::NotSteerable);
        }
        self.inner
            .mailbox
            .steer_pending(scope)
            .map_err(InboundAdmissionError::Mailbox)
    }

    fn require_new_input(&self, correlation: &str) -> Result<(), InboundAdmissionError> {
        if self
            .inner
            .mailbox
            .lookup_inbound(correlation)
            .map_err(InboundAdmissionError::Mailbox)?
            .is_some()
        {
            return Err(InboundAdmissionError::InvalidInputId);
        }
        Ok(())
    }
    pub(crate) fn lookup_input(
        &self,
        input_id: &str,
    ) -> Result<Option<crate::durable::inbox::InboundAcceptance>, InboundAdmissionError> {
        let correlation = input_correlation(input_id)?;
        self.inner
            .mailbox
            .lookup_inbound(&correlation)
            .map_err(InboundAdmissionError::Mailbox)
    }

    pub(crate) fn has_current_attempt(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("runtime lock")
            .foreground
            .slot
            .as_attempt()
            .is_some()
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_configuration_admissions(&self) {
        self.inner.lifecycle.wait_for_no_active_operations().await;
    }

    pub(crate) fn idle_epoch(&self) -> Result<u64, IdleBusyReason> {
        self.inner.idle_epoch_locked(&self.inner.lock_state())
    }

    pub(crate) fn claim_idle(&self, epoch: u64) -> bool {
        let Ok(state) = self.inner.state.try_lock() else {
            return false;
        };
        if state.foreground.slot.is_foreground_active()
            || state.foreground.manual_tail.is_unreaped()
            || state.foreground.recovered_continuation.is_some()
            || !self.inner.durability_gate.healthy_for_idle_claim()
            || state.health.mcp_settlement_failure.is_some()
            || state
                .foreground
                .admission_durability_cycle
                .pending_retry
                .is_some()
        {
            return false;
        }
        self.inner.lifecycle.begin_idle_drain(epoch)
    }
}

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
pub(super) enum IdleProbe {
    Durable,
    InMemory,
}

pub(super) fn input_correlation(id: &str) -> Result<String, InboundAdmissionError> {
    if !crate::durable::inbox::valid_public_input_id(id) {
        return Err(InboundAdmissionError::InvalidInputId);
    }
    Ok(format!("app-server:{id}"))
}

impl RuntimeInner {
    pub(crate) fn admit_auxiliary_work(
        &self,
        kind: crate::runtime::auxiliary::external::AuxiliaryInvocationKind,
        allowance: u8,
        cancellation: &crate::runtime::cancellation::CancellationSignal,
        hold_business_admission: bool,
    ) -> Result<
        crate::runtime::auxiliary::external::AdmittedAuxiliaryWork,
        crate::context::ContextError,
    > {
        use crate::context::{ContextError, ContextErrorKind};
        use crate::runtime::auxiliary::external::AuxiliaryInvocationKind;
        let state = self.lock_state();
        let invocation = match kind {
            AuxiliaryInvocationKind::Classification => {
                state.config.model.classification_invocation().cloned()
            }
            AuxiliaryInvocationKind::Btw => state.config.model.btw_invocation().cloned(),
            AuxiliaryInvocationKind::Title => state.config.model.title_invocation(),
        }
        .map_err(|_| {
            ContextError::new(
                ContextErrorKind::AuxiliaryNotStarted,
                "auxiliary model selection is unavailable",
            )
        })?;
        let scope = self
            .auxiliary_executor
            .general_scope(allowance, cancellation);
        let reservation = self.auxiliary_executor.reserve_general(&scope)?;
        let business_admission = hold_business_admission
            .then(|| {
                self.lifecycle
                    .try_enter_running()
                    .map_err(|_| ContextError::new(ContextErrorKind::Cancelled, "runtime closed"))
            })
            .transpose()?;
        let resources = state.config.resources.clone();
        let timeout = resources
            .configuration()
            .map_or(self.model_timeout_policy, |generation| {
                generation
                    .config
                    .timeout_policy()
                    .expect("validated timeout")
            });
        let resource_revision = resources.revision().get();
        Ok(crate::runtime::auxiliary::external::AdmittedAuxiliaryWork {
            invocation,
            resources,
            timeout,
            resource_revision,
            scope,
            reservation,
            business_admission,
        })
    }
}

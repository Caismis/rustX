//! The one admission owner: inbound acceptance, idle observation, the
//! admission worker, and the admission linearization that publishes the next
//! Attempt.

use super::*;
use crate::durable::observation::NativeObservationBatch;

/// The runtime admission worker's wake boundary.
///
/// A leaf: one `Notify` plus a closed flag, owned by the worker task and the
/// runtime. The mailbox observer wakes it on every enqueue, so an idle
/// conversation admits asynchronous inbound without any client request.
pub(super) struct WakeGate {
    /// The wake signal.
    pub(super) notify: tokio::sync::Notify,
    /// Set by explicit drain or by the runtime's `Drop`. Terminal for the
    /// worker.
    pub(super) closed: AtomicBool,
    /// Set by the worker after it has observed the closed gate and exited.
    pub(super) exited: AtomicBool,
    /// Wakes a drain waiter after worker exit.
    pub(super) exit_notify: tokio::sync::Notify,
    /// Asks the worker to re-derive configuration-adoption eligibility only.
    /// It never admits work: it covers coordinator-owned eligibility inputs
    /// that change without a lifecycle announcement.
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

/// Conservative native idle refusal; no App Server copy of execution state.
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

/// The semantic class of one trusted in-process inbound submission.
///
/// The class exists only to select the extra admission gates that one class
/// carries; both classes share the same durable acceptance linearization
/// point, the same lifecycle and durability gates, and the same ordinary
/// Agent Loop consumption. There is deliberately no second inbound path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SemanticInboundClass {
    /// Every ordinary producer, including the child's own delegation.
    Ordinary,
    /// Parent-authored in-flight guidance for a running child (Issue #193),
    /// which additionally linearizes against the child conversation's
    /// terminal seal and committed cancellation intent.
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
        // Work that waits for admission owns nothing while the published
        // catalog does not admit the configured selection: admission is closed
        // until a valid selection is committed, and committing one is exactly
        // the idle mutation this rule must leave open.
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
        // Issue #351: residency follows real semantics. A composed Goal that
        // is durably Active and armed with budget remaining still owns future
        // work, so evicting it would race its own eligible continuation.
        // Paused, Blocked, Complete, absent, an uncomposed extension, and an
        // Active Goal that is disarmed or exhausted all own nothing — an
        // exhausted Goal therefore cannot spin to pin residency forever.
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
            && self.mailbox.has_pending().map_err(|_| Busy::Durability)?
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

    /// Whether a composed Goal still owns future autonomous work.
    ///
    /// The current root profile must compose the Goal extension and the
    /// durable snapshot must still authorize continuation. This is the same
    /// answer the Goal-round admission decision uses, so residency and
    /// admission can never disagree.
    pub(super) fn goal_owns_future_work(
        &self,
        state: &CoordinatorState,
    ) -> Result<bool, crate::durable::ConversationStoreError> {
        let Some(domain) = self.composed_goal(state) else {
            return Ok(false);
        };
        domain.authorizes_continuation()
    }

    /// The Goal domain of the current composition, or `None` when this
    /// runtime's frozen root profile does not compose the Goal extension.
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

    /// Takes the one-shot model-arbitration pause for the next attempt.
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

    /// Spawns the admission worker: admits the next attempt whenever the
    /// wake gate fires (any mailbox enqueue), so idle asynchronous inbound
    /// is admitted without any client request.
    ///
    /// Spawning uses the execution-runtime handle captured at
    /// construction, so activation from any thread starts the worker.
    ///
    /// # Lifetime
    ///
    /// The worker never owns the runtime. It captures `Weak<RuntimeInner>`
    /// plus an `Arc<WakeGate>` — the minimal wait state — and it upgrades
    /// the weak handle only inside an admission step, never across an
    /// ordinary idle wait. Native manual-tail joins retain their accountable
    /// owner until actual exit. A parked worker holds no strong reference, so it
    /// cannot keep a runtime alive that has no semantic owner left.
    ///
    /// Termination is deterministic, not timed: dropping the last
    /// `Arc<RuntimeInner>` runs `RuntimeInner::drop`, which closes the wake
    /// gate and wakes the worker; the worker observes the closed gate and
    /// exits. The upgrade check is a second, independent exit path.
    pub(super) fn ensure_worker(self: &Arc<Self>) {
        if self.worker_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak = Arc::downgrade(self);
        let wake = Arc::clone(&self.wake);
        let lifecycle = self.lifecycle.clone();
        let mut catalog_changes = self.capability.catalog_changes();
        // The mailbox's shared admission wake: every ordinary inbound
        // enqueue notifies it at its publication linearization point, so an
        // idle conversation admits asynchronous inbound without any client
        // request.
        let mailbox_wake = self.mailbox.wake();
        // The execution runtime validated at construction, so activation
        // spawns the worker unconditionally: it can neither panic on a
        // missing runtime nor silently leave a conversation that never
        // admits anything.
        //
        // The worker is also the owner of the staged configuration commit
        // between Attempts. Every commit blocker either crosses a counted
        // lifecycle admission (attempts, compaction, background and subagent
        // ownership), moves the lifecycle itself, or changes inside an
        // admission pass this worker runs or is woken for. The lifecycle
        // announcement is enabled before each pass, so a blocker that settles
        // after it reruns the commit: progress is level-triggered, with no
        // client, polling or retry timer.
        self.executor.spawn(async move {
            let mut admit = false;
            let mut check_idle_install = true;
            loop {
                let lifecycle_changed = lifecycle.changed();
                tokio::pin!(lifecycle_changed);
                lifecycle_changed.as_mut().enable();
                // Retain the native owner across a concrete manual-tail join,
                // then release it before the ordinary idle wait below.
                let commit_blocked;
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
                    // Install only after this pass has offered the foreground
                    // to scheduled work and accepted input.
                    if check_idle_install {
                        inner.install_ready_async_when_idle().await;
                    }
                    let state = inner.lock_state();
                    commit_blocked = state.config.catalog_commit_blocked
                        || state.config.configuration_commit_waiting;
                }
                check_idle_install = true;
                admit = tokio::select! {
                    biased;
                    () = wake.notify.notified() => true,
                    () = mailbox_wake.notified() => true,
                    () = wake.eligibility.notified() => false,
                    // Installation itself enters and leaves a lifecycle admission.
                    // Recheck configuration blockers without retrying the identical Ready candidate.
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
            // The lifecycle has left `Running`: a candidate still staged can
            // never commit, so it is superseded before the exit boundary drain
            // waits on, and no publication follows quiescence.
            if let Some(inner) = weak.upgrade() {
                let mut state = inner.lock_state();
                inner.commit_staged_configuration_locked(&mut state);
            }
            wake.mark_exited();
            #[cfg(test)]
            wake.signal_worker_exit();
        });
    }

    /// Admits one attempt when the runtime is idle and the mailbox holds
    /// pending work.
    ///
    /// This is the **one** attempt-admission authority. Every producer —
    /// the Runtime Client human submit path, runtime/agent inbound,
    /// background completion, future subagent/fleet/external producers —
    /// publishes through the inbound mailbox and is admitted here or is
    /// consumed by the active attempt at its safe boundary.
    ///
    /// # Linearization
    ///
    /// The activation observation, the idle observation, the
    /// shutdown/admission-gate observation, the
    /// finite mailbox drain, the canonical-history commits, the attempt-id
    /// allocation, the model snapshot freeze, and the current-attempt
    /// publication all share the one coordinator lock. The mailbox drain
    /// fires its observer only into the leaf pending queue, never back into
    /// this lock. After the publication the lock is released and the
    /// attempt task is spawned, so at most one active [`AgentExecution`]
    /// exists per conversation.
    #[allow(clippy::too_many_lines)]
    pub(super) fn admit_next_attempt(self: &Arc<Self>) {
        // Test-only gate: parks before the coordinator lock, so a competing
        // publish can still enqueue while the admission is gated. The gate
        // parks only when armed and disarms after one park. The gate handle
        // is extracted before the park so the probe mutex is not held while
        // parked (a parked admission must never block a submit that holds the
        // coordinator lock and only briefly probes the gate).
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
        // Selection freezes the finite watermark (non-destructive): an
        // acceptance that linearizes after this point can never join the
        // selected batch. A storage failure here is never silently
        // swallowed (Finding 5): it is recorded, observed, and re-kicked
        // exactly once.
        let batch = match self.mailbox.select_pending_batch() {
            Ok(Some(batch)) => {
                Self::record_durability_success(&mut state, DurableOperation::SelectPendingBatch);
                // A fresh inbound batch subsumes the recovered continuation:
                // the new attempt sees the already-canonical unanswered turn
                // in its context anyway, so the one-shot permission is
                // consumed here rather than starting a second attempt later.
                batch
            }
            Ok(None) => {
                Self::record_durability_success(&mut state, DurableOperation::SelectPendingBatch);
                // No pending work is a semantic completion boundary for the
                // finite admission cycle. Only here, or after successful
                // batch adoption below, is the retry budget reset.
                Self::complete_admission_cycle(&mut state);
                // Issue #12 (M9a), phase 4 — resume only proven-safe work.
                // Startup recovery classified the crash as "admitted, no
                // external side effect ever crossed a start commit", so the
                // already-canonical user turn may continue through one **new**
                // attempt. Nothing is re-adopted and no `UserMessage` is
                // duplicated: the turn is already in the Ledger and on the
                // Surface, and the attempt runs as an explicit
                // `InitialTurnTrigger::Continuation`.
                //
                // A Class C conversation never reaches this branch: an
                // indeterminate external outcome leaves the permission unset,
                // so recovery starts nothing at all.
                if state.foreground.recovered_continuation.is_some() {
                    self.admit_continuation(state);
                    return;
                }
                // The one autonomous continuation decision (Issue #351).
                // Eligibility here is: this is the ordinary safe idle
                // admission boundary, no pending inbound won it, the Goal
                // extension is composed, no owned background or Subagent work
                // is outstanding, and the durable phase plus remaining budget
                // authorize another round. There is no activation precondition.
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
                        // Issue #351: a Goal-round durability failure is a
                        // runtime-health fact, not a Goal intent change. The
                        // absorbing durability fence closes further admission
                        // — which is why this cannot become a hot retry loop —
                        // while the durable Goal phase stays truthful.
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
        // Prepare the canonical transition **before** the durable adoption
        // commit: validate every fallible in-memory condition now, so the
        // post-commit installation is infallible (Finding 2). These checks
        // validate stable identities; committed receipts supply the content. On a validation failure
        // nothing is durably adopted and the items remain pending.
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
                        // A semantic contract failure (the durable pending
                        // item conflicts with canonical memory), not a
                        // transient storage failure: it fails closed
                        // immediately instead of consuming a storage retry.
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
        if batch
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
        // Mutation preserves identity. Every committed row is a subset of the
        // prevalidated identities; only the committed receipt supplies content.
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
        // Durable adoption completes this finite admission cycle. The next
        // cycle starts with a fresh select/adopt retry allowance.
        Self::complete_admission_cycle(&mut state);
        // Ownership transfer: the coordinator hands its conversation state
        // to the attempt. From here until settlement the coordinator holds
        // `None` and the attempt is the single mutable conversation
        // authority.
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
            // Infallible: every adopted identity was validated by
            // `prepare_commit` above under exclusive ownership.
            conversation.install_prepared(prepared);
            self.observe(ConversationObservation::CanonicalCommitted {
                attempt_id: None,
                receipt,
            });
        }
        // The adoption fact is published after its canonical messages, with
        // its exact Journal sequence, releasing the receipt the observation
        // queue is holding for it.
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

    /// Admits one **continuation** attempt over the already-canonical adopted
    /// turn recovered by startup recovery (Issue #12, M9a, recovery Class B).
    ///
    /// This shares the one admission linearization with
    /// [`RuntimeInner::admit_next_attempt`]: the caller still holds the
    /// coordinator lock, and every idle/shutdown/health/structure check has
    /// already run above. The only difference is the trigger — there is no new
    /// inbound to adopt, so the attempt runs as an explicit
    /// `InitialTurnTrigger::Continuation` and no `UserMessage` is committed a
    /// second time.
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
        if let Some(gate) = self.membership_gate.get()
            && gate.pending()
            && (submitting
                || state.foreground.recovered_continuation.is_some()
                || self.goal_owns_future_work(state).unwrap_or(true)
                || self.mailbox.has_pending().unwrap_or(true))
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
        // A ready configuration commits before this independent Attempt is
        // admitted; a candidate a real owner still blocks stays staged and the
        // Attempt runs with the last committed configuration.
        self.commit_staged_configuration_locked(state);
        if state.config.configuration_commit_waiting {
            // A ready candidate is only waiting for the capability commit
            // boundary: this Attempt must capture it, so the pass is resumed
            // by the worker once that boundary is released.
            state.config.configuration_admission_deferred = true;
            return false;
        }
        if self.runtime_catalog_preparer.get().is_some()
            && (state.config.catalog_commit_blocked
                || state.config.pending_runtime_catalog.is_some()
                || state.config.catalog_revision != self.capability.catalog_revision())
        {
            state.config.catalog_admission_deferred = true;
            // Transfer this existing kick to the worker's native frontier wait.
            self.wake.eligibility.notify_one();
            return false;
        }
        // Persistent durable failure: no new admission may begin. The one
        // authoritative failure fact lives in the runtime-owned DurabilityGate;
        // this is not a hot loop because the fact is absorbing and the worker
        // is not re-kicked once it exists.
        if self.durability_gate.is_failed() {
            return false;
        }
        // A Session whose published Model Catalog no longer admits its
        // configured selection admits nothing — no accepted inbound, recovered
        // continuation or Goal round — until a valid selection is committed;
        // committing one wakes this pass. The invocation it last resolved is
        // never a substitute.
        if state.config.model.unavailable().is_some() {
            return false;
        }
        // Live admission guard: the coordinator may only adopt inbound when
        // the active conversation is at a safe boundary (no incomplete tool
        // call without its committed ToolResult sibling). This closes the
        // window a failed tool-result batch would otherwise leave open.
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

    /// The shared tail of every admission: allocate the attempt identity,
    /// publish the current-attempt slot, freeze the model snapshot, release
    /// the lock, and spawn the attempt task.
    ///
    /// The attempt ordinal comes from the coordinator's recovered allocator,
    /// so it is never an ordinal that already entered durable authority before
    /// a restart.
    #[allow(clippy::too_many_lines)] // One native Attempt admission and input-receipt publication.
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
        // The coordinator-owned cancellation handle is the exact trigger
        // `cancel_current_attempt` requests on: the attempt task runs
        // against the same signal, so protocol cancellation always reaches
        // the loop.
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        // A one-shot child-cancellation intent (Issue #60 child side) that
        // committed before this admission linearizes here: the admitted
        // attempt starts already-cancelled, so its first model-turn
        // arbitration resolves `CancelledBeforeStart` and no provider
        // request ever starts. The intent is consumed exactly once; the
        // child is one-shot, so at most one admission can ever consume it.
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
        // The one admission publication point is also where the admitted
        // attempt becomes countable (Issue #193): the subagent child driver
        // compares this against the terminals it has observed to prove it
        // has seen every attempt an accepted steer could have opened.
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

        // The attempt model snapshot is taken at exactly this admission
        // linearization boundary, under the same lock that publishes the
        // attempt. A `model_set` that linearizes before this point is
        // observed by the attempt; one that linearizes after it affects only
        // future attempts.
        //
        // This is also the historical/future configuration boundary a restart
        // must respect: a recovered attempt is a **future** attempt and uses
        // the current session model, while a historical Request Snapshot is
        // reconstructed only from its own frozen durable facts and is never
        // rewritten to resemble the new configuration.
        let model = state
            .config
            .model
            .snapshot()
            .expect("admission checked the selection under this lock");
        // The attempt's frozen *effective* model configuration, taken at the
        // same linearization point as its resolved snapshot. A named
        // subagent with no explicit model inherits exactly this — never live
        // mutable session state, and never a composition-time capture.
        let model_config = state.config.model.config().clone();
        let model_registry = state.config.model.registry().cloned();
        // Freeze runtime execution policy at the same admission boundary as
        // the attempt's model snapshot. A later configuration change can
        // therefore affect only a future admitted attempt.
        let model_timeout_policy = state.config.resources.configuration().map_or(
            self.model_timeout_policy,
            |generation| {
                generation
                    .config
                    .timeout_policy()
                    .expect("validated generation")
            },
        );
        // The tool execution-liveness policy freezes at the same boundary
        // (Issue #204): every foreground ToolCall of this attempt runs under
        // exactly this policy value.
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
        let capability = resources.capability().clone();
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
        // The attempt **task** is a runtime-owned operation in its own
        // right, distinct from the current-attempt slot it settles into
        // (Issue #12, M9c). `finish_attempt` clears the slot and then still
        // calls back into the coordinator, so quiescence must cover the task
        // body, not just the slot. The admission is taken under the same
        // coordinator lock that publishes the slot — drain cannot linearize
        // in between because it needs that lock — and it is released only
        // after the task's final callback has returned.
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
            // The poison guard arms for the entire lending window: an unwind
            // before the state is returned transitions the slot to
            // `Poisoned` instead of leaving a phantom `Attempt` that hangs
            // drain forever (Issue #606).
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
            // The drain acknowledgement covers the task's runtime reference.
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
            // Atomic acceptance advanced this exact round once.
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

    /// Submits one ordinary inbound message under an explicit provenance.
    ///
    /// This is the exact same admission path as
    /// [`ConversationRuntime::submit_inbound`] — the same lifecycle gate,
    /// the same durability-health gate, the same one durable acceptance
    /// linearization — with the provenance supplied by a trusted in-process
    /// owner instead of fixed to `Human`. The subagent child runtime driver
    /// (Issue #60) uses it to enter the delegated task with
    /// `UserSource::Agent(parent)`; IPC itself never appends anything.
    pub(crate) fn submit_sourced_inbound(
        &self,
        source: UserSource,
        content: Vec<UserContentBlock>,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        self.admit_sourced_inbound(source, content, SemanticInboundClass::Ordinary)
    }

    /// The shared admission path of every trusted in-process inbound
    /// producer.
    pub(super) fn admit_sourced_inbound(
        &self,
        source: UserSource,
        content: Vec<UserContentBlock>,
        class: SemanticInboundClass,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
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
        // Issue #63 (Finding 1): the one coordinator lock is held across the
        // lifecycle/shutdown check, the durability-failure check, **and**
        // the durable acceptance, so a successful acceptance and shutdown
        // have one total ordering. Shutdown therefore linearizes either
        // entirely before the acceptance (and the acceptance fails with
        // `Shutdown`) or entirely after it (and the acceptance is a legal
        // pre-shutdown success). Holding the coordinator lock here nests
        // only the mailbox/store and the DurabilityGate locks inside it, the
        // same order the admission worker already takes; no mailbox/store →
        // coordinator edge exists, so the lock graph stays acyclic. The
        // guard is deliberately kept alive (underscore binding) for the
        // whole acceptance even though the absorbing failure fact itself is
        // read from the DurabilityGate.
        self.submit_or_queue(source, content, class, None)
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
        let (accepted, started) = self
            .inner
            .store
            .accept_and_start_attempt(
                InboundDraft {
                    message_id: None,
                    source,
                    kind: InboundKind::Message,
                    content,
                    timestamp: self.inner.clock.now(),
                    correlation,
                },
                attempt_id,
            )
            .map_err(|error| InboundAdmissionError::Mailbox(MailboxError::Durable(error)))?;
        let Some((adopted, events)) = started else {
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
        // The durable acceptance linearization point: the sequence, the
        // deterministic message identity, the pending record, and (when a
        // producer supplies one) the correlation commit here before success
        // is returned.
        let accepted = self
            .inner
            .mailbox
            .accept_draft(InboundDraft {
                message_id: None,
                source,
                kind,
                content,
                timestamp: self.inner.clock.now(),
                correlation,
            })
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
        // The child conversation's guidance seal (Issue #193) is absorbing
        // and outranks every other admission gate: once it commits, no
        // parent-authored guidance can reach an Agent Loop boundary, and
        // saying so precisely is what makes the terminal race provable. It
        // is read here, inside the very critical section that performs the
        // durable acceptance below, so acceptance and the seal have one
        // total order. Only a native child activation seals its local inbox.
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
        // Explicit refusal, ordered with catalog publication and model
        // commits by this lock: nothing is accepted for a selection the
        // Session's published catalog does not admit.
        if let Some(error) = state.config.model.unavailable() {
            return Err(InboundAdmissionError::ModelUnavailable {
                diagnostic: error.to_string(),
            });
        }
        // The parent Agent registry owns message-versus-interrupt arbitration.
        // Envelopes already on its reliable lane won admission before stopping;
        // child cancellation must not retroactively reject their durable input.
        // Test-only gate: parked while holding the coordinator lock, after
        // the shutdown/activation decision and before the durable acceptance,
        // so a race regression can prove shutdown cannot slip between the
        // decision and the commit. The gate handle is extracted before the
        // park so the probe mutex is not held while parked.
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

    /// Admit input and its precise routing decision under the native
    /// coordinator and terminal-steering gate, in that order.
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
        // This runs the existing bounded native admission pass. A staged
        // configuration may defer it; no second Agent Loop is constructed.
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

    /// Promote one exact row or the observed queue into the running attempt.
    /// The durable transaction preserves the original submission identities.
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
        // Hold both locks across the writer so a model boundary cannot select
        // a disagreeing batch and a replacement attempt cannot adopt the rows.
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

    /// Closes native admission through the existing shared drain owner. No
    /// busy owner is cancelled by an idle claim. Settlement remains asynchronous.
    pub(crate) fn claim_idle(&self, epoch: u64) -> bool {
        // Residency holds its own publication lock. Never wait there behind
        // coordinator storage work: contention is a conservative idle refusal.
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

/// Advisory cache release never acquires persistence evidence or idle authority.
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
    /// `admit_auxiliary_work` (Issue #606): the coordinator-side auxiliary
    /// admission critical section. Under the coordinator lock it freezes
    /// the model invocation selected for `kind`, reserves generic capacity
    /// on the runtime's own `AuxiliaryExecutor`, optionally holds a
    /// business admission, and returns one frozen work package the
    /// extracted external service executes — it never sees the
    /// coordinator state itself.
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

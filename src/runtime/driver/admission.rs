use super::*;
use crate::runtime::inbound::SteeringTarget;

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

fn admission_error(error: MailboxError, public_input: bool) -> InboundAdmissionError {
    if public_input
        && matches!(
            error,
            MailboxError::Durable(rustx_session::StoreError::CorrelationConflict { .. })
        )
    {
        InboundAdmissionError::InvalidInputId
    } else {
        InboundAdmissionError::Mailbox(error)
    }
}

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
        use IdleBusyReason as Busy;
        let epoch = self.lifecycle.idle_epoch().ok_or(Busy::LifecycleOwner)?;
        if state.foreground.slot.is_foreground_active()
            || state.foreground.manual_tail.is_unreaped()
        {
            return Err(Busy::Foreground);
        }
        let admissible = state.config.model.unavailable().is_none();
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
        if admissible
            && self
                .goal_owns_future_work(state)
                .map_err(|_| Busy::Durability)?
        {
            return Err(Busy::AutonomousExtension);
        }
        if admissible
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
    ) -> Result<bool, rustx_session::StoreError> {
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
                        use rustx_declarations::capabilities::selection::CodeMode;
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
    ) -> Result<ContextRuntime, rustx_model::context::error::ContextError> {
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

    pub(super) fn publish_adoption(
        self: &Arc<Self>,
        mut state: MutexGuard<'_, CoordinatorState>,
        start: rustx_session::inbox::AttemptStart,
    ) {
        let rustx_session::inbox::AttemptStart {
            mut adopted,
            events,
            ready,
        } = start;
        let adoption = adopted.adoption.take();
        if let Some(super::foreground::IdleConversation::Owned(conversation)) =
            state.foreground.slot.idle_conversation_mut()
        {
            for (prepared, _) in adopted.into_commits() {
                conversation.install_prepared(prepared);
            }
        }
        if let Some(adoption) = adoption
            && let Some(fanout) = self.pending.get()
        {
            RuntimeObserver::publish_native_batch(fanout, &adoption);
        }
        self.launch_task(state, ready, Some(&events[1]), None);
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn launch_task(
        self: &Arc<Self>,
        mut state: MutexGuard<'_, CoordinatorState>,
        ready: Ready,
        opening_turn: Option<&rustx_events::types::RuntimeEventEnvelope>,
        staged: Option<(rustx_session::PendingBatch, u64)>,
    ) {
        let attempt_id = ready.attempt.clone();
        let conversation = if let TaskAction::Tools(batch) = &ready.action {
            super::SessionDriver::working_set(self.store.tool_input(&batch.order))
        } else {
            match state.foreground.slot.hydrate(&self.store) {
                Ok(_) => Ok(state.foreground.slot.lend().expect("idle working set")),
                Err(error) => Err(error),
            }
        };
        let conversation = match conversation {
            Ok(conversation) => conversation,
            Err(error) => {
                self.record_durability_failure(
                    &mut state,
                    DurableOperation::HydrateConversation,
                    error.to_string(),
                );
                return;
            }
        };
        let goal = ready.goal.clone().or_else(|| {
            staged
                .as_ref()
                .and_then(|(batch, _)| rustx_session::inbox::admitted_goal(&batch.items))
        });
        Self::complete_admission_cycle(&mut state);
        let mut capability = state.config.resources.capability().clone();
        Arc::make_mut(&mut capability).permission_mode = state.config.effective_approval_mode;
        match capability.with_collaboration(&self.role, &self.tool_runtime, &attempt_id) {
            Ok(Some(snapshot)) => capability = Arc::new(snapshot),
            Ok(None) => {}
            Err(error) => eprintln!("Collaboration tools unavailable: {error}"),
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
                goal,
            })
            .map_err(|_| ())
            .expect("foreground idleness proven under this lock");
        state.foreground.admitted_attempts = state.foreground.admitted_attempts.saturating_add(1);
        {
            let mut steering = self.mailbox.steering.lock().expect("steering admission");
            steering.target = SteeringTarget::Active(attempt_id.clone());
            for message in &ready.input {
                if let Some(receipt) = steering.waiting.remove(message) {
                    let _ = receipt.send(attempt_id.clone());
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
        if let Some(turn) = opening_turn
            && let Some(fanout) = self.pending.get()
        {
            RuntimeObserver::publish_native_batch(fanout, turn);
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
                    ready,
                    conversation,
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

impl SessionDriver {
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
                &key,
                &content,
                rustx_session::hooks::HookInputAction::Submit,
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
        self.finish_vetted(vetted.as_deref(), result)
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
    ) -> Result<Vec<rustx_session::PeerAnswer>, String> {
        self.inner
            .store
            .peer_answers(entries, bytes)
            .map_err(|e| e.to_string())
    }

    pub(crate) fn lookup_peer(
        &self,
        key: &str,
    ) -> Result<Option<rustx_session::PeerReceipt>, String> {
        self.inner.store.lookup_peer(key).map_err(|e| e.to_string())
    }

    pub(crate) fn accept_peer(
        &self,
        key: &str,
        session_id: &str,
        name: &str,
        text: &str,
        expected: Option<&AttemptId>,
    ) -> Result<rustx_session::PeerReceipt, String> {
        let state = self.inner.lock_state();
        let content = vec![UserContentBlock::Text(
            rustx_transcript::message::content::TextBlock {
                text: text.to_owned(),
            },
        )];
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
                && steering.target.active() == expected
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
        Ok(rustx_session::PeerReceipt {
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
            vec![UserContentBlock::Text(
                rustx_transcript::message::content::TextBlock {
                    text: text.to_owned(),
                },
            )],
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
        self.submit_locked(
            self.inner.lock_state(),
            source,
            content,
            class,
            correlation,
            None,
        )
    }

    #[cfg(test)]
    fn admission_parked(&self) -> bool {
        self.inner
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
            })
    }

    fn can_dispatch_input(&self, state: &mut CoordinatorState) -> bool {
        #[cfg(test)]
        if self.admission_parked() {
            return false;
        }
        state.config.staged_configuration.is_none()
            && state.config.pending_runtime_catalog.is_none()
            && self.inner.prepare_dispatch(state)
            && !self.inner.membership_deferred(true, || true)
            && state.config.model.unavailable().is_none()
    }

    fn submit_locked(
        &self,
        mut state: MutexGuard<'_, CoordinatorState>,
        source: UserSource,
        content: Vec<UserContentBlock>,
        class: SemanticInboundClass,
        correlation: Option<String>,
        receipt: Option<tokio::sync::oneshot::Sender<AttemptId>>,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        use rustx_session::inbox::Submitted;
        let public_input = receipt.is_some();
        let pending = |accepted: InboundAdmission| {
            if let Some(sender) = receipt {
                self.inner
                    .mailbox
                    .steering
                    .lock()
                    .expect("steering admission")
                    .waiting
                    .insert(accepted.message_id.clone(), sender);
            }
            accepted
        };
        let permission = self.allow_inbound(&state, class, &content)?;
        let from_agent = matches!(source, UserSource::Agent { .. });
        let draft = InboundDraft {
            message_id: None,
            source,
            kind: if from_agent {
                rustx_transcript::message::types::ProducerTrigger::Actionable.inbound_kind()
            } else {
                InboundKind::Message
            },
            content,
            timestamp: self.inner.clock.now(),
            correlation,
        };
        if from_agent || !self.can_dispatch_input(&mut state) {
            let accepted = self.enqueue_draft(draft, public_input)?;
            drop(permission);
            return Ok(pending(accepted));
        }
        let schedules = self.inner.tool_runtime.schedule().binding().is_some();
        let publication = self.inner.mailbox.pending_publication();
        let _journal = self
            .inner
            .pending
            .get()
            .map(|fanout| fanout.admission_publication());
        let result = if public_input {
            self.inner.store.start_input(draft, schedules)
        } else if draft.source == UserSource::Fleet {
            self.inner.store.accept_and_start_fleet(draft, schedules)
        } else {
            self.inner.store.accept_and_start_attempt(draft, schedules)
        }
        .map_err(|error| admission_error(MailboxError::Durable(error), public_input))?;
        let (receipt, mut start) = match result {
            Submitted::Accepted(accepted) => {
                if accepted.transcript_cursor.is_none()
                    && !(accepted.retried && accepted.message.source == UserSource::Fleet)
                {
                    publication.publish_acceptance(&accepted);
                    self.inner.mailbox.wake().notify_one();
                }
                return Ok(pending(InboundAdmission {
                    message_id: accepted.message_id,
                    inbound_sequence: accepted.sequence,
                }));
            }
            Submitted::Started(receipt, start) => (receipt, *start),
        };
        let admission = pending(InboundAdmission {
            message_id: receipt.message_id,
            inbound_sequence: receipt.inbound_sequence,
        });
        start.adopted = publication.publish_adoption(start.adopted);
        drop(publication);
        drop(permission);
        self.inner.publish_adoption(state, start);
        Ok(admission)
    }

    pub(super) fn accept_human_input(
        &self,
        state: &CoordinatorState,
        content: Vec<UserContentBlock>,
        kind: InboundKind,
        correlation: String,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        let _permission = self.allow_inbound(state, SemanticInboundClass::Ordinary, &content)?;
        self.enqueue_draft(
            InboundDraft {
                message_id: None,
                source: UserSource::Human,
                kind,
                content,
                timestamp: self.inner.clock.now(),
                correlation: Some(correlation),
            },
            true,
        )
    }

    fn enqueue_draft(
        &self,
        draft: InboundDraft,
        public_input: bool,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        let accepted = if public_input {
            self.inner
                .mailbox
                .accept_pending(|| self.inner.store.queue_input(draft))
        } else if draft.source == UserSource::Fleet {
            self.inner
                .mailbox
                .accept_pending(|| self.inner.store.accept_fleet(draft))
        } else {
            self.inner.mailbox.accept_draft(draft)
        }
        .map_err(|error| admission_error(error, public_input))?;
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
    ) -> Result<rustx_transcript::runtime::types::DurabilityCommitGuard, InboundAdmissionError>
    {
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
        correlation: String,
        vetted: Option<&rustx_session::hooks::HookSubmission>,
    ) -> Result<TurnInputAdmission, InboundAdmissionError> {
        let state = self.inner.lock_state();
        // Only a refusal bypasses the writer. A lost reply must not turn
        // a previously accepted ID into permission to resubmit.
        let refuse = |reason| {
            let accepted = self
                .inner
                .mailbox
                .lookup_inbound(&correlation)
                .map_err(InboundAdmissionError::Mailbox)?;
            Err(if accepted.is_some() {
                InboundAdmissionError::InvalidInputId
            } else {
                reason
            })
        };
        let mut steering = self
            .inner
            .mailbox
            .steering
            .lock()
            .expect("steering admission");
        steering.waiting.retain(|_, sender| !sender.is_closed());
        if steering.waiting.len() >= 128 {
            return refuse(InboundAdmissionError::NotSteerable);
        }
        let current = state
            .foreground
            .slot
            .as_attempt()
            .filter(|_| !matches!(steering.target, SteeringTarget::Completed));
        if let Some(rustx_session::hooks::HookSubmission {
            action: rustx_session::hooks::HookInputAction::StartOrSteer { target },
            ..
        }) = vetted
            && current.map(|a| &a.attempt_id) != target.as_ref()
        {
            return refuse(InboundAdmissionError::StaleAttempt);
        }
        if let Some(expected) = expected
            && current.is_none_or(|current| current.attempt_id != *expected)
        {
            return refuse(InboundAdmissionError::StaleAttempt);
        }
        if state.foreground.slot.steering_blocked()
            || current.is_some_and(|current| {
                current.cancellation.is_cancelled()
                    || steering.target.active() != Some(&current.attempt_id)
            })
        {
            return refuse(InboundAdmissionError::NotSteerable);
        }
        let started = current.is_none() && steering.waiting.is_empty();
        let (sender, attempt) = tokio::sync::oneshot::channel();
        let accepted = if let Some(current) = current {
            let accepted =
                self.accept_human_input(&state, content, InboundKind::Message, correlation)?;
            let _ = sender.send(current.attempt_id.clone());
            accepted
        } else {
            drop(steering);
            self.submit_locked(
                state,
                UserSource::Human,
                content,
                SemanticInboundClass::Ordinary,
                Some(correlation),
                Some(sender),
            )?
        };
        Ok(TurnInputAdmission {
            accepted,
            started,
            attempt,
        })
    }

    pub(crate) fn queue_inbound(
        &self,
        content: Vec<UserContentBlock>,
        correlation: String,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        let state = self.inner.lock_state();
        self.accept_human_input(&state, content, InboundKind::QueuedMessage, correlation)
    }

    pub(crate) fn steer_queued(
        &self,
        expected: &AttemptId,
        scope: &rustx_session::PendingSteerScope,
    ) -> Result<rustx_session::PendingMutationOutcome, InboundAdmissionError> {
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
                    || steering.target.active() != Some(&current.attempt_id)
            })
        {
            return Err(InboundAdmissionError::NotSteerable);
        }
        self.inner
            .mailbox
            .steer_pending(scope)
            .map_err(InboundAdmissionError::Mailbox)
    }

    #[cfg(test)]
    pub(crate) fn lookup_input(
        &self,
        input_id: &str,
    ) -> Result<Option<rustx_session::inbox::InboundAcceptance>, InboundAdmissionError> {
        let correlation = rustx_session::inbox::input_correlation(input_id)
            .ok_or(InboundAdmissionError::InvalidInputId)?;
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

impl RuntimeInner {
    pub(crate) fn admit_auxiliary_work(
        &self,
        kind: crate::runtime::auxiliary::external::AuxiliaryInvocationKind,
        allowance: u8,
        cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
        hold_business_admission: bool,
    ) -> Result<
        crate::runtime::auxiliary::external::AdmittedAuxiliaryWork,
        rustx_model::context::error::ContextError,
    > {
        use crate::runtime::auxiliary::external::AuxiliaryInvocationKind;
        use rustx_model::context::error::{ContextError, ContextErrorKind};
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

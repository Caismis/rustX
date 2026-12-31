use super::*;

#[derive(Debug, Clone)]
pub(crate) struct NativeAttemptSettlement {
    pub ordinal: u64,
    pub attempt_id: AttemptId,
    pub outcome: NativeAttemptOutcome,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum NativeAttemptOutcome {
    Completed,
    Cancelled,
    TimedOut,
    LimitExceeded,
    ModelFailed,
    MissingWorkflowOutput,
    RuntimeFailed,
}

impl NativeAttemptOutcome {
    pub(super) fn from_execution(outcome: &crate::events::types::AttemptOutcome) -> Self {
        use crate::events::types::{AttemptFailure, AttemptOutcome};
        match outcome {
            AttemptOutcome::Completed { .. } => Self::Completed,
            AttemptOutcome::Cancelled { .. } => Self::Cancelled,
            AttemptOutcome::TimedOut => Self::TimedOut,
            AttemptOutcome::LimitExceeded { .. } => Self::LimitExceeded,
            AttemptOutcome::Failed {
                error: AttemptFailure::Model { .. },
            } => Self::ModelFailed,
            AttemptOutcome::Failed {
                error:
                    AttemptFailure::Runtime {
                        error: crate::runtime::types::RuntimeError::MissingWorkflowOutput,
                    },
            } => Self::MissingWorkflowOutput,
            AttemptOutcome::Failed {
                error: AttemptFailure::Runtime { .. },
            } => Self::RuntimeFailed,
        }
    }
}

/// A cancellation request failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelAttemptError {
    /// No attempt with the given identity is currently cancellable.
    NoCurrentAttempt,
    /// Cancellation was requested but pausing admission or the active Goal failed.
    PauseFailed {
        /// The durable or lifecycle diagnostic that refused the pause.
        diagnostic: String,
    },
}

impl RuntimeInner {
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_lines)]
    pub(super) async fn run_attempt(
        self: &Arc<Self>,
        attempt_id: AttemptId,
        conversation: ConversationState,
        fresh: Option<FreshInboundTurn>,
        first_turn_started: bool,
        staged: Option<crate::runtime::inbound::InboundBatch>,
        cancellation: &AgentCancellation,
        model: AttemptModelSnapshot,
        model_timeout_policy: ModelTimeoutPolicy,
        tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy,
        approval_mode: ApprovalMode,
        resources: Arc<RuntimeResourceSnapshot>,
        model_config: crate::model::session::SessionModelConfig,
        model_registry: Option<crate::model::invocation::ModelBindingRegistry>,
        lease: crate::capabilities::AttemptCapabilityLease,
    ) -> crate::agent::AgentExecutionResult {
        let observer = RuntimeObserver::new(self);
        let monotonic_clock = Arc::clone(&self.monotonic_clock);
        let context_runtime = self
            .context_runtime_with_assembly(
                &model,
                resources.context_assembly().clone(),
                model_timeout_policy,
                &resources,
                Arc::new(self.auxiliary_executor.clone()),
            )
            .expect("admission validated this model against the session context policy");
        let mut context_runtime = context_runtime.with_runtime_resources(&resources);
        if let Some(registry) = self.subagents.clone() {
            context_runtime
                .native_composition
                .with_delegates(Arc::new(move || registry.delegated_work()));
        }
        let (
            record_changes,
            last_permission_reminder_mode,
            permission_task_message,
            recovered_permission_task_message,
            goal_executor,
        ) = {
            let mut state = self.lock_state();
            (
                state
                    .child()
                    .and_then(|child| child.parent_turn_permits)
                    .is_none(),
                state.config.last_permission_reminder_mode,
                state.config.permission_task_message.clone(),
                state.foreground.recovered_permission_task_message.take(),
                state
                    .foreground
                    .slot
                    .as_attempt()
                    .filter(|attempt| attempt.attempt_id == attempt_id)
                    .and_then(|attempt| match &attempt.provenance {
                        AttemptProvenance::GoalContinuation(goal)
                        | AttemptProvenance::RecoveredGoalContinuation(goal) => Some(goal.clone()),
                        _ => None,
                    }),
            )
        };
        let execution_policy = crate::agent::execution::AgentExecutionRuntimePolicy {
            asynchronous: Some(Arc::new(
                super::asynchronous_compaction::RuntimeCompactionCoordinator(Arc::downgrade(self)),
            )),
            workspace_changes: if record_changes && self.role.is_root() {
                Some(crate::workspace_changes::ChangeRecording::start(
                    attempt_id.clone(),
                    self.tool_runtime.workspace(),
                    Arc::clone(&self.tool_runtime.workspace_changes),
                    cancellation.signal().child(),
                ))
            } else {
                None
            },
            model_timeout_policy,
            tool_deadline_policy,
            monotonic_clock,
            subagent_context: self
                .subagents
                .is_some()
                .then_some(model_registry)
                .flatten()
                .map(|models| {
                    let mut context = crate::runtime::subagent::NativeExecutionContext::new(
                        self.capability.clone(),
                        attempt_id.clone(),
                        Arc::clone(&resources),
                        model_config,
                        models,
                        approval_mode,
                        crate::runtime::subagent::InheritedExecutionPolicy {
                            model_timeout: model_timeout_policy,
                            tool_deadline: tool_deadline_policy,
                        },
                    )
                    .with_workflow_models(self.auxiliary_executor.clone());
                    if let Some(registry) = self.subagents.clone() {
                        context = context.with_agent_registry(std::sync::Arc::new(registry));
                    }
                    context
                }),
            workflow_output: self.role.workflow_output(),
            approval_mode,
            last_permission_reminder_mode,
            permission_task_message,
            recovered_permission_task_message,
        };
        let workspace_changes = execution_policy.workspace_changes.clone();
        let auxiliary_invocation = model.summary_invocation().clone();
        let request = AgentExecutionRequest {
            agent_id: self.agent_id.clone(),
            conversation_id: self.conversation_id.clone(),
            attempt_id: attempt_id.clone(),
            conversation,
            initial_turn_trigger: match fresh {
                Some(fresh) => InitialTurnTrigger::FreshInbound(fresh),
                None => InitialTurnTrigger::Continuation,
            },
            model,
        };
        let reviewer = std::sync::Arc::new(
            crate::runtime::permission::review::AuxiliaryPermissionReviewer::new(
                self.auxiliary_executor.clone(),
                auxiliary_invocation,
                model_timeout_policy,
                resources.revision().get(),
                cancellation.signal().child(),
            ),
        );
        let lifecycle = crate::agent::AttemptLifecycle::inert()
            .with_native_interaction(self.interaction.clone())
            .with_approval_mode_and_reviewer(approval_mode, reviewer);
        #[cfg(test)]
        let lifecycle = {
            let test_policy = self
                .test_pre_tool_policy
                .lock()
                .expect("test pre-tool policy lock")
                .take();
            match test_policy {
                Some(policy) => lifecycle.with_pre_tool_policy(policy),
                None => lifecycle,
            }
        };
        let mut execution = AgentExecution::new(
            request,
            lease,
            cancellation,
            execution_policy,
            context_runtime,
            &self.tool_runtime,
            lifecycle,
        )
        .expect("the conversation runtime derives its identity from this tool runtime");
        if let crate::runtime::recovery::ResumeDisposition::ResumeToolBatch(batch) =
            self.recovery.resume()
            && batch.attempt_id == attempt_id
        {
            execution.resume_tool_batch = Some(batch);
        }
        if let Some(goal) = goal_executor {
            execution.bind_goal_executor(goal);
        }
        #[cfg(test)]
        {
            let pause = self
                .probe
                .lock()
                .expect("coordinator probe lock poisoned")
                .as_mut()
                .and_then(|probe| probe.start_boundary_pause.take());
            if let Some(pause) = pause {
                execution.install_start_boundary_pause(pause);
            }
            if let Some(pause) = self.take_model_arbitration_pause() {
                execution.install_model_arbitration_pause(pause);
            }
            let pause = self
                .probe
                .lock()
                .expect("coordinator probe lock poisoned")
                .as_mut()
                .and_then(|probe| probe.tool_start_pause.take());
            if let Some(pause) = pause {
                execution.install_tool_start_pause(pause);
            }
        }
        execution.observe(&observer);
        execution.next_turn_started = first_turn_started;
        if let crate::runtime::recovery::ResumeDisposition::ResumeRequest {
            attempt_id: owner,
            turn,
        } = self.recovery.resume()
            && owner == attempt_id
        {
            execution.resume_request_turn(turn);
        }
        execution.staged_inbound = staged.map(crate::agent::execution::StagedInbound::Initial);
        let settled = execution.run_to_settlement().await;
        {
            let mut steering = self.mailbox.steering.lock().expect("steering admission");
            if steering.active.as_ref() == Some(&attempt_id) {
                steering.open = false;
            }
        }

        if let Some(changes) = workspace_changes {
            // The optional card belongs to this runtime, not the Agent Loop.
            // Cancelled observations cannot hold terminal publication or the
            // subsequent coordinator handoff behind a Git process/filter.
            changes.finish().await;
        }
        settled.publish()
    }

    #[allow(clippy::needless_pass_by_value)]
    pub(super) fn finish_attempt(
        self: &Arc<Self>,
        attempt_id: AttemptId,
        result: crate::agent::AgentExecutionResult,
    ) {
        #[cfg(test)]
        let restore_gate = self
            .probe
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|probe| probe.before_restore_gate.clone());
        #[cfg(test)]
        if let Some(gate) = restore_gate {
            gate.enter();
        }
        {
            let mut state = self.lock_state();
            let durable_failure = result.durable_failure.clone();
            let ordinal = state.foreground.admitted_attempts;
            state.foreground.latest_settlement = Some(NativeAttemptSettlement {
                ordinal,
                attempt_id: attempt_id.clone(),
                outcome: NativeAttemptOutcome::from_execution(&result.outcome),
            });
            state.foreground.retained_inbox = result.retained_inbox;
            if let Some(fanout) = self.pending.get() {
                fanout.child_settled();
            }
            let finished = state
                .foreground
                .slot
                .finish_attempt(&attempt_id, result.conversation);
            state.config.permission_task_message = result.permission_task_message;
            state.config.last_permission_reminder_mode = result.permission_reminder_consumed;
            if let Some(diagnostic) = durable_failure {
                let operation = match result.durable_failure_kind {
                    Some(crate::agent::DurableFailureKind::Compaction) => {
                        DurableOperation::CanonicalCommit
                    }
                    Some(crate::agent::DurableFailureKind::RequestStart) => {
                        DurableOperation::RequestStart
                    }
                    Some(crate::agent::DurableFailureKind::EventJournal) => {
                        DurableOperation::EventJournal
                    }
                    _ => DurableOperation::CanonicalCommit,
                };
                self.record_durability_failure(&mut state, operation, diagnostic);
            }
            drop(finished);
            self.settlement.notify_waiters();
            #[cfg(test)]
            let settlement_gate = self
                .probe
                .lock()
                .expect("coordinator probe lock poisoned")
                .as_ref()
                .and_then(|probe| probe.settlement_gate.clone());
            #[cfg(test)]
            if let Some(gate) = settlement_gate {
                gate.enter();
            }
        }
        self.settle_abandoned_async_capture(Some(&attempt_id));
        #[cfg(test)]
        let attempt_exit_gate = self
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.attempt_exit_gate.clone());
        #[cfg(test)]
        if let Some(gate) = attempt_exit_gate {
            gate.enter();
        }
        // Settlement hands the freed foreground back to the single admission
        // worker pass order (reap → catalogs → staged config → scheduled →
        // attempt); no inline successor admission here (Issue #606).
        self.wake.notify.notify_one();
    }
}

impl ConversationRuntime {
    pub(crate) fn fleet_attempt(&self) -> Option<AttemptId> {
        self.inner
            .lock_state()
            .foreground
            .slot
            .as_attempt()
            .map(|attempt| attempt.attempt_id.clone())
    }

    /// Requests cancellation of one named current attempt, durably pausing
    /// the Goal when that attempt is an autonomous Goal continuation.
    ///
    /// Acceptance is not terminal settlement: actual settlement remains
    /// owned by the Agent Loop and is observed asynchronously. The
    /// attempt-id check under the coordinator lock guarantees that the
    /// cancellation signal is never delivered to a *different* attempt that
    /// was admitted after the named one settled.
    ///
    /// # Ordering (Issue #351)
    ///
    /// Under the one coordinator lock, which also owns Goal-round admission
    /// and the Goal control commit boundary:
    ///
    /// 1. prove the named attempt is the current attempt and read its
    ///    runtime-owned `AttemptProvenance`;
    /// 2. if — and only if — it is an autonomous Goal continuation, durably
    ///    commit `Active -> Paused` only while its admitted `GoalRef` is current;
    /// 3. request cancellation of that same attempt;
    /// 4. report success once the matching pause (if required) and cancellation
    ///    have won. Stale authority requires no pause and still succeeds.
    ///
    /// Because the durable pause commits **before** cancellation is
    /// requested, the matching authority cannot immediately restart. A newer
    /// Goal revision is left unchanged: the old attempt has no pause authority
    /// over later user intent. Settlement clears the named attempt under this
    /// same lock; a later interrupt returns `NoCurrentAttempt`.
    /// Because provenance decides step 2, cancelling an ordinary Human
    /// attempt never pauses an Active Goal merely because one exists — not
    /// even a Human attempt during which the model called `create_goal`.
    ///
    /// # Errors
    ///
    /// Returns [`CancelAttemptError::NoCurrentAttempt`] when no attempt with
    /// the given identity is currently cancellable, and
    /// [`CancelAttemptError::PauseFailed`] when storage or lifecycle refusal
    /// prevents the pause operation. A stale/superseded `GoalRef` returning
    /// `Ok(None)` is success: no newer authority is substituted or retried.
    /// The failure case never fabricates a pause: cancellation of
    /// that exact attempt is still requested (containment), and a genuine
    /// storage failure is recorded through the runtime's own absorbing
    /// durability authority, which fences all further admission — so no later
    /// Goal round can be admitted even though the phase still reads `Active`.
    pub fn cancel_current_attempt(
        &self,
        attempt_id: &AttemptId,
    ) -> Result<AttemptId, CancelAttemptError> {
        let mut state = self.inner.lock_state();
        if state
            .foreground
            .slot
            .as_attempt()
            .is_none_or(|current| current.attempt_id != *attempt_id)
        {
            return Err(CancelAttemptError::NoCurrentAttempt);
        }
        self.cancel_attempt_locked(&mut state)
    }

    /// Selects and cancels the native current attempt under one coordinator lock.
    ///
    /// This is the current-attempt control operation used by clients. It does
    /// not obtain an execution identity from an observation. Selection, the
    /// exact admitted Goal pause (when required), and cancellation are one
    /// critical section shared with settlement and successor admission. The
    /// returned identity belongs to that operation even if settlement and a
    /// successor admission precede delivery of the acceptance receipt.
    /// Acceptance does not claim terminal settlement.
    ///
    /// # Errors
    /// Returns [`CancelAttemptError::NoCurrentAttempt`] if no native attempt is
    /// current, or the same [`CancelAttemptError::PauseFailed`] containment
    /// result as [`Self::cancel_current_attempt`].
    pub fn cancel_active_attempt(&self) -> Result<AttemptId, CancelAttemptError> {
        let mut state = self.inner.lock_state();
        self.cancel_attempt_locked(&mut state)
    }

    pub(super) fn cancel_attempt_locked(
        &self,
        state: &mut CoordinatorState,
    ) -> Result<AttemptId, CancelAttemptError> {
        let current = state
            .foreground
            .slot
            .as_attempt()
            .ok_or(CancelAttemptError::NoCurrentAttempt)?;
        let attempt_id = current.attempt_id.clone();
        let steering = self
            .inner
            .mailbox
            .steering
            .lock()
            .expect("steering admission");
        let closed = steering.active.as_ref() == Some(&attempt_id) && !steering.open;
        drop(steering);
        let cancellation = current.cancellation.clone();
        if closed {
            let _ = cancellation.request_cancel(CancellationReason::UserRequested);
            return Ok(attempt_id);
        }
        let stop = self.inner.store.stop_admission();
        let pause = match &current.provenance {
            AttemptProvenance::GoalContinuation(expected)
            | AttemptProvenance::RecoveredGoalContinuation(expected) => {
                self.inner.tool_runtime.goal().map(|domain| {
                    self.inner
                        .mailbox
                        .with_running_commit(|| domain.pause_if_current(expected))
                })
            }
            _ => None,
        };
        let failure = match (stop, pause) {
            (Err(error), _) | (Ok(()), Some(Ok(Err(error)))) => {
                let diagnostic = error.to_string();
                self.inner.record_durability_failure(
                    state,
                    DurableOperation::GoalPause,
                    diagnostic.clone(),
                );
                Some(diagnostic)
            }
            (Ok(()), None | Some(Ok(Ok(_)))) => None,
            (Ok(()), Some(Err(error))) => Some(error.to_string()),
        };
        let _ = cancellation.request_cancel(CancellationReason::UserRequested);
        match failure {
            None => Ok(attempt_id),
            Some(diagnostic) => Err(CancelAttemptError::PauseFailed { diagnostic }),
        }
    }

    pub(crate) fn cancel_current_or_next_attempt(
        &self,
        reason: CancellationReason,
    ) -> Option<AttemptId> {
        let mut state = self.inner.lock_state();
        if let Some(current) = state.foreground.slot.as_attempt() {
            let _ = current.cancellation.request_cancel(reason);
            return Some(current.attempt_id.clone());
        }
        state.foreground.one_shot_cancel = Some(reason);
        None
    }
}

#[cfg(test)]
mod tests;

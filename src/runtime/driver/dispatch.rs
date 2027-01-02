use super::{
    Arc, CoordinatorState, DurableOperation, InboundKind, MutexGuard, Ordering, Ready, RuntimeInner,
};
use crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowState;
use rustx_kernel::{Dispatch, Foreground, Schedule};
use rustx_session::work::DispatchState;

impl RuntimeInner {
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
                {
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    inner.reap_manual_tail(false).await;
                    inner.reap_async_compaction(false).await;
                    let opening;
                    {
                        let mut state = inner.lock_state();
                        opening = state.opening_prompts.is_some();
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
                    if opening {
                        let runtime = super::SessionDriver {
                            inner: inner.clone(),
                        };
                        admit = runtime.activate_prompts().await;
                    }
                    if admit {
                        inner.dispatch_next();
                    }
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

    #[cfg(test)]
    fn before_dispatch(&self) {
        let admission_gate = self
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.admission_gate.clone());
        if let Some(gate) = admission_gate {
            gate.enter();
        }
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
    }

    pub(super) fn dispatch_next(self: &Arc<Self>) -> Dispatch {
        #[cfg(test)]
        self.before_dispatch();
        let mut state = self.lock_state();
        let Some((action, selection)) = self.select_owner(&mut state) else {
            return Dispatch::Idle;
        };
        match action {
            Dispatch::Schedule => {
                let next = selection
                    .scheduled
                    .expect("a selected scheduled task has a head");
                let Some(reservation) = self.reserve_scheduled_start(&mut state, &next) else {
                    return Dispatch::Idle;
                };
                drop(state);
                self.scheduled_executor.launch(self.clone(), reservation);
            }
            Dispatch::Run | Dispatch::Cleanup => {
                let task = selection.task.expect("selected foreground task");
                let selected = if action == Dispatch::Cleanup
                    && (!task.cancelled || state.config.model.unavailable().is_some())
                {
                    task.close(&self.store, self.clock.as_ref()).map(|()| None)
                } else {
                    task.claim(
                        &self.store,
                        &self.agent_id,
                        self.clock.as_ref(),
                        selection.next_attempt,
                    )
                };
                match selected {
                    Ok(Some(ready)) => self.launch_task(state, ready, None, None),
                    Ok(None) => {
                        state.foreground.slot = super::foreground::ForegroundSlot::Idle(
                            super::foreground::IdleConversation::Durable,
                        );
                        self.mailbox.wake().notify_one();
                    }
                    Err(error) => self.record_durability_failure(
                        &mut state,
                        DurableOperation::SelectPendingBatch,
                        format!("durable recovery failed: {error}"),
                    ),
                }
            }
            Dispatch::Inbox => self.admit_inbox(state, selection.next_attempt, selection.received),
            Dispatch::Goal => {
                Self::record_durability_success(&mut state, DurableOperation::SelectPendingBatch);
                Self::complete_admission_cycle(&mut state);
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
            }
            Dispatch::Idle => {}
        }
        action
    }

    pub(super) fn prepare_dispatch(&self, state: &mut CoordinatorState) -> bool {
        if !self.lifecycle.is_running()
            || state.opening_prompts.is_some()
            || state.foreground.slot.is_foreground_active()
            || state.foreground.manual_tail.is_unreaped()
            || self.durability_gate.is_failed()
            || state
                .child()
                .and_then(|child| child.parent_turn_permits)
                .is_some_and(|permits| state.foreground.admitted_attempts >= permits)
        {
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

        true
    }

    pub(super) fn membership_deferred(
        &self,
        submitting: bool,
        needs_member: impl FnOnce() -> bool,
    ) -> bool {
        let Some(gate) = self
            .membership_gate
            .get()
            .filter(|gate| gate.pending() && needs_member())
        else {
            return false;
        };
        if submitting && gate.failed.swap(0, Ordering::AcqRel) == gate.desired() {
            gate.retry.notify_one();
        } else {
            gate.requested.notify_one();
        }
        true
    }

    pub(super) fn select_owner(
        &self,
        state: &mut CoordinatorState,
    ) -> Option<(Dispatch, DispatchState)> {
        if !self.prepare_dispatch(state) {
            return None;
        }
        let schedule_at = self
            .tool_runtime
            .schedule()
            .binding()
            .map(|_| self.clock.now());
        let facts = match self.store.dispatch_state(schedule_at) {
            Ok(facts) => facts,
            Err(error) => {
                self.record_durability_failure(
                    state,
                    DurableOperation::SelectPendingBatch,
                    error.to_string(),
                );
                return None;
            }
        };
        let schedule = match facts.scheduled.as_ref().map(|start| &start.state) {
            Some(ScheduledWorkflowState::Claimed { .. }) => Schedule::Claimed,
            Some(ScheduledWorkflowState::Accepted { .. }) => Schedule::Ready,
            _ => Schedule::None,
        };
        let task = match &facts.task {
            None => Foreground::Vacant,
            Some(task) if task.cancelled => Foreground::Cancelled,
            Some(_) => Foreground::Runnable,
        };
        let action = rustx_kernel::dispatch(facts.admission, task, schedule);
        if action == Dispatch::Idle {
            return None;
        }
        if action != Dispatch::Cleanup
            && schedule != Schedule::Claimed
            && self.membership_deferred(false, || {
                facts.task.is_some()
                    || facts.admission.inbox
                    || schedule == Schedule::Ready
                    || self.goal_owns_future_work(state).unwrap_or(true)
            })
        {
            return None;
        }

        if !matches!(action, Dispatch::Cleanup | Dispatch::Schedule)
            && state.config.model.unavailable().is_some()
        {
            return None;
        }
        Some((action, facts))
    }

    fn admit_inbox(
        self: &Arc<Self>,
        mut state: MutexGuard<'_, CoordinatorState>,
        ordinal: u64,
        received: u64,
    ) {
        let batch = match self.mailbox.select_idle_batch() {
            Ok(Some(batch)) => {
                Self::record_durability_success(&mut state, DurableOperation::SelectPendingBatch);
                batch
            }
            Ok(None) => {
                self.mailbox.wake().notify_one();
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
        if batch.items.iter().any(|item| {
            item.message.kind == InboundKind::QueuedMessage
                && item
                    .delivery
                    .as_ref()
                    .and_then(|d| d.correlation.as_deref())
                    .is_some_and(|key| key.starts_with("background-terminal:"))
        }) && !batch
            .items
            .iter()
            .any(|item| item.message.source == rustx_transcript::message::types::UserSource::Human)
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
        if batch.requires_request_commit()
            || batch
                .items
                .iter()
                .any(|item| item.message.kind == InboundKind::QueuedMessage)
        {
            let ready = Ready::begin(
                super::AttemptId::for_conversation(&self.conversation_id, ordinal),
                batch
                    .items
                    .iter()
                    .map(|item| item.message_id.clone())
                    .collect(),
            );
            self.launch_task(state, ready, None, Some((batch, received)));
            return;
        }
        let publication = self.mailbox.pending_publication();
        let _journal = self
            .pending
            .get()
            .map(|fanout| fanout.admission_publication());
        let attempt = super::AttemptId::for_conversation(&self.conversation_id, ordinal);
        let mut start = match self
            .store
            .start_pending(batch.watermark, attempt, self.clock.now())
        {
            Ok(Some(start)) => start,
            Ok(None) => {
                Self::complete_admission_cycle(&mut state);
                self.mailbox.wake().notify_one();
                return;
            }
            Err(error) => {
                self.record_durability_failure(
                    &mut state,
                    DurableOperation::AdoptPendingBatch,
                    error.to_string(),
                );
                return;
            }
        };
        start.adopted = publication.publish_adoption(start.adopted);
        drop(publication);
        self.publish_adoption(state, start);
    }
}

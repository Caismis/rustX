//! The conversation inbound boundary: process-local coordination over the
//! durable Pending Inbound Inbox (Issue #63).
//!
//! This module owns the narrow runtime coordination contract for
//! asynchronous user-role messages arriving while an agent attempt is
//! running. Since Issue #63 it is **coordination only**:
//!
//! ```text
//! ConversationInboundMailbox   = process-local wakeup / batching coordination
//! Pending Inbound Inbox        = accepted / not-yet-adopted durability
//! Message Ledger               = adopted canonical conversational facts
//! Conversation Surface         = current model-visible ordering
//! Event Journal                = execution facts
//! ```
//!
//! The mailbox no longer owns [`InboundSequence`] allocation and no longer
//! holds a process-local payload queue: the durable
//! [`ConversationStore`] owns the accepted
//! pending state and the one per-conversation sequence domain. The mailbox
//! is the narrow acceptance/publisher seam that validates eligibility and
//! lifecycle, durably accepts through the store, then publishes the
//! process-local wake and observation. A crash may destroy the mailbox
//! without destroying accepted inbound work; the wake is a liveness
//! optimization, never the source of truth.
//!
//! The mailbox accepts inbound messages with a persisted
//! [`UserMessageBlock::timestamp`]; a runtime-provided derived compaction
//! summary is not new asynchronous work and is rejected. All `UserSource`
//! provenance shares the same ordering domain, so Human, Runtime, Agent,
//! Fleet, and `ExternalSystem` producers sequence through one store.

use rustx_durable::inbound::MailboxState;
use std::sync::{Arc, Mutex};

use crate::durable::{
    AcceptedInbound, ConversationInboundCapability, ConversationStore, ConversationStoreError,
    InboundDraft,
};
use crate::events::types::RuntimeEventEnvelope;
use crate::message::types::{InboundKind, UserMessageBlock};
use crate::runtime::identity::{AttemptId, ConversationId, MessageId};
use crate::runtime::types::{ConversationLifecycle, LifecycleAdmission};
pub use rustx_durable::inbound::{
    AdoptedInbound, FreshInboundError, FreshInboundTurn, InboundBatch, InboundItem,
    InboundObserver, InboundSequence, InitialTurnTrigger, MailboxError,
};
fn inbound_batch(batch: crate::durable::PendingBatch) -> InboundBatch {
    InboundBatch {
        conversation_id: batch.conversation_id,
        watermark: batch.watermark,
        items: batch.items.into_iter().map(inbound_from_pending).collect(),
    }
}

fn inbound_from_pending(item: crate::durable::PendingInboundItem) -> InboundItem {
    InboundItem {
        delivery: item.delivery,
        revision: item.revision,
        sequence: item.sequence,
        message: item.message,
        transcript_cursor: item.transcript_cursor,
        input_id: crate::durable::observation::app_server_input_id(item.correlation.as_deref()),
    }
}

#[derive(Clone)]
pub struct ConversationInboundMailbox {
    pub(crate) steering: Arc<Mutex<SteeringState>>,
    conversation_id: ConversationId,
    state: Arc<Mutex<MailboxState>>,
    publication: Arc<Mutex<()>>,
    inbound: Arc<dyn ConversationInboundCapability>,
    /// The shared admission wake handle: every successful acceptance
    /// notifies it, so an idle conversation coordinator (Issue #61) wakes and
    /// admits the asynchronous inbound without any client request. The wake
    /// carries no payload and stores one permit even with no waiter, so an
    /// acceptance between two waits is never missed. The wake is leaf-only:
    /// the coordinator waits on it and never notifies it.
    wake: Arc<tokio::sync::Notify>,
    // Agent waits must never take the coordinator’s single wake permit.
    pending_changes: tokio::sync::watch::Sender<()>,
    #[cfg(test)]
    pending_probe_faults: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    pending_probe_calls: Arc<std::sync::atomic::AtomicUsize>,
}

#[derive(Default)]
pub(crate) enum SteeringTarget {
    #[default]
    Closed,
    Active(AttemptId),
    Completed,
}

impl SteeringTarget {
    pub(crate) fn active(&self) -> Option<&AttemptId> {
        match self {
            Self::Active(id) => Some(id),
            Self::Closed | Self::Completed => None,
        }
    }

    pub(crate) fn close(&mut self, id: &AttemptId) {
        if self.active() == Some(id) {
            *self = Self::Closed;
        }
    }
}

#[derive(Default)]
pub(crate) struct SteeringState {
    pub(crate) target: SteeringTarget,
    pub(crate) waiting:
        std::collections::BTreeMap<MessageId, tokio::sync::oneshot::Sender<AttemptId>>,
}

/// Converts the runtime-owned authority document into the journal's opaque
/// admission payload: serialized document plus escrowed process credentials.
///
/// # Panics
/// Panics if the authority document fails to serialize as a plain record.
#[must_use]
pub fn private_authority(
    authority: Option<&crate::runtime::subagent::DurableAgentAuthority>,
) -> Option<rustx_durable::PrivateAgentAuthority> {
    authority.map(|authority| {
        let mut authority = authority.clone();
        let mut credentials = Vec::new();
        authority
            .resolved
            .model
            .export_process_credentials(&mut credentials);
        for binding in authority.resolved.materialization.sources.values_mut() {
            if !binding.credentials.client_owned {
                binding
                    .credentials
                    .export_process_credentials(&mut credentials);
            }
        }
        rustx_durable::PrivateAgentAuthority {
            authority: serde_json::to_value(authority)
                .expect("DurableAgentAuthority serializes as a plain record"),
            credentials,
        }
    })
}

impl ConversationInboundMailbox {
    pub(crate) fn subscribe_pending(&self) -> tokio::sync::watch::Receiver<()> {
        self.pending_changes.subscribe()
    }

    fn notify_pending(&self) {
        self.pending_changes.send_replace(());
        self.wake.notify_one();
    }

    pub(crate) fn lookup_inbound(
        &self,
        correlation: &str,
    ) -> Result<Option<crate::durable::inbox::InboundAcceptance>, MailboxError> {
        self.inbound.lookup_inbound(correlation).map_err(Into::into)
    }

    /// Creates a fresh inbound boundary over one conversation backed by an
    /// in-memory durable inbox.
    ///
    /// This is the standalone/test convenience constructor: it uses the same
    /// durable-store API as production, just over an in-memory `SQLite`
    /// database, so acceptance, sequence allocation, and adoption semantics
    /// are identical. Production wiring uses
    /// [`ConversationInboundMailbox::over_store`] with a file-backed store.
    ///
    /// # Panics
    ///
    /// Panics only if the in-memory `SQLite` database cannot be opened,
    /// which is unreachable for an in-memory database.
    #[must_use]
    pub fn new(conversation_id: ConversationId) -> Self {
        let store = Arc::new(
            crate::durable::SqliteConversationStore::in_memory(conversation_id)
                .expect("an in-memory durable inbox always opens"),
        );
        Self::over_store(store)
    }

    /// Creates an inbound boundary over one durable `ConversationStore`
    /// capability.
    #[must_use]
    pub fn over_store<S>(store: Arc<S>) -> Self
    where
        S: ConversationStore,
    {
        let inbound: Arc<dyn ConversationInboundCapability> = store;
        Self::over_inbound_capability(inbound)
    }

    /// Creates a mailbox over the deliberately narrow inbound capability.
    ///
    /// This constructor is used by composition code that has already erased
    /// the full conversation store from the tool/background plane.
    #[must_use]
    pub fn over_inbound_capability(inbound: Arc<dyn ConversationInboundCapability>) -> Self {
        let conversation_id = inbound.conversation_id().clone();
        Self {
            steering: Arc::default(),
            conversation_id,
            publication: Arc::new(Mutex::new(())),
            state: Arc::new(Mutex::new(MailboxState {
                lifecycle: None,
                observer: None,
            })),
            inbound,
            wake: Arc::new(tokio::sync::Notify::new()),
            pending_changes: tokio::sync::watch::Sender::new(()),
            #[cfg(test)]
            pending_probe_faults: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(test)]
            pending_probe_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    pub(crate) fn install_observer(&self, observer: Arc<dyn InboundObserver>) {
        let mut state = self.state.lock().expect("inbound mailbox lock poisoned");
        debug_assert!(
            state
                .lifecycle
                .as_ref()
                .is_some_and(|lifecycle| !lifecycle.is_running())
        );
        state.observer = Some(observer);
    }

    pub(crate) fn install_observer_and_pending(
        &self,
        observer: Arc<dyn InboundObserver>,
    ) -> Result<Vec<InboundItem>, MailboxError> {
        let pending = self
            .inbound
            .load_pending()?
            .into_iter()
            .map(inbound_from_pending)
            .collect();
        {
            let mut state = self.state.lock().expect("inbound mailbox lock poisoned");
            debug_assert!(
                state
                    .lifecycle
                    .as_ref()
                    .is_some_and(|lifecycle| !lifecycle.is_running()),
                "the bootstrap handshake runs only while the owning runtime is inactive"
            );
            state.observer = Some(observer);
        }
        Ok(pending)
    }

    pub(crate) fn bind_inactive(&self, lifecycle: &ConversationLifecycle) {
        self.state
            .lock()
            .expect("inbound mailbox lock poisoned")
            .lifecycle = Some(lifecycle.clone());
    }

    pub(crate) fn unbind(&self) {
        self.state
            .lock()
            .expect("inbound mailbox lock poisoned")
            .lifecycle = None;
    }

    #[must_use]
    pub(crate) fn is_bound_inactive(&self) -> bool {
        let state = self.state.lock().expect("inbound mailbox lock poisoned");
        state
            .lifecycle
            .as_ref()
            .is_some_and(|lifecycle| !lifecycle.is_running())
    }

    pub(crate) fn begin_running_admission(
        &self,
    ) -> Result<Option<LifecycleAdmission>, MailboxError> {
        let lifecycle = self
            .state
            .lock()
            .expect("inbound mailbox lock poisoned")
            .lifecycle
            .clone();
        let Some(lifecycle) = lifecycle else {
            return Ok(None);
        };
        lifecycle
            .try_enter_running()
            .map(Some)
            .map_err(|_| MailboxError::ConversationInactive {
                conversation_id: self.conversation_id.clone(),
            })
    }

    pub(crate) fn begin_preparation_admission(
        &self,
    ) -> Result<Option<LifecycleAdmission>, MailboxError> {
        let lifecycle = self
            .state
            .lock()
            .expect("inbound mailbox lock poisoned")
            .lifecycle
            .clone();
        let Some(lifecycle) = lifecycle else {
            return Ok(None);
        };
        lifecycle.try_enter_preparation().map(Some).map_err(|_| {
            MailboxError::ConversationInactive {
                conversation_id: self.conversation_id.clone(),
            }
        })
    }

    pub(crate) fn with_running_commit<T>(
        &self,
        operation: impl FnOnce() -> T,
    ) -> Result<T, MailboxError> {
        let lifecycle = self
            .state
            .lock()
            .expect("inbound mailbox lock poisoned")
            .lifecycle
            .clone();
        let Some(lifecycle) = lifecycle else {
            return Ok(operation());
        };
        lifecycle
            .with_running_commit(operation)
            .map_err(|_| MailboxError::ConversationInactive {
                conversation_id: self.conversation_id.clone(),
            })
    }

    pub(crate) fn begin_settlement_admission(
        &self,
    ) -> Result<Option<LifecycleAdmission>, MailboxError> {
        let lifecycle = self
            .state
            .lock()
            .expect("inbound mailbox lock poisoned")
            .lifecycle
            .clone();
        let Some(lifecycle) = lifecycle else {
            return Ok(None);
        };
        lifecycle
            .try_enter_settlement()
            .map(Some)
            .map_err(|_| MailboxError::ConversationInactive {
                conversation_id: self.conversation_id.clone(),
            })
    }

    /// The conversation this mailbox belongs to.
    #[must_use]
    pub fn conversation_id(&self) -> &ConversationId {
        &self.conversation_id
    }

    #[must_use]
    pub(crate) fn shares_domain_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inbound, &other.inbound) && Arc::ptr_eq(&self.state, &other.state)
    }

    pub(crate) fn wake(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.wake)
    }

    /// Enqueues one ordinary inbound message through the durable acceptance
    /// owner.
    ///
    /// The message must carry a persisted
    /// [`UserMessageBlock::timestamp`]. Sequence allocation and pending
    /// persistence commit in one durable transaction before success is
    /// returned; only after that commit does the process-local wake fire.
    ///
    /// # Errors
    ///
    /// Returns [`MailboxError::MissingTimestamp`] for an
    /// ordinary message without a persisted timestamp,
    /// [`MailboxError::ConversationInactive`] when a conversation runtime
    /// owns this mailbox and has not been activated, and
    /// [`MailboxError::Durable`] for a durable acceptance failure. A failed
    /// acceptance consumes no sequence.
    ///
    /// # Panics
    ///
    /// Panics only if the mailbox lock is poisoned.
    pub fn enqueue(&self, message: UserMessageBlock) -> Result<InboundSequence, MailboxError> {
        let timestamp = message.timestamp.ok_or(MailboxError::MissingTimestamp)?;
        let accepted = self.accept_draft(InboundDraft {
            message_id: Some(message.id),
            source: message.source,
            kind: message.kind,
            content: message.content,
            timestamp,
            correlation: None,
        })?;
        Ok(accepted.sequence)
    }

    pub(crate) fn accept_draft(
        &self,
        draft: InboundDraft,
    ) -> Result<AcceptedInbound, MailboxError> {
        if matches!(draft.kind, InboundKind::GoalContinuation(_)) {
            return Err(MailboxError::Durable(
                crate::durable::ConversationStoreError::InvalidReference(
                    "Goal continuation requires atomic Goal round acceptance".to_owned(),
                ),
            ));
        }

        self.accept_pending(|| self.inbound.accept_inbound(draft))
    }

    pub(crate) fn accept_pending(
        &self,
        commit: impl FnOnce() -> Result<AcceptedInbound, crate::durable::ConversationStoreError>,
    ) -> Result<AcceptedInbound, MailboxError> {
        let accepted = self.with_running_commit(|| {
            let _publication = self.publication.lock().expect("inbound publication lock");
            let accepted = commit()?;
            if !accepted.retried {
                {
                    let state = self.state.lock().expect("inbound mailbox lock poisoned");
                    if let Some(observer) = &state.observer {
                        observer
                            .on_pending(accepted.pending_observation.as_ref(), &accepted.read_cut);
                    }
                }
                self.notify_pending();
            }
            Ok::<_, MailboxError>(accepted)
        })??;
        Ok(accepted)
    }

    pub(crate) fn schedule_operation(
        &self,
        store: &crate::durable::SqliteConversationStore,
        binding: &crate::scheduler::ScheduleBinding,
        operation: &crate::scheduler::ScheduleOperation,
        clock: &dyn crate::runtime::types::RuntimeClock,
    ) -> Result<crate::scheduler::ScheduleOperationResult, MailboxError> {
        self.with_running_commit(|| {
            let _publication = self.publication.lock().expect("inbound publication lock");
            let result = operation.execute(store, binding, clock)?;
            if let crate::scheduler::ScheduleOperationResult::Admission(
                crate::scheduler::ScheduleAdmission::Admitted { inbound, .. },
            ) = &result
            {
                if let Some(observer) = &self.state.lock().expect("inbound mailbox lock").observer {
                    observer.on_pending(inbound.pending_observation.as_ref(), &inbound.read_cut);
                }
                self.notify_pending();
            }
            if matches!(
                &result,
                crate::scheduler::ScheduleOperationResult::Admission(
                    crate::scheduler::ScheduleAdmission::WorkflowAdmitted { .. }
                )
            ) {
                self.wake.notify_one();
            }
            Ok::<_, MailboxError>(result)
        })?
    }

    pub(crate) fn accept_goal_round(
        &self,
        domain: &crate::goal::GoalDomain,
        timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool, MailboxError> {
        self.with_running_commit(|| {
            let _publication = self.publication.lock().expect("inbound publication lock");
            let accepted = domain.reserve_and_accept(|reference| InboundDraft {
                message_id: None,
                source: crate::message::UserSource::Runtime,
                kind: InboundKind::GoalContinuation(reference),
                content: vec![crate::message::types::UserContentBlock::Text(crate::message::content::TextBlock {
                    text: "Continue pursuing the current Goal using its current revisioned state. Declare complete or blocked when appropriate.".to_owned(),
                })],
                timestamp,
                correlation: None,
            })?;
            let Some(accepted) = accepted else { return Ok(false); };
            let state = self.state.lock().expect("inbound mailbox lock poisoned");
            if !(domain.publishes_observation() && accepted.goal_observation.is_some())
                && let Some(observer) = &state.observer
            {
                observer.on_pending(accepted.pending_observation.as_ref(), &accepted.read_cut);
            }
            self.notify_pending();
            Ok(true)
        })?
    }

    pub(crate) fn accept_child_job_notice(&self, draft: InboundDraft) -> Result<(), MailboxError> {
        let _settlement = self.begin_settlement_admission()?;
        let publication = self.pending_publication();
        let accepted = self.inbound.accept_inbound(draft)?;
        if !accepted.retried {
            publication.publish_acceptance(&accepted);
            self.wake.notify_one();
        }
        Ok(())
    }

    pub(crate) fn accept_draft_with_event(
        &self,
        draft: InboundDraft,
        event: RuntimeEventEnvelope,
        output: Option<rustx_types::tools::background::JobOutput>,
    ) -> Result<(Option<AcceptedInbound>, RuntimeEventEnvelope), MailboxError> {
        let _settlement = self.begin_settlement_admission()?;
        let _publication = self.publication.lock().expect("inbound publication lock");
        let (accepted, event) = self
            .inbound
            .accept_inbound_with_event(draft, event, output)?;
        if let Some(accepted) = &accepted
            && !accepted.retried
        {
            let state = self.state.lock().expect("inbound mailbox lock poisoned");
            if let Some(observer) = &state.observer {
                observer.on_pending(accepted.pending_observation.as_ref(), &accepted.read_cut);
            }
            self.notify_pending();
        }
        Ok((accepted, event))
    }

    pub(crate) fn consume_job(
        &self,
        job: crate::runtime::identity::JobId,
    ) -> Result<(), MailboxError> {
        self.pending_mutation(|| self.inbound.consume_job(job))?;
        Ok(())
    }

    pub(crate) fn published_job(
        &self,
        job: crate::runtime::identity::JobId,
        agent: &crate::runtime::identity::AgentId,
    ) -> Result<Option<rustx_types::tools::background::JobOutput>, MailboxError> {
        Ok(self.inbound.published_job(job, agent)?)
    }

    pub(crate) fn agent_answer(
        &self,
        activation: &crate::runtime::identity::SubagentId,
    ) -> Result<Option<rustx_durable::wait::AgentAnswer>, MailboxError> {
        Ok(self.inbound.agent_answer(activation)?)
    }

    pub(crate) fn accept_subagent_terminal(
        &self,
        draft: InboundDraft,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, MailboxError> {
        let _settlement = self.begin_settlement_admission()?;
        let _publication = self.publication.lock().expect("inbound publication lock");
        let (accepted, event) = self.inbound.accept_subagent_terminal(draft, event)?;
        if !accepted.retried {
            let state = self.state.lock().expect("inbound mailbox lock poisoned");
            if let Some(observer) = &state.observer {
                observer.on_pending(accepted.pending_observation.as_ref(), &accepted.read_cut);
            }
            self.notify_pending();
        }
        Ok(event)
    }

    pub(crate) fn commit_background_ownership(
        &self,
        ownership: rustx_durable::store::journal::BackgroundOwnership,
    ) -> Result<RuntimeEventEnvelope, MailboxError> {
        Ok(self.inbound.commit_background_ownership(ownership)?)
    }

    pub(crate) fn commit_agent_activation_admission(
        &self,
        _ownership: &crate::runtime::local_storage::OwnershipMutation,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, MailboxError> {
        Ok(self.inbound.commit_agent_activation_admission(event)?)
    }

    pub(crate) fn commit_subagent_ownership(
        &self,
        _ownership: &crate::runtime::local_storage::OwnershipMutation,
        event: RuntimeEventEnvelope,
        authority: Option<&crate::runtime::subagent::DurableAgentAuthority>,
    ) -> Result<RuntimeEventEnvelope, MailboxError> {
        Ok(self
            .inbound
            .commit_subagent_ownership(event, private_authority(authority).as_ref())?)
    }

    pub(crate) fn commit_subagent_terminal(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, MailboxError> {
        Ok(self.inbound.commit_subagent_terminal(event)?)
    }

    pub(crate) fn commit_subagent_physical_settlement(
        &self,
        event: RuntimeEventEnvelope,
    ) -> Result<RuntimeEventEnvelope, MailboxError> {
        Ok(self.inbound.commit_subagent_physical_settlement(event)?)
    }

    pub(crate) fn commit_workflow_agent_terminal(
        &self,
        terminal: RuntimeEventEnvelope,
        output: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, RuntimeEventEnvelope), MailboxError> {
        Ok(self
            .inbound
            .commit_workflow_agent_terminal(terminal, output)?)
    }

    /// Selects the currently pending items as one finite watermark-bounded
    /// batch, without consuming them.
    ///
    /// Selection is a durable read: it never mutates the Pending Inbound
    /// Inbox, so a crash after selection leaves the items pending. Adoption
    /// is the separate [`ConversationInboundMailbox::adopt_pending_batch`]
    /// transaction.
    ///
    /// # Errors
    ///
    /// Returns [`MailboxError::Durable`] on a durable read failure.
    pub fn select_pending_batch(&self) -> Result<Option<InboundBatch>, MailboxError> {
        Ok(self.inbound.select_pending_batch()?.map(inbound_batch))
    }

    pub(crate) fn select_idle_batch(&self) -> Result<Option<InboundBatch>, MailboxError> {
        Ok(self
            .inbound
            .select_pending_batch()?
            .and_then(crate::durable::PendingBatch::for_idle)
            .map(inbound_batch))
    }

    pub(crate) fn select_steering_batch(&self) -> Result<Option<InboundBatch>, MailboxError> {
        Ok(self
            .inbound
            .select_pending_batch()?
            .and_then(crate::durable::PendingBatch::for_step)
            .map(inbound_batch))
    }

    #[cfg(test)]
    pub(crate) fn has_pending(&self) -> Result<bool, MailboxError> {
        Ok(self.inbound.select_pending_batch()?.is_some())
    }

    pub(crate) fn has_admissible_input(&self) -> Result<bool, MailboxError> {
        #[cfg(test)]
        {
            self.pending_probe_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        #[cfg(test)]
        if self
            .pending_probe_faults
            .try_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |remaining| remaining.checked_sub(1),
            )
            .is_ok()
        {
            return Err(MailboxError::Durable(
                crate::durable::ConversationStoreError::Storage(
                    "injected pending-inbox probe failure".to_owned(),
                ),
            ));
        }
        Ok(self.select_idle_batch()?.is_some())
    }

    #[cfg(test)]
    pub(crate) fn arm_pending_probe_failures(&self, count: usize) {
        self.pending_probe_faults
            .fetch_add(count, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn pending_probe_calls(&self) -> usize {
        self.pending_probe_calls
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn with_pending_snapshot<T>(
        &self,
        read: impl FnOnce(Vec<InboundItem>) -> T,
    ) -> Result<Option<T>, MailboxError> {
        let _publication = match self.publication.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
            Err(std::sync::TryLockError::Poisoned(_)) => panic!("inbound publication lock"),
        };
        let items = self
            .inbound
            .load_pending()?
            .into_iter()
            .map(inbound_from_pending)
            .collect();
        Ok(Some(read(items)))
    }

    pub(crate) fn edit_pending(
        &self,
        expected: &crate::durable::PendingInboundRef,
        text: &str,
        submission_key: Option<&str>,
    ) -> Result<crate::durable::PendingMutationOutcome, MailboxError> {
        self.pending_mutation(|| self.inbound.edit_pending(expected, text, submission_key))
    }
    pub(crate) fn remove_pending(
        &self,
        expected: &crate::durable::PendingInboundRef,
    ) -> Result<crate::durable::PendingMutationOutcome, MailboxError> {
        self.pending_mutation(|| self.inbound.remove_pending(expected))
    }
    pub(crate) fn steer_pending(
        &self,
        scope: &crate::durable::PendingSteerScope,
    ) -> Result<crate::durable::PendingMutationOutcome, MailboxError> {
        self.pending_mutation(|| self.inbound.steer_pending(scope))
    }
    pub(crate) fn settle_observation(
        &self,
        wait: &crate::runtime::wait::NativeWait,
        result: &crate::tools::types::ToolExecutionResult,
        claim: Option<crate::durable::wait::ObservationClaim>,
    ) -> Result<bool, MailboxError> {
        let publication = self.pending_publication();
        let Some(outcome) = wait.store.settle_observation(&wait.owner, result, claim)? else {
            return Ok(false);
        };
        publication.publish_mutation(&outcome);
        Ok(true)
    }

    fn pending_mutation(
        &self,
        commit: impl FnOnce() -> Result<crate::durable::PendingMutationOutcome, ConversationStoreError>,
    ) -> Result<crate::durable::PendingMutationOutcome, MailboxError> {
        self.with_running_commit(|| {
            let publication = self.pending_publication();
            let outcome = commit()?;
            publication.publish_mutation(&outcome);
            Ok::<_, MailboxError>(outcome)
        })?
    }

    pub(crate) fn pending_publication(&self) -> PendingPublication<'_> {
        PendingPublication {
            mailbox: self,
            _guard: self.publication.lock().expect("inbound publication lock"),
        }
    }

    /// Claims current pending rows through the selected watermark and publishes
    /// only the committed receipt. Selection is never payload authority.
    ///
    /// # Errors
    /// Returns a conversation mismatch or durable transaction failure.
    ///
    /// # Panics
    /// Panics if a mailbox publication or state lock is poisoned.
    pub fn adopt_pending_batch(
        &self,
        batch: &InboundBatch,
        attempt_id: Option<AttemptId>,
    ) -> Result<AdoptedInbound, MailboxError> {
        if batch.conversation_id() != &self.conversation_id {
            return Err(MailboxError::ConversationMismatch {
                expected: self.conversation_id.clone(),
                actual: batch.conversation_id().clone(),
            });
        }
        let publication = self.pending_publication();
        let adopted = self
            .inbound
            .adopt_pending_batch(batch.watermark(), attempt_id)?;
        Ok(publication.publish_adoption(adopted))
    }
}

pub(crate) struct PendingPublication<'a> {
    mailbox: &'a ConversationInboundMailbox,
    _guard: std::sync::MutexGuard<'a, ()>,
}
impl PendingPublication<'_> {
    pub(crate) fn publish_mutation(&self, outcome: &crate::durable::PendingMutationOutcome) {
        let crate::durable::PendingMutationOutcome::Applied {
            read_cut,
            pending_observation,
        } = outcome
        else {
            return;
        };
        if let Some(observer) = &self
            .mailbox
            .state
            .lock()
            .expect("inbound mailbox lock poisoned")
            .observer
        {
            observer.on_pending(pending_observation.as_ref(), read_cut);
        }
        self.mailbox.notify_pending();
    }

    pub(crate) fn publish_acceptance(&self, accepted: &AcceptedInbound) {
        self.mailbox.pending_changes.send_replace(());
        if let Some(observer) = &self
            .mailbox
            .state
            .lock()
            .expect("inbound mailbox lock")
            .observer
        {
            observer.on_pending(accepted.pending_observation.as_ref(), &accepted.read_cut);
        }
    }
    pub(crate) fn publish_adoption(&self, adopted: crate::durable::AdoptedBatch) -> AdoptedInbound {
        let adoption = adopted.adoption;
        let items: Vec<_> = adopted
            .items
            .into_iter()
            .map(inbound_from_pending)
            .collect();
        if !items.is_empty() {
            let state = self
                .mailbox
                .state
                .lock()
                .expect("inbound mailbox lock poisoned");
            if let Some(observer) = &state.observer {
                observer.on_pending(adopted.pending_observation.as_ref(), &adopted.read_cut);
            }
        }
        AdoptedInbound {
            items,
            adoption,
            canonical_receipts: adopted.canonical_receipts,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ConversationInboundMailbox, FreshInboundError, FreshInboundTurn, InboundSequence,
        InitialTurnTrigger, MailboxError,
    };
    use crate::durable::sqlite::SqliteConversationStore;
    use crate::message::content::TextBlock;
    use crate::message::types::{
        InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
    };
    use crate::runtime::identity::{ConversationId, MessageId};
    use chrono::{DateTime, TimeZone, Utc};
    use std::sync::Arc;

    #[derive(Default)]
    struct PendingObserver {
        receipts: std::sync::Mutex<Vec<Arc<crate::durable::PendingObservationReceipt>>>,
    }
    impl super::InboundObserver for PendingObserver {
        fn on_pending(
            &self,
            receipt: Option<&Arc<crate::durable::PendingObservationReceipt>>,
            _cut: &crate::durable::reading::ConversationReadCut,
        ) {
            self.receipts
                .lock()
                .unwrap()
                .push(Arc::clone(receipt.expect("actual indexed receipt")));
        }
    }

    #[test]
    fn selected_payload_never_leaks_into_committed_observation() {
        let mailbox = mailbox();
        let observer = Arc::new(PendingObserver::default());
        mailbox.state.lock().unwrap().observer = Some(observer.clone());
        let sequence = mailbox.enqueue(human("edited", "old")).unwrap();
        let removed = mailbox.enqueue(human("removed", "gone")).unwrap();
        let selected = mailbox.select_pending_batch().unwrap().unwrap();
        let expected = crate::durable::PendingInboundRef {
            sequence,
            revision: 0,
        };
        mailbox.edit_pending(&expected, "committed", None).unwrap();
        mailbox
            .remove_pending(&crate::durable::PendingInboundRef {
                sequence: removed,
                revision: 0,
            })
            .unwrap();
        assert_eq!(observer.receipts.lock().unwrap().last().unwrap().total, 1);
        assert_eq!(
            observer.receipts.lock().unwrap().last().unwrap().head[0].revision,
            1
        );
        let receipt = mailbox.adopt_pending_batch(&selected, None).unwrap();
        let native_receipt = observer.receipts.lock().unwrap().last().unwrap().clone();
        assert_eq!(native_receipt.adopted_count, Some(1));
        assert_eq!(
            native_receipt.adopted_through,
            Some(selected.watermark().get())
        );
        assert_eq!(
            receipt.items[0].message().content,
            human("unused", "committed").content
        );
        assert_eq!(receipt.items.len(), 1);
        assert!(receipt.adoption.is_some());
        assert_eq!(observer.receipts.lock().unwrap().last().unwrap().total, 0);
        assert!(mailbox.select_pending_batch().unwrap().is_none());
        assert_eq!(
            mailbox.edit_pending(&expected, "too late", None).unwrap(),
            crate::durable::PendingMutationOutcome::NotPending
        );
        assert_eq!(observer.receipts.lock().unwrap().last().unwrap().total, 0);
    }

    fn fixed_time() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 7, 12, 0, 0)
            .single()
            .expect("valid fixed time")
    }

    fn message(id: &str, text: &str, source: UserSource) -> UserMessageBlock {
        UserMessageBlock {
            id: MessageId::new(id),
            content: vec![UserContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
            source,
            kind: InboundKind::Message,
            timestamp: Some(fixed_time()),
        }
    }

    fn human(id: &str, text: &str) -> UserMessageBlock {
        message(id, text, UserSource::Human)
    }

    fn runtime(id: &str, text: &str) -> UserMessageBlock {
        message(id, text, UserSource::Runtime)
    }

    fn mailbox() -> ConversationInboundMailbox {
        ConversationInboundMailbox::new(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
    }

    #[test]
    fn first_acceptance_receives_sequence_one() {
        let mailbox = mailbox();
        assert_eq!(mailbox.enqueue(human("m1", "hi")).expect("accept").get(), 1);
    }

    #[test]
    fn acceptance_is_refused_while_the_owning_runtime_is_inactive() {
        let mailbox = mailbox();
        let lifecycle = crate::runtime::types::ConversationLifecycle::new();
        mailbox.bind_inactive(&lifecycle);
        assert_eq!(
            mailbox.enqueue(human("m1", "early")),
            Err(MailboxError::ConversationInactive {
                conversation_id: ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18"),
            })
        );
        assert!(mailbox.select_pending_batch().expect("select").is_none());
        assert!(lifecycle.activate(), "the first lifecycle transition wins");
        assert_eq!(
            mailbox
                .enqueue(human("m2", "after activation"))
                .expect("accept")
                .get(),
            1,
            "the refused acceptance consumed no sequence"
        );
    }

    #[test]
    fn acceptances_strictly_increment() {
        let mailbox = mailbox();
        let first = mailbox.enqueue(human("m1", "a")).expect("accept a");
        let second = mailbox.enqueue(runtime("m2", "b")).expect("accept b");
        let third = mailbox.enqueue(human("m3", "c")).expect("accept c");
        assert_eq!(first.get(), 1);
        assert_eq!(second.get(), 2);
        assert_eq!(third.get(), 3);
        assert!(first < second && second < third);
    }

    #[test]
    fn human_and_runtime_share_one_sequence_domain() {
        let mailbox = mailbox();
        let human_seq = mailbox.enqueue(human("m1", "a")).expect("human");
        let runtime_seq = mailbox.enqueue(runtime("m2", "b")).expect("runtime");
        let human_seq_2 = mailbox.enqueue(human("m3", "c")).expect("human again");
        assert_eq!(human_seq.get(), 1);
        assert_eq!(runtime_seq.get(), 2);
        assert_eq!(human_seq_2.get(), 3);
    }

    #[test]
    fn failed_acceptance_consumes_no_sequence() {
        let mailbox = mailbox();
        assert!(serde_json::from_value::<UserMessageBlock>(serde_json::json!({"id":"derived","source":"runtime","kind":{"compaction_summary":{}},"content":[],"timestamp":"2026-08-07T12:00:00Z"})).is_err());
        assert_eq!(
            mailbox
                .enqueue(UserMessageBlock {
                    timestamp: None,
                    ..human("m2", "no time")
                })
                .expect_err("missing timestamp rejected")
                .to_string(),
            "an ordinary inbound message requires its persisted timestamp"
        );
        let first = mailbox.enqueue(human("m3", "ok")).expect("accept");
        assert_eq!(first.get(), 1, "no sequence was consumed by failures");
    }

    #[test]
    fn sequence_exhaustion_fails_explicitly() {
        let store = SqliteConversationStore::in_memory(ConversationId::new(
            "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
        ))
        .expect("in-memory store");
        store.force_next_sequence_for_test(i64::MAX);
        let mailbox = ConversationInboundMailbox::over_store(Arc::new(store));
        assert!(matches!(
            mailbox.enqueue(human("m1", "late")),
            Err(MailboxError::Durable(_))
        ));
    }

    #[test]
    fn empty_inbox_selects_to_none() {
        let mailbox = mailbox();
        assert_eq!(mailbox.select_pending_batch().expect("select"), None);
    }

    #[test]
    fn one_pending_item_produces_one_item_batch() {
        let mailbox = mailbox();
        mailbox.enqueue(human("m1", "single")).expect("accept");
        let batch = mailbox
            .select_pending_batch()
            .expect("select")
            .expect("one batch");
        assert_eq!(batch.items().len(), 1);
        assert_eq!(batch.watermark(), InboundSequence::new(1));
    }

    #[test]
    fn selection_orders_items_and_adoption_consumes_them() {
        let mailbox = mailbox();
        mailbox.enqueue(human("m1", "a")).expect("a");
        mailbox.enqueue(runtime("m2", "b")).expect("b");
        mailbox.enqueue(human("m3", "c")).expect("c");
        let batch = mailbox
            .select_pending_batch()
            .expect("select")
            .expect("one batch");
        assert_eq!(batch.watermark(), InboundSequence::new(3));
        let sequences: Vec<u64> = batch
            .items()
            .iter()
            .map(|item| item.sequence().get())
            .collect();
        assert_eq!(sequences, vec![1, 2, 3]);
        assert_eq!(
            batch.conversation_id(),
            &ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18")
        );
        let again = mailbox
            .select_pending_batch()
            .expect("select")
            .expect("still there");
        assert_eq!(again.watermark(), InboundSequence::new(3));
        let adopted = mailbox.adopt_pending_batch(&batch, None).expect("adopt");
        assert_eq!(adopted.items.len(), 3);
        assert!(
            mailbox.select_pending_batch().expect("select").is_none(),
            "adoption consumes the selected pending batch"
        );
    }

    #[test]
    fn arrival_after_selection_belongs_to_the_next_batch() {
        let mailbox = mailbox();
        mailbox.enqueue(human("m1", "a")).expect("a");
        mailbox.enqueue(human("m2", "b")).expect("b");
        let first = mailbox
            .select_pending_batch()
            .expect("select")
            .expect("first batch");
        assert_eq!(first.watermark(), InboundSequence::new(2));
        mailbox.enqueue(runtime("m3", "c")).expect("c");
        let second = mailbox
            .select_pending_batch()
            .expect("select")
            .expect("second batch");
        assert_eq!(second.watermark(), InboundSequence::new(3));
        assert_eq!(
            second.items()[0].sequence().get(),
            1,
            "selection is non-destructive: prior items are still pending"
        );
        let adopted = mailbox
            .adopt_pending_batch(&first, None)
            .expect("adopt first");
        assert_eq!(adopted.items.len(), 2);
        let remaining = mailbox
            .select_pending_batch()
            .expect("select")
            .expect("remaining");
        assert_eq!(remaining.watermark(), InboundSequence::new(3));
        assert_eq!(remaining.items().len(), 1);
        assert_eq!(remaining.items()[0].message().id, MessageId::new("m3"));
    }

    #[test]
    fn metadata_is_preserved_exactly() {
        let mailbox = mailbox();
        let original = human("msg-inbound-7", "deploy it");
        let sequence = mailbox.enqueue(original.clone()).expect("accept");
        let batch = mailbox
            .select_pending_batch()
            .expect("select")
            .expect("batch");
        let item = &batch.items()[0];
        assert_eq!(item.sequence(), sequence);
        assert_eq!(item.message().id, MessageId::new("msg-inbound-7"));
        assert_eq!(item.message().source, UserSource::Human);
        assert_eq!(item.message().kind, InboundKind::Message);
        assert_eq!(item.message().timestamp, Some(fixed_time()));
        assert_eq!(item.message().content, original.content);
        assert_eq!(item.message().id, original.id);
    }

    #[test]
    fn eligibility_rules() {
        let mailbox = mailbox();
        assert!(serde_json::from_value::<UserMessageBlock>(serde_json::json!({"id":"derived","source":"runtime","kind":{"compaction_summary":{}},"content":[],"timestamp":"2026-08-07T12:00:00Z"})).is_err());
        assert_eq!(
            mailbox
                .enqueue(UserMessageBlock {
                    timestamp: None,
                    ..human("plain-1", "no time")
                })
                .expect_err("missing timestamp rejected"),
            MailboxError::MissingTimestamp
        );
        assert!(mailbox.enqueue(human("ok-1", "fine")).is_ok());
        assert!(mailbox.enqueue(runtime("ok-2", "fine")).is_ok());
    }

    #[test]
    fn fresh_inbound_turn_contract() {
        assert_eq!(FreshInboundTurn::new(vec![]), Err(FreshInboundError::Empty));
        let duplicate = FreshInboundTurn::new(vec![MessageId::new("m1"), MessageId::new("m1")]);
        assert_eq!(
            duplicate,
            Err(FreshInboundError::DuplicateIds(MessageId::new("m1")))
        );
        let turn = FreshInboundTurn::new(vec![MessageId::new("m1"), MessageId::new("m2")])
            .expect("valid turn");
        assert_eq!(turn.message_ids().len(), 2);
        assert_eq!(turn.last_message_id(), &MessageId::new("m2"));
    }

    #[test]
    fn fresh_inbound_rejects_context_and_missing_timestamps() {
        let ordinary = MessageBlock::User(human("u1", "hi"));
        let summary = MessageBlock::User(UserMessageBlock {
            kind: InboundKind::Context(crate::message::types::ContextKind::NativeEnvironment),
            ..human("u2", "derived history")
        });
        let no_time = MessageBlock::User(UserMessageBlock {
            timestamp: None,
            ..human("u3", "legacy")
        });
        let history = vec![ordinary, summary, no_time];
        let turn = FreshInboundTurn::new(vec![MessageId::new("u1"), MessageId::new("u2")])
            .expect("valid ids");
        assert_eq!(
            turn.validate_against(&history),
            Err(FreshInboundError::NotInboundMessage(MessageId::new("u2")))
        );
        let turn = FreshInboundTurn::new(vec![MessageId::new("u1"), MessageId::new("u3")])
            .expect("valid ids");
        assert_eq!(
            turn.validate_against(&history),
            Err(FreshInboundError::MissingTimestamp(MessageId::new("u3")))
        );
        let turn = FreshInboundTurn::new(vec![MessageId::new("u1"), MessageId::new("ghost")])
            .expect("valid ids");
        assert_eq!(
            turn.validate_against(&history),
            Err(FreshInboundError::UnknownMessage(MessageId::new("ghost")))
        );
        let tool = MessageBlock::Tool(crate::message::types::ToolMessageBlock {
            occurrence: crate::message::types::ToolCallOccurrenceRef::new(
                crate::runtime::identity::MessageId::new("assistant"),
                crate::message::types::ContentBlockIndex::new(0),
            ),
            id: MessageId::new("tool-1"),
            tool_call_id: crate::runtime::identity::ToolCallId::new("call-1"),
            tool_id: crate::runtime::identity::ToolId::new("tool-alpha"),
            result: crate::tools::types::ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: crate::tools::types::ToolExecutionStatus::Success,
                content: Vec::new(),
                duration_ms: 1,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        });
        let turn = FreshInboundTurn::new(vec![MessageId::new("tool-1")]).expect("valid ids");
        assert_eq!(
            turn.validate_against(&[tool]),
            Err(FreshInboundError::NotUserRole(MessageId::new("tool-1")))
        );
        let turn = FreshInboundTurn::new(vec![MessageId::new("u1")]).expect("valid ids");
        assert!(
            turn.validate_against(&[MessageBlock::User(human("u1", "ok"))])
                .is_ok()
        );
    }

    #[test]
    fn fresh_turn_matching_canonical_order_is_valid() {
        let history = vec![
            MessageBlock::User(human("m-a", "A")),
            MessageBlock::User(human("m-b", "B")),
        ];
        let turn = FreshInboundTurn::new(vec![MessageId::new("m-a"), MessageId::new("m-b")])
            .expect("valid ids");
        assert!(turn.validate_against(&history).is_ok());
    }

    #[test]
    fn fresh_turn_out_of_canonical_order_is_rejected() {
        let history = vec![
            MessageBlock::User(human("m-a", "A")),
            MessageBlock::User(human("m-b", "B")),
        ];
        let turn = FreshInboundTurn::new(vec![MessageId::new("m-b"), MessageId::new("m-a")])
            .expect("valid ids");
        assert_eq!(
            turn.validate_against(&history),
            Err(FreshInboundError::OutOfCanonicalOrder {
                previous: MessageId::new("m-b"),
                next: MessageId::new("m-a"),
            })
        );
    }

    #[test]
    fn drained_batch_order_remains_valid_in_mixed_history() {
        use crate::message::types::{AssistantContentBlock, AssistantMessageBlock};
        let history = vec![
            MessageBlock::User(human("m-u0", "start")),
            MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("m-agent-1"),
                content: vec![AssistantContentBlock::Text(
                    crate::message::content::TextBlock {
                        text: "done".to_owned(),
                    },
                )],
            }),
            MessageBlock::User(human("m-a", "A")),
            MessageBlock::User(human("m-b", "B")),
        ];
        let turn = FreshInboundTurn::new(vec![MessageId::new("m-a"), MessageId::new("m-b")])
            .expect("valid ids");
        assert!(turn.validate_against(&history).is_ok());
    }

    #[test]
    fn non_monotonic_timestamps_follow_canonical_position() {
        let later = UserMessageBlock {
            timestamp: Some(fixed_time()),
            ..human("m-a", "A")
        };
        let earlier = UserMessageBlock {
            timestamp: Some(fixed_time() - chrono::Duration::hours(2)),
            ..human("m-b", "B")
        };
        let history = vec![MessageBlock::User(later), MessageBlock::User(earlier)];
        let turn = FreshInboundTurn::new(vec![MessageId::new("m-a"), MessageId::new("m-b")])
            .expect("valid ids");
        assert!(turn.validate_against(&history).is_ok());
        assert_eq!(turn.last_message_id(), &MessageId::new("m-b"));
    }

    #[test]
    fn initial_turn_trigger_is_explicit() {
        let fresh = InitialTurnTrigger::FreshInbound(
            FreshInboundTurn::new(vec![MessageId::new("m-1")]).expect("valid turn"),
        );
        assert!(matches!(fresh, InitialTurnTrigger::FreshInbound(_)));
        assert_eq!(
            InitialTurnTrigger::Continuation,
            InitialTurnTrigger::Continuation
        );
        assert_ne!(fresh, InitialTurnTrigger::Continuation);
    }
}

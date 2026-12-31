//! The unified foreground slot of the coordinator (Issue #606, Stage 1).
//!
//! `Attempt`, `ManualCompaction`, and `Scheduled` are mutually exclusive
//! **by construction**: at most one of them can occupy the single
//! [`ForegroundSlot`] at a time, and a `ConversationState` is lent out
//! exactly while the slot is `Attempt` or `ManualCompaction`. A `Scheduled`
//! owner holds the foreground execution right while the conversation state
//! stays coordinator-owned inside the slot (no hydration it does not need,
//! no hot state lost on failure). `Poisoned` is the absorbing terminal for
//! a lending task that panicked without returning the state: it fences all
//! later foreground admission while drain still settles with evidence.
//!
//! `ManualTailState` tracks the physical manual-compaction task *after* its
//! logical completion separately from slot state, under the same lock, so a
//! `JoinHandle` taken but not yet awaited is never misread as reaped.

use std::sync::{Arc, Mutex};

use super::compaction::ManualCompactionCompletion;
use super::{
    AdmittedConfiguration, AgentCancellation, AttemptId, CancellationReason, ConversationState,
    ConversationStore, RuntimeInner,
};

#[allow(clippy::large_enum_variant)]
pub(crate) enum IdleConversation {
    Durable,
    Owned(ConversationState),
}

#[allow(clippy::large_enum_variant)]
pub(crate) enum ForegroundSlot {
    Idle(IdleConversation),
    Attempt(CurrentAttempt),
    RecoveringAfterRun,
    ManualCompaction(CurrentManualCompaction),
    Scheduled {
        current: CurrentScheduled,
        conversation: IdleConversation,
    },
    Poisoned,
}

pub(crate) struct AttemptTaskPoisonGuard {
    inner: std::sync::Weak<RuntimeInner>,
    attempt_id: AttemptId,
    armed: bool,
}

/// The physical manual-compaction task reclamation state, under the
/// coordinator lock.
///
/// `Pending` means the task may still be running or its `JoinHandle` has
/// not been claimed; `Joining` means a reaper claimed the handle and is
/// awaiting it — the join is in flight and must **not** be misread as
/// reaped. A concurrent `wait` reaper observes `Joining` and awaits the
/// shared completion instead of racing the join.
pub(crate) enum ManualTailState {
    None,
    Pending(ManualTail),
    Joining(Arc<ManualCompactionCompletion>),
}

pub(crate) struct ManualTail {
    pub(crate) _activity: super::activity::TaskActivityLease,
    pub(crate) worker: tokio::task::JoinHandle<()>,
    pub(crate) completion: Arc<ManualCompactionCompletion>,
}

impl ManualTailState {
    pub(crate) const fn is_unreaped(&self) -> bool {
        matches!(self, Self::Pending(_) | Self::Joining(_))
    }
}

pub(crate) struct CurrentAttempt {
    pub(crate) configuration: AdmittedConfiguration,
    pub(crate) attempt_id: AttemptId,
    pub(crate) cancellation: AgentCancellation,
    pub(crate) provenance: super::AttemptProvenance,
}

pub(crate) struct CurrentManualCompaction {
    pub(crate) kind: CompactionOwnerKind,
    pub(crate) operation_id: crate::runtime::identity::CompactionOperationId,
    pub(crate) cancellation: AgentCancellation,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompactionOwnerKind {
    Manual,
    BackgroundInstall,
}

pub(crate) struct CurrentScheduled {
    pub(crate) id: crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowStartId,
    pub(crate) owner: String,
    pub(crate) cancellation: Arc<ScheduledCancellation>,
    pub(crate) graph_finished: bool,
    pub(crate) recovered_writer: bool,
    pub(crate) settlement_wake: Arc<tokio::sync::Notify>,
}

pub(crate) struct ScheduledCancellation {
    pub(crate) signal: crate::runtime::cancellation::CancellationSignal,
    pub(crate) reason: Mutex<CancellationReason>,
}

impl ScheduledCancellation {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            signal: crate::runtime::cancellation::CancellationSignal::default(),
            reason: Mutex::new(CancellationReason::UserRequested),
        })
    }
    pub(crate) fn cancel(&self, reason: CancellationReason) {
        let mut held = self.reason.lock().expect("scheduled cancellation");
        if !self.signal.is_cancelled() {
            *held = reason;
            self.signal.cancel();
        }
    }
    pub(crate) fn execution(
        self: &Arc<Self>,
    ) -> crate::runtime::cancellation::ExecutionCancellation {
        crate::runtime::cancellation::ExecutionCancellation::new(self.signal.clone(), self.clone())
    }
}

impl crate::runtime::cancellation::CancellationCause for ScheduledCancellation {
    fn cause(&self) -> CancellationReason {
        *self.reason.lock().expect("scheduled cancellation")
    }
}

impl IdleConversation {
    pub(crate) fn hydrate(
        &mut self,
        store: &dyn ConversationStore,
    ) -> Result<Option<&mut ConversationState>, super::ConversationRuntimeError> {
        if matches!(self, Self::Durable) {
            *self = Self::Owned(super::ConversationRuntime::recovered_conversation(store)?);
        }
        Ok(match self {
            Self::Owned(conversation) => Some(conversation),
            Self::Durable => None,
        })
    }

    pub(crate) fn owned(&self) -> Option<&ConversationState> {
        match self {
            Self::Owned(conversation) => Some(conversation),
            Self::Durable => None,
        }
    }

    pub(crate) fn lend(&mut self) -> Option<ConversationState> {
        match std::mem::replace(self, Self::Durable) {
            Self::Owned(conversation) => Some(conversation),
            Self::Durable => None,
        }
    }
}

impl ForegroundSlot {
    pub(crate) const fn is_idle(&self) -> bool {
        matches!(self, Self::Idle(_))
    }

    pub(crate) const fn is_foreground_active(&self) -> bool {
        !matches!(self, Self::Idle(_))
    }

    #[cfg(test)]
    pub(crate) const fn is_poisoned(&self) -> bool {
        matches!(self, Self::Poisoned)
    }

    pub(crate) const fn idle_conversation(&self) -> Option<&IdleConversation> {
        match self {
            Self::Idle(conversation) | Self::Scheduled { conversation, .. } => Some(conversation),
            Self::Attempt(_)
            | Self::RecoveringAfterRun
            | Self::ManualCompaction(_)
            | Self::Poisoned => None,
        }
    }

    pub(crate) fn idle_conversation_mut(&mut self) -> Option<&mut IdleConversation> {
        match self {
            Self::Idle(conversation) | Self::Scheduled { conversation, .. } => Some(conversation),
            Self::Attempt(_)
            | Self::RecoveringAfterRun
            | Self::ManualCompaction(_)
            | Self::Poisoned => None,
        }
    }

    pub(crate) const fn is_lent(&self) -> bool {
        matches!(self, Self::Attempt(_) | Self::ManualCompaction(_))
    }

    pub(crate) fn hydrate(
        &mut self,
        store: &dyn ConversationStore,
    ) -> Result<Option<&mut ConversationState>, super::ConversationRuntimeError> {
        match self.idle_conversation_mut() {
            Some(conversation) => conversation.hydrate(store),
            None => Ok(None),
        }
    }

    pub(crate) fn owned(&self) -> Option<&ConversationState> {
        self.idle_conversation().and_then(IdleConversation::owned)
    }

    pub(crate) const fn blocks_runtime_publication(&self) -> bool {
        self.is_foreground_active()
    }

    pub(crate) const fn as_attempt(&self) -> Option<&CurrentAttempt> {
        match self {
            Self::Attempt(current) => Some(current),
            _ => None,
        }
    }

    pub(crate) const fn as_scheduled(&self) -> Option<&CurrentScheduled> {
        match self {
            Self::Scheduled { current, .. } => Some(current),
            _ => None,
        }
    }

    pub(crate) fn as_scheduled_mut(&mut self) -> Option<&mut CurrentScheduled> {
        match self {
            Self::Scheduled { current, .. } => Some(current),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) const fn as_manual_compaction(&self) -> Option<&CurrentManualCompaction> {
        match self {
            Self::ManualCompaction(current) => Some(current),
            _ => None,
        }
    }

    pub(crate) fn cancel_for_drain(&self) {
        match self {
            Self::Attempt(current) => {
                let _ = current
                    .cancellation
                    .request_cancel(CancellationReason::RuntimeShutdown);
            }
            Self::Scheduled { current, .. } => {
                current
                    .cancellation
                    .cancel(CancellationReason::RuntimeShutdown);
            }
            Self::ManualCompaction(current) => {
                let _ = current
                    .cancellation
                    .request_cancel(CancellationReason::RuntimeShutdown);
            }
            Self::RecoveringAfterRun | Self::Idle(_) | Self::Poisoned => {}
        }
    }

    pub(crate) fn attempt_cancel_reason(&self) -> CancellationReason {
        match self {
            Self::Attempt(current) => current.cancellation.reason(),
            _ => CancellationReason::RuntimeShutdown,
        }
    }

    pub(crate) const fn steering_blocked(&self) -> bool {
        matches!(
            self,
            Self::Scheduled { .. }
                | Self::RecoveringAfterRun
                | Self::ManualCompaction(_)
                | Self::Poisoned
        )
    }

    pub(crate) const fn drain_settled(&self) -> bool {
        matches!(self, Self::Idle(_) | Self::Poisoned)
    }

    pub(crate) fn lend_for_manual_compaction(
        &mut self,
        current: CurrentManualCompaction,
    ) -> Option<ConversationState> {
        match std::mem::replace(self, Self::ManualCompaction(current)) {
            Self::Idle(IdleConversation::Owned(conversation)) => Some(conversation),
            Self::Idle(IdleConversation::Durable) => {
                *self = Self::Idle(IdleConversation::Durable);
                None
            }
            previous => {
                *self = previous;
                None
            }
        }
    }

    pub(crate) fn start_attempt(
        &mut self,
        attempt: CurrentAttempt,
    ) -> Result<(), Box<CurrentAttempt>> {
        if !self.is_idle() {
            return Err(Box::new(attempt));
        }
        *self = Self::Attempt(attempt);
        Ok(())
    }

    pub(crate) fn start_scheduled(&mut self, current: CurrentScheduled) -> bool {
        if !self.is_idle() {
            return false;
        }
        match std::mem::replace(self, Self::Poisoned) {
            Self::Idle(conversation) => {
                *self = Self::Scheduled {
                    current,
                    conversation,
                };
                true
            }
            _ => unreachable!("idle just proven"),
        }
    }

    pub(crate) fn finish_attempt(
        &mut self,
        attempt_id: &AttemptId,
        conversation: ConversationState,
    ) -> Option<CurrentAttempt> {
        let finished =
            matches!(self.as_attempt(), Some(current) if &current.attempt_id == attempt_id);
        if !finished {
            return None;
        }
        match std::mem::replace(self, Self::Idle(IdleConversation::Owned(conversation))) {
            Self::Attempt(current) => Some(current),
            previous => {
                *self = previous;
                None
            }
        }
    }

    pub(crate) fn finish_manual_compaction(
        &mut self,
        conversation: ConversationState,
    ) -> Option<CurrentManualCompaction> {
        match std::mem::replace(self, Self::Idle(IdleConversation::Owned(conversation))) {
            Self::ManualCompaction(current) => Some(current),
            previous => {
                *self = previous;
                None
            }
        }
    }

    pub(crate) fn finish_scheduled(&mut self, owner: &str) -> bool {
        let is_owner = matches!(self.as_scheduled(), Some(current) if current.owner == owner);
        if !is_owner {
            return false;
        }
        if let Self::Scheduled { conversation, .. } = std::mem::replace(self, Self::Poisoned) {
            *self = Self::Idle(conversation);
            true
        } else {
            unreachable!("scheduled owner just proven present")
        }
    }

    pub(crate) fn poison(&mut self) -> bool {
        if self.is_lent() {
            *self = Self::Poisoned;
            true
        } else {
            false
        }
    }

    pub(crate) fn lend(&mut self) -> Option<ConversationState> {
        match self {
            Self::Idle(conversation) => conversation.lend(),
            _ => None,
        }
    }
}

impl Drop for AttemptTaskPoisonGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        inner.poison_foreground_for_task(&self.attempt_id);
    }
}

impl AttemptTaskPoisonGuard {
    pub(crate) fn arm(inner: &Arc<RuntimeInner>, attempt_id: AttemptId) -> Self {
        Self {
            inner: Arc::downgrade(inner),
            attempt_id,
            armed: true,
        }
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

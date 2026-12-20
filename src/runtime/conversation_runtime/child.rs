use super::{
    ConversationRole, ConversationRuntime, DrainTrigger, DurableOperation, InboundAdmission,
    InboundAdmissionError, NativeAttemptSettlement, SemanticInboundClass, UserContentBlock,
    UserSource,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParentGuidanceSeal {
    Sealed,
    Open,
    DurabilityFailed { diagnostic: String },
}

/// The child's explicit control handle (Issue #606): every child-scoped
/// API lives here, off the generic `ConversationRuntime` surface. It is
/// obtainable at composition while the runtime is `Inactive` — it does not
/// depend on activation, host binding, or route installation.
pub struct ChildControl {
    runtime: ConversationRuntime,
}

impl ChildControl {
    pub(crate) fn new(runtime: ConversationRuntime) -> Self {
        Self { runtime }
    }
}

impl ChildControl {
    fn inner(&self) -> &std::sync::Arc<super::RuntimeInner> {
        &self.runtime.inner
    }

    fn require_subagent_child(&self) {
        assert!(
            matches!(self.inner().role, ConversationRole::SubagentChild),
            "parent guidance and terminal seal are SubagentChild-only"
        );
    }
    pub(crate) fn submit_delegation(
        &self,
        parent: &crate::runtime::identity::AgentId,
        activation: &crate::runtime::identity::SubagentId,
        content: Vec<UserContentBlock>,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        self.runtime.admit_sourced_inbound(
            UserSource::Agent {
                agent_id: parent.clone(),
            },
            content,
            SemanticInboundClass::Ordinary,
            Some(format!("delegation:{activation}")),
        )
    }

    pub(crate) fn submit_parent_guidance(
        &self,
        correlation: String,
        source: UserSource,
        content: Vec<UserContentBlock>,
    ) -> Result<InboundAdmission, InboundAdmissionError> {
        self.require_subagent_child();
        self.runtime.admit_sourced_inbound(
            source,
            content,
            SemanticInboundClass::ParentGuidance,
            Some(correlation),
        )
    }

    pub(crate) fn gate_child_turns(&self) {
        let mut state = self.inner().lock_state();
        state.child_mut().parent_turn_permits = Some(0);
    }

    pub(crate) fn child_activity(
        &self,
    ) -> tokio::sync::watch::Receiver<crate::runtime::subagent::activity::SubagentObservation> {
        self.inner()
            .pending
            .get()
            .expect("native observation bridge")
            .child_activity()
    }

    pub(crate) async fn child_attempt_settlement(&self, after: u64) -> NativeAttemptSettlement {
        self.runtime.attempt_settlement(after).await
    }

    pub(crate) fn release_child_turn(&self) {
        let mut state = self.inner().lock_state();
        if let Some(permits) = state.child_mut().parent_turn_permits.as_mut() {
            *permits = permits.saturating_add(1);
        }
        self.inner().wake.notify.notify_one();
    }

    pub(crate) async fn seal_parent_guidance(&self, observed_terminals: u64) -> ParentGuidanceSeal {
        self.require_subagent_child();
        #[cfg(test)]
        let seal_gate = self
            .inner()
            .probe
            .lock()
            .expect("coordinator probe lock poisoned")
            .as_ref()
            .and_then(|probe| probe.parent_guidance_seal_gate.clone());
        #[cfg(test)]
        if let Some(gate) = seal_gate {
            tokio::task::block_in_place(|| gate.enter());
        }
        loop {
            // Armed before the state is read, so a settlement that fires
            // while the lock is held is never missed.
            let settled = self.inner().settlement.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            {
                let mut state = self.inner().lock_state();
                if state
                    .child()
                    .is_some_and(|child| child.parent_guidance_sealed)
                {
                    return ParentGuidanceSeal::Sealed;
                }
                if state.foreground.admitted_attempts > observed_terminals {
                    return ParentGuidanceSeal::Open;
                }
                if state.foreground.slot.as_attempt().is_none() {
                    match self.inner().mailbox.has_admissible_input() {
                        Ok(true) => return ParentGuidanceSeal::Open,
                        Ok(false) => {}
                        Err(error) => {
                            let diagnostic = format!(
                                "the child terminal seal could not verify the pending inbound inbox: {error}"
                            );
                            drop(state);
                            self.inner().commit_failure_and_observe(
                                DurableOperation::ParentGuidanceSeal,
                                diagnostic.clone(),
                            );
                            return ParentGuidanceSeal::DurabilityFailed { diagnostic };
                        }
                    }
                    state.child_mut().parent_guidance_sealed = true;
                    return ParentGuidanceSeal::Sealed;
                }
            }
            settled.await;
        }
    }

    #[cfg(test)]
    pub(crate) fn seal_probe_calls(&self) -> usize {
        self.inner().mailbox.pending_probe_calls()
    }

    #[cfg(test)]
    pub(crate) fn arm_seal_probe_failures(&self, count: usize) {
        self.inner().mailbox.arm_pending_probe_failures(count);
    }

    pub(crate) async fn settle_child_physical_lifetime(
        &self,
        parent_lost: bool,
    ) -> Result<(), Vec<String>> {
        let trigger = if !self.runtime.is_activated() {
            DrainTrigger::PreparationRollback
        } else if parent_lost {
            DrainTrigger::ParentLost
        } else {
            DrainTrigger::RuntimeShutdown
        };
        let completion = self
            .inner()
            .begin_drain_internal(trigger)
            .map_err(|error| vec![format!("{error:?}")])?;
        completion.wait_outcome().await.physical
    }
}

#[cfg(test)]
mod tests;

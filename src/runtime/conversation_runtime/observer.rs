use super::{
    AgentExecutionObserver, AgentStatusObservation, Arc, AttemptId, BackgroundExecutionSnapshot,
    BackgroundObserver, CapabilityObserver, CapabilitySnapshot, ConversationObservation,
    InboundObserver, InteractionObserver, InteractionOutcome, InteractionRef, MessageBlock,
    PublicationFrame, PublicationStreamStart, RuntimeEvent, RuntimeInner, Weak,
};
use crate::durable::observation::NativeObservationBatch;

pub(crate) struct RuntimeObserver {
    pub(super) inner: Weak<RuntimeInner>,
}

impl RuntimeObserver {
    pub(super) fn publish_native_batch(
        fanout: &crate::runtime::observation::ObservationFanout,
        receipt: &crate::durable::observation::NativeObservationBatch,
        journal_sequence: u64,
    ) {
        if receipt
            .journal_range
            .is_some_and(|(_, last)| last != journal_sequence)
        {
            return;
        }
        if !fanout.native_batch(receipt).is_installed() {
            fanout.source_failed();
        }
    }

    pub(crate) fn new(inner: &Arc<RuntimeInner>) -> Self {
        Self {
            inner: Arc::downgrade(inner),
        }
    }

    pub(super) fn publish_owner(
        &self,
        observation: &ConversationObservation,
        committed: &crate::events::types::RuntimeEventEnvelope,
    ) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let Some(fanout) = inner.pending.get() else {
            return;
        };
        let batch = committed
            .observation
            .as_ref()
            .and_then(|ephemeral| ephemeral.get::<NativeObservationBatch>());
        if !fanout.native_owner(observation, batch).is_installed() {
            fanout.source_failed();
        }
    }

    pub(crate) fn push(&self, observation: ConversationObservation) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        inner.observe(observation);
    }
}

impl crate::goal::GoalObserver for RuntimeObserver {
    fn changed(&self, receipt: Option<&Arc<crate::durable::GoalObservationReceipt>>) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let Some(fanout) = inner.pending.get() else {
            return;
        };
        let Some(receipt) = receipt else {
            fanout.source_failed();
            return;
        };
        if !fanout.native_goal(receipt).is_installed() {
            fanout.source_failed();
        }
    }
}

impl AgentExecutionObserver for RuntimeObserver {
    fn observe_event(
        &self,
        _attempt_id: &AttemptId,
        event: &RuntimeEvent,
        journal_sequence: u64,
        tool_occurrence: Option<&crate::events::types::ToolObservationOccurrence>,
        receipt: Option<&crate::durable::observation::NativeObservationBatch>,
    ) {
        if let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            if matches!(
                event,
                RuntimeEvent::ModelRequestStarted { .. }
                    | RuntimeEvent::ModelRequestCompleted { .. }
                    | RuntimeEvent::ModelRequestFailed { .. }
            ) {
                fanout.trace_live.clear_request();
            }
            fanout.observe_tool_execution(event, tool_occurrence);
            if let Some(receipt) = receipt {
                Self::publish_native_batch(fanout, receipt, journal_sequence);
            } else {
                fanout.source_failed();
            }
        }
    }

    fn observe_committed(
        &self,
        attempt_id: &AttemptId,
        _block: &MessageBlock,
        receipt: &crate::durable::TranscriptCommitReceipt,
    ) {
        if receipt.observation.native_release_sequence.is_some() {
            return;
        }
        self.push(ConversationObservation::CanonicalCommitted {
            attempt_id: Some(attempt_id.clone()),
            receipt: receipt.clone(),
        });
    }

    fn observe_status(
        &self,
        observation: &AgentStatusObservation,
        source: Option<&crate::durable::StatusObservationSource>,
    ) {
        self.push(ConversationObservation::Status(
            crate::observation::status::prepared_status_view(observation, source),
        ));
    }

    fn observe_contribution_status(
        &self,
        contribution: &crate::context::contribution::ContributionStart,
        _attempt: &AttemptId,
        _turn: u32,
        source: Option<&crate::durable::StatusObservationSource>,
    ) {
        if contribution.presentation.is_none() {
            return;
        }
        if source.is_none()
            && let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            fanout.source_failed();
        }
    }

    fn observe_first_output(&self, request: &crate::runtime::identity::RequestId, millis: u64) {
        if let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            fanout.trace_live.first_output(request, millis);
        }
    }

    fn observe_publication_discarded(&self, start: &PublicationStreamStart) {
        self.push(ConversationObservation::PublicationDiscarded {
            start: start.clone(),
        });
    }

    fn observe_publication_opened(&self, attempt_id: &AttemptId, start: &PublicationStreamStart) {
        if let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            fanout.publication_opened(attempt_id, start);
        }
    }

    fn observe_publication(
        &self,
        attempt_id: &AttemptId,
        frame: &PublicationFrame,
        receipt: &crate::publication::PublicationFrameReceipt,
    ) {
        if let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            fanout.publication_frame(attempt_id, frame, receipt);
        }
    }

    fn observe_tool_progress(
        &self,
        attempt_id: &AttemptId,
        tool_call_id: &crate::runtime::identity::ToolCallId,
        tool_id: &crate::runtime::identity::ToolId,
        progress: &crate::tools::types::ToolProgress,
    ) {
        self.push(ConversationObservation::ToolProgress {
            attempt_id: attempt_id.clone(),
            tool_call_id: tool_call_id.clone(),
            tool_id: tool_id.clone(),
            progress: crate::tools::types::ToolProgress {
                message: progress.message.as_deref().map(|message| {
                    let mut end = message
                        .len()
                        .min(crate::tools::limits::MAX_PROGRESS_MESSAGE_BYTES);
                    while !message.is_char_boundary(end) {
                        end -= 1;
                    }
                    message[..end].to_owned()
                }),
                completed: progress.completed,
                total: progress.total,
            },
        });
    }
}

// The mailbox fires `on_enqueued`/`on_drained` while the mailbox lock is
// held, and `admit_next_attempt` drains the mailbox under the coordinator
// lock: taking the coordinator lock here would close the cycle. Enqueue
// into the leaf queue only; admission wakeup is the mailbox's own shared
// wake handle (see [`ConversationInboundMailbox::wake`]), which fires at
// the same publication linearization point whether or not any observer is
// installed.
impl InboundObserver for RuntimeObserver {
    fn on_pending(
        &self,
        receipt: Option<&Arc<crate::durable::PendingObservationReceipt>>,
        cut: &crate::durable::reading::ConversationReadCut,
    ) {
        if receipt.is_some_and(|receipt| receipt.native_release_sequence.is_some()) {
            return;
        }
        if let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            fanout.native_pending(receipt, cut);
        }
    }
}

// Registry -> fan-out dispatch -> native publication gate -> raw Projection.
// Immutable headers and same-append receipts need no Registry re-entry, Store
// reads, socket readiness or await inside the native display boundary.
impl BackgroundObserver for RuntimeObserver {
    fn on_committed(
        &self,
        snapshot: &BackgroundExecutionSnapshot,
        committed: &crate::events::types::RuntimeEventEnvelope,
        cut: crate::runtime::identity::ObservationCollectionCut,
        ordinal: Option<u64>,
    ) {
        self.publish_owner(
            &ConversationObservation::CollectionProof {
                owner: "jobs",
                cut,
                ordinal,
                observation: Box::new(ConversationObservation::Background(snapshot.clone())),
            },
            committed,
        );
    }
    fn on_snapshot(
        &self,
        snapshot: &BackgroundExecutionSnapshot,
        cut: crate::runtime::identity::ObservationCollectionCut,
        ordinal: Option<u64>,
    ) {
        self.push(ConversationObservation::CollectionProof {
            owner: "jobs",
            cut,
            ordinal,
            observation: Box::new(ConversationObservation::Background(snapshot.clone())),
        });
    }
}

impl crate::runtime::subagent::SubagentObserver for RuntimeObserver {
    fn on_committed(
        &self,
        agent: Option<&crate::runtime::subagent::AgentSnapshot>,
        snapshot: &crate::runtime::subagent::SubagentSnapshot,
        committed: &crate::events::types::RuntimeEventEnvelope,
        cut: crate::runtime::identity::ObservationCollectionCut,
        ordinal: Option<u64>,
    ) {
        self.publish_owner(
            &ConversationObservation::CollectionProof {
                owner: "agents",
                cut,
                ordinal,
                observation: Box::new(ConversationObservation::SubagentLifecycle {
                    agent: agent.cloned().map(Box::new),
                    snapshot: snapshot.clone(),
                }),
            },
            committed,
        );
    }
    fn on_snapshot(
        &self,
        agent: Option<&crate::runtime::subagent::AgentSnapshot>,
        snapshot: &crate::runtime::subagent::SubagentSnapshot,
        cut: crate::runtime::identity::ObservationCollectionCut,
        ordinal: Option<u64>,
    ) {
        self.push(ConversationObservation::CollectionProof {
            owner: "agents",
            cut,
            ordinal,
            observation: Box::new(ConversationObservation::SubagentLifecycle {
                agent: agent.cloned().map(Box::new),
                snapshot: snapshot.clone(),
            }),
        });
    }

    fn on_activity(
        &self,
        snapshot: &crate::runtime::subagent::SubagentSnapshot,
        cut: crate::runtime::identity::ObservationCollectionCut,
        ordinal: Option<u64>,
    ) {
        self.push(ConversationObservation::CollectionProof {
            owner: "agents",
            cut,
            ordinal,
            observation: Box::new(ConversationObservation::SubagentActivity(snapshot.clone())),
        });
    }

    fn on_interaction_pending(
        &self,
        interaction: &crate::observation::interaction::RuntimeClientInteractionHeader,
        proof: &crate::runtime::subagent::ChildPendingHeadProof,
    ) {
        self.push(ConversationObservation::ObservationBatch(vec![
            ConversationObservation::InteractionPending {
                interaction: interaction.clone(),
                audit: None,
            },
            child_pending_head_observation(proof),
        ]));
    }
    fn on_interaction_settled(
        &self,
        interaction: &InteractionRef,
        outcome: &InteractionOutcome,
        proof: &crate::runtime::subagent::ChildPendingHeadProof,
    ) {
        self.push(ConversationObservation::ObservationBatch(vec![
            ConversationObservation::InteractionSettled {
                interaction: interaction.clone(),
                outcome: outcome.clone(),
                audit: None,
            },
            child_pending_head_observation(proof),
        ]));
    }
    fn on_interaction_head(&self, proof: &crate::runtime::subagent::ChildPendingHeadProof) {
        self.push(child_pending_head_observation(proof));
    }
}

impl CapabilityObserver for RuntimeObserver {
    fn on_snapshot(
        &self,
        snapshot: &Arc<CapabilitySnapshot>,
        availability: &crate::capabilities::CapabilityAvailability,
    ) {
        self.push(ConversationObservation::Capability {
            source: crate::observation::capability_source::CapabilityReadSource::new(
                Arc::clone(snapshot),
                availability.clone(),
            ),
        });
    }
}

pub(super) fn child_pending_head_observation(
    proof: &crate::runtime::subagent::ChildPendingHeadProof,
) -> ConversationObservation {
    ConversationObservation::PendingHead {
        owner: "pending_children",
        cut: proof.cut,
        head: proof.head.clone(),
    }
}

pub(super) fn pending_head_observation(
    proof: &crate::runtime::interaction::PendingHeadProof,
) -> ConversationObservation {
    let head = proof
        .head
        .iter()
        .map(|(sequence, source)| {
            let mut header = source.header().clone();
            header.source_offset = sequence.checked_mul(2).expect("pending source offset");
            header
        })
        .collect();
    ConversationObservation::PendingHead {
        owner: "pending_primary",
        cut: proof.cut,
        head,
    }
}

impl InteractionObserver for RuntimeObserver {
    fn on_pending(
        &self,
        source: &Arc<crate::runtime::interaction::source::PendingInteractionSource>,
        audit: Option<&(
            crate::events::types::RuntimeEventEnvelope,
            crate::durable::TranscriptCursor,
        )>,
        proof: &crate::runtime::interaction::PendingHeadProof,
    ) {
        self.push(ConversationObservation::ObservationBatch(vec![
            ConversationObservation::InteractionPending {
                interaction: source.header().clone(),
                audit: audit.cloned(),
            },
            pending_head_observation(proof),
        ]));
    }

    fn on_settled(
        &self,
        interaction_id: &crate::runtime::identity::InteractionId,
        outcome: &InteractionOutcome,
        audit: Option<&(
            crate::events::types::RuntimeEventEnvelope,
            crate::durable::TranscriptCursor,
        )>,
        proof: &crate::runtime::interaction::PendingHeadProof,
    ) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        self.push(ConversationObservation::ObservationBatch(vec![
            ConversationObservation::InteractionSettled {
                interaction: InteractionRef::new(
                    inner.conversation_id.clone(),
                    interaction_id.clone(),
                ),
                outcome: outcome.clone(),
                audit: audit.cloned(),
            },
            pending_head_observation(proof),
        ]));
    }
}

impl RuntimeInner {
    #[allow(clippy::needless_pass_by_value)]
    pub(super) fn observe(&self, observation: ConversationObservation) {
        if let ConversationObservation::CanonicalCommitted { receipt, .. } = &observation
            && (receipt.ordinal.checked_add(1) != Some(receipt.observation.count)
                || receipt.observation.journal_range.is_some())
        {
            return;
        }
        if let Some(pending) = self.pending.get()
            && matches!(
                pending.push(&observation),
                Some(crate::runtime::observation::NativeReceiptInstallation::Unavailable)
            )
        {
            pending.source_failed();
        }
    }
}

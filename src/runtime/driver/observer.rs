use super::{
    Arc, AttemptId, BackgroundExecutionSnapshot, BackgroundObserver, CapabilityObserver,
    CapabilitySnapshot, ConversationObservation, InboundObserver, InteractionObserver,
    InteractionOutcome, InteractionRef, PublicationFrame, PublicationStreamStart, RuntimeEvent,
    RuntimeInner, Weak,
};
use rustx_session::observation::NativeObservationBatch;

pub(crate) struct RuntimeObserver {
    pub(super) inner: Weak<RuntimeInner>,
}

impl RuntimeObserver {
    pub(super) fn publish_native_batch(
        fanout: &crate::runtime::observation::ObservationFanout,
        envelope: &rustx_events::types::RuntimeEventEnvelope,
    ) {
        let Some(receipt) = envelope
            .observation
            .as_ref()
            .and_then(|item| item.get::<NativeObservationBatch>())
        else {
            fanout.source_failed();
            return;
        };
        if receipt
            .journal_range
            .is_some_and(|(_, last)| last != envelope.sequence)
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
        committed: &rustx_events::types::RuntimeEventEnvelope,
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
    fn changed(&self, receipt: Option<&Arc<rustx_session::GoalObservationReceipt>>) {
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

impl RuntimeObserver {
    pub(crate) fn committed_event(&self, envelope: &rustx_events::types::RuntimeEventEnvelope) {
        if let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            if matches!(
                envelope.event,
                RuntimeEvent::ModelRequestStarted { .. }
                    | RuntimeEvent::ModelRequestCompleted { .. }
                    | RuntimeEvent::ModelRequestFailed { .. }
            ) {
                fanout.trace_live.clear_request();
            }
            fanout.observe_tool_execution(&envelope.event, envelope.tool_occurrence.as_ref());
            Self::publish_native_batch(fanout, envelope);
        }
    }

    pub(crate) fn missing_status_source(&self) {
        if let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            fanout.source_failed();
        }
    }

    pub(crate) fn observe_first_output(
        &self,
        request: &crate::runtime::identity::RequestId,
        millis: u64,
    ) {
        if let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            fanout.trace_live.first_output(request, millis);
        }
    }

    pub(crate) fn observe_publication_discarded(&self, start: &PublicationStreamStart) {
        self.push(ConversationObservation::PublicationDiscarded {
            start: start.clone(),
        });
    }

    pub(crate) fn observe_publication_opened(
        &self,
        attempt_id: &AttemptId,
        start: &PublicationStreamStart,
    ) {
        if let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            fanout.publication_opened(attempt_id, start);
        }
    }

    pub(crate) fn observe_publication(
        &self,
        attempt_id: &AttemptId,
        frame: &PublicationFrame,
        output: &rustx_session::stream::ReleasedOutput,
    ) {
        if let Some(inner) = self.inner.upgrade()
            && let Some(fanout) = inner.pending.get()
        {
            fanout.publication_frame(attempt_id, frame, output);
        }
    }

    pub(crate) fn observe_tool_progress(
        &self,
        attempt_id: &AttemptId,
        tool_call_id: &crate::runtime::identity::ToolCallId,
        tool_id: &crate::runtime::identity::ToolId,
        progress: &rustx_transcript::tools::types::ToolProgress,
    ) {
        self.push(ConversationObservation::ToolProgress {
            attempt_id: attempt_id.clone(),
            tool_call_id: tool_call_id.clone(),
            tool_id: tool_id.clone(),
            progress: rustx_transcript::tools::types::ToolProgress {
                message: progress.message.as_deref().map(|message| {
                    let mut end = message
                        .len()
                        .min(rustx_transcript::tools::limits::MAX_PROGRESS_MESSAGE_BYTES);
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

// Admission can hold the coordinator lock while publishing to the mailbox.
// Taking that lock from this callback would reverse the lock order.
impl InboundObserver for RuntimeObserver {
    fn on_pending(
        &self,
        receipt: Option<&Arc<rustx_session::PendingObservationReceipt>>,
        cut: &rustx_session::reading::ConversationReadCut,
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
        committed: &rustx_events::types::RuntimeEventEnvelope,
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
        committed: &rustx_events::types::RuntimeEventEnvelope,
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
        interaction: &crate::observation::interaction::ViewInteractionHeader,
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
        _outcome: &InteractionOutcome,
        proof: &crate::runtime::subagent::ChildPendingHeadProof,
    ) {
        self.push(ConversationObservation::ObservationBatch(vec![
            ConversationObservation::InteractionSettled {
                interaction: interaction.clone(),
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
        availability: &rustx_declarations::capabilities::availability::CapabilityAvailability,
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
            rustx_events::types::RuntimeEventEnvelope,
            rustx_transcript::durable::canonical::TranscriptCursor,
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
        _outcome: &InteractionOutcome,
        audit: Option<&(
            rustx_events::types::RuntimeEventEnvelope,
            rustx_transcript::durable::canonical::TranscriptCursor,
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
                audit: audit.cloned(),
            },
            pending_head_observation(proof),
        ]));
    }
}

impl RuntimeInner {
    #[allow(clippy::needless_pass_by_value)]
    pub(super) fn observe(&self, observation: ConversationObservation) {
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

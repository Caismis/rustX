#[cfg(test)]
use super::RuntimeEvent;
#[cfg(test)]
use super::views::is_attempt_terminal;
use super::{
    ConversationObservation, ForegroundToolState, LiveProjection, ViewAttemptFailure, ViewError,
    bounded_diagnostic,
};
use crate::runtime::identity::AttemptId;
use std::sync::Arc;

pub(super) fn invalidates_read_domains(observation: &ConversationObservation) -> bool {
    match observation {
        ConversationObservation::JournalFact(witness) => {
            !matches!(
                witness.owner.as_ref(),
                Some(rustx_session::observation::RequestOwnerKind::Auxiliary)
            ) && witness.auxiliary_call_id.is_none()
        }
        ConversationObservation::JournalSourceReady => false,
        ConversationObservation::CanonicalCommitted { .. }
        | ConversationObservation::PublicationDiscarded { .. }
        | ConversationObservation::PendingReceipt(_) => true,
        #[cfg(test)]
        ConversationObservation::InboundEnqueued(_)
        | ConversationObservation::InboundDrained(_)
        | ConversationObservation::PendingInboundChanged(_) => true,
        #[cfg(test)]
        ConversationObservation::Committed { .. } => true,
        ConversationObservation::InteractionPending { audit, .. }
        | ConversationObservation::InteractionSettled { audit, .. } => audit.is_some(),
        ConversationObservation::ConfigurationApplied => true,
        #[cfg(test)]
        ConversationObservation::Event { event, .. } => invalidates_event(event),
        #[cfg(test)]
        ConversationObservation::ManualCompactionEvent { event, .. } => invalidates_event(event),
        ConversationObservation::ObservationBatch(_)
        | ConversationObservation::JournalBatch { .. }
        | ConversationObservation::CollectionProof { .. }
        | ConversationObservation::ToolOccurrenceProof { .. }
        | ConversationObservation::Published { .. } => {
            unreachable!("publication envelopes are classified through their contents")
        }
        #[cfg(test)]
        ConversationObservation::InteractionRemoved { .. } => false,
        #[cfg(test)]
        ConversationObservation::Publication { .. } => false,
        ConversationObservation::PendingHead { .. }
        | ConversationObservation::Workflow(_)
        | ConversationObservation::GoalChanged(_)
        | ConversationObservation::Status(_)
        | ConversationObservation::PublicationOpened { .. }
        | ConversationObservation::Background(_)
        | ConversationObservation::ToolProgress { .. }
        | ConversationObservation::SubagentLifecycle { .. }
        | ConversationObservation::SubagentActivity(_)
        | ConversationObservation::Capability { .. }
        | ConversationObservation::Resources { .. }
        | ConversationObservation::AttemptAdmitted { .. }
        | ConversationObservation::SessionModelChanged { .. }
        | ConversationObservation::Shutdown
        | ConversationObservation::DurableFailure
        | ConversationObservation::DurabilityFailed { .. } => false,
    }
}
#[cfg(test)]
pub(super) fn invalidates_event(event: &RuntimeEvent) -> bool {
    match event {
        RuntimeEvent::ModelRequestStarted { owner, .. }
        | RuntimeEvent::ModelRequestCompleted { owner, .. }
        | RuntimeEvent::ModelRequestFailed { owner, .. } => matches!(
            owner,
            rustx_model::snapshot::ModelRequestOwner::Agent { .. }
        ),
        RuntimeEvent::AttemptStarted { .. }
        | RuntimeEvent::AttemptCompleted { .. }
        | RuntimeEvent::AttemptCancelled { .. }
        | RuntimeEvent::AttemptFailed { .. }
        | RuntimeEvent::AttemptTimedOut { .. }
        | RuntimeEvent::AttemptLimitExceeded { .. }
        | RuntimeEvent::TurnStarted
        | RuntimeEvent::ModelRetryScheduled { .. }
        | RuntimeEvent::AssistantMessageCommitted { .. }
        | RuntimeEvent::WorkflowDeliveryCommitted { .. }
        | RuntimeEvent::ToolMessageCommitted { .. }
        | RuntimeEvent::CompactionStarted { .. }
        | RuntimeEvent::CompactionOperationUpdated { .. }
        | RuntimeEvent::CompactionChunkAccepted { .. }
        | RuntimeEvent::CompactionSkipped { .. }
        | RuntimeEvent::CompactionCancelled { .. }
        | RuntimeEvent::CompactionCompleted { .. } => true,
        _ => false,
    }
}

impl LiveProjection {
    #[allow(clippy::too_many_lines)]
    pub(crate) fn apply(&mut self, observation: ConversationObservation) {
        if self.exhausted {
            return;
        }
        #[cfg(test)]
        if let ConversationObservation::Publication { attempt_id, frame } = observation {
            self.ensure_attempt(&attempt_id);
            let output = rustx_session::stream::ReleasedOutput::test_frame(
                self.live.as_ref().map(|live| &live.output),
                self.snapshot.conversation_id.clone(),
                self.publication_start.clone().expect("open stream"),
                frame.clone(),
            );
            self.release_frame(&frame, &output);
            return;
        }
        let observation = match observation {
            ConversationObservation::Workflow(mut cuts) => {
                cuts.retain(|source| source.revision().0 > self.domain_revision("workflows"));
                if cuts.is_empty() {
                    return;
                }
                if cuts.len() > 1 {
                    for source in cuts {
                        self.apply(ConversationObservation::Workflow(vec![source]));
                    }
                    return;
                }
                ConversationObservation::Workflow(cuts)
            }
            other => other,
        };
        if let ConversationObservation::PendingReceipt(receipt) = observation {
            self.apply_pending_receipt(Some(receipt.as_ref()));
            return;
        }
        if let ConversationObservation::ToolOccurrenceProof {
            occurrence,
            observation,
        } = observation
        {
            let previous = self.tool_occurrence.replace(occurrence);
            self.apply(*observation);
            self.tool_occurrence = previous;
            return;
        }
        if let ConversationObservation::CollectionProof {
            owner,
            cut,
            ordinal,
            observation,
        } = observation
        {
            self.apply_collection_proof(owner, cut, ordinal, observation);
            return;
        }
        if let ConversationObservation::ObservationBatch(observations) = observation {
            self.apply_observation_batch(observations);
            return;
        }
        if let ConversationObservation::Published { observation, .. } = observation {
            self.apply(*observation);
            return;
        }
        if let ConversationObservation::JournalBatch {
            through,
            observations,
        } = observation
        {
            self.apply_journal_batch(through, observations);
            return;
        }
        if let ConversationObservation::JournalFact(witness) = &observation {
            let from_journal = !self.publication_state.installing_native_batch;
            let canonical_pending = from_journal
                && !witness.source_unavailable
                && self.journal_canonical_pending(witness);
            if self.awaits_attempt_receipt(witness, from_journal)
                || (canonical_pending && witness.event_kind == "tool_execution_started")
                || (from_journal
                    && witness.sequence <= self.journal_through
                    && !witness.source_unavailable
                    && witness.auxiliary_call_id.is_none()
                    && !matches!(
                        witness.owner.as_ref(),
                        Some(rustx_session::observation::RequestOwnerKind::Auxiliary)
                    ))
                || self.already_installed_tool_start(witness)
            {
                self.prepared_failures.remove(&witness.sequence);
                self.prepared_outcomes.remove(&witness.sequence);
                return;
            }
        }
        if !self.prepare_observation_revision(&observation) {
            return;
        }
        let published = self.fold(observation);
        #[cfg(test)]
        self.probe_publish_enter();
        if published {
            self.publish();
        }
    }

    fn expects_attempt_receipt(
        &self,
        witness: &rustx_session::observation::ObservationEventWitness,
    ) -> bool {
        !witness.source_unavailable
            && matches!(
                witness.event_kind.as_str(),
                "attempt_started"
                    | "attempt_completed"
                    | "attempt_failed"
                    | "attempt_cancelled"
                    | "attempt_timed_out"
                    | "attempt_limit_exceeded"
                    | "turn_started"
            )
            && self.snapshot.attempt.as_ref().is_some_and(|attempt| {
                attempt.execution_settings.is_some()
                    && witness.attempt_id.is_some()
                    && attempt.attempt_id == witness.attempt_id
            })
    }

    fn awaits_attempt_receipt(
        &mut self,
        witness: &rustx_session::observation::ObservationEventWitness,
        from_journal: bool,
    ) -> bool {
        if !self.expects_attempt_receipt(witness) {
            return false;
        }
        let publication = &mut self.publication_state;
        if from_journal {
            publication.attempt_receipt_required =
                publication.attempt_receipt_required.max(witness.sequence);
        } else {
            publication.attempt_receipt_through =
                publication.attempt_receipt_through.max(witness.sequence);
        }
        from_journal
    }

    fn journal_canonical_pending(
        &mut self,
        witness: &rustx_session::observation::ObservationEventWitness,
    ) -> bool {
        let required = witness.canonical_ledger_position.unwrap_or_default().max(
            witness
                .tool_occurrence
                .as_ref()
                .map_or(0, |occurrence| occurrence.ledger_position),
        );
        self.native_canonical_highwater = self.native_canonical_highwater.max(required);
        required > self.canonical_observed_through
    }

    pub(super) fn already_installed_tool_start(
        &self,
        witness: &rustx_session::observation::ObservationEventWitness,
    ) -> bool {
        if witness.source_unavailable
            || witness.event_kind != "tool_execution_started"
            || witness.sequence > self.journal_through
        {
            return false;
        }
        let Some(native) = &witness.tool_occurrence else {
            return false;
        };
        self.snapshot.attempt.as_ref().is_some_and(|attempt| {
            attempt.attempt_id.as_ref() == witness.attempt_id.as_ref()
                && attempt.foreground.iter().any(|slot| {
                    slot.occurrence.locator
                        == rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
                            position: native.ledger_position,
                        }
                        && slot.occurrence.block_index == native.block_index
                        && matches!(
                            slot.state,
                            ForegroundToolState::Running { .. }
                                | ForegroundToolState::Settled { .. }
                        )
                })
        })
    }

    pub(super) fn prepare_observation_revision(
        &mut self,
        observation: &ConversationObservation,
    ) -> bool {
        if invalidates_read_domains(observation) {
            self.read_through = self.journal_through;
            self.read_demand.invalidate();
            if !self.advance_read_revision() {
                return false;
            }
        }
        self.advance_domain_revisions(observation);
        #[cfg(test)]
        if let ConversationObservation::Event { attempt_id, event } = observation
            && is_attempt_terminal(event)
            && let Some(cursor) = self.prepared_terminals.remove(attempt_id)
        {
            self.observe_transcript_position(cursor);
        }
        match observation {
            ConversationObservation::InteractionPending {
                audit: Some((_, cursor)),
                ..
            }
            | ConversationObservation::InteractionSettled {
                audit: Some((_, cursor)),
                ..
            } => {
                self.observe_transcript_position(*cursor);
            }
            _ => {}
        }
        true
    }

    pub(super) fn apply_collection_proof(
        &mut self,
        owner: &'static str,
        cut: crate::runtime::identity::ObservationCollectionCut,
        ordinal: Option<u64>,
        observation: Box<ConversationObservation>,
    ) {
        let current = self.collection_cuts.get(owner).copied();
        let changed = current.is_none_or(|current| cut.generation > current.generation);
        let observed = if changed {
            self.collection_cuts.insert(owner.into(), cut);
            cut
        } else {
            current.expect("existing collection proof")
        };
        let adjusted = ordinal
            .and_then(|ordinal| ordinal.checked_add(observed.total.saturating_sub(cut.total)))
            .unwrap_or(u64::MAX);
        let previous = self.collection_ordinal.replace(adjusted);
        self.batch.changed |= changed;
        self.apply(*observation);
        self.collection_ordinal = previous;
        if !self.batch.staging && self.batch.changed {
            self.finish_publication();
        }
    }

    pub(super) fn apply_observation_batch(&mut self, observations: Vec<ConversationObservation>) {
        let nested = std::mem::replace(&mut self.batch.staging, true);
        for observation in observations {
            self.apply(observation);
        }
        if !nested {
            self.finish_publication();
        }
    }

    pub(super) fn apply_journal_batch(
        &mut self,
        through: Option<u64>,
        observations: Vec<ConversationObservation>,
    ) {
        let nested = std::mem::replace(&mut self.batch.staging, true);
        for observation in observations {
            if let ConversationObservation::JournalFact(witness) = &observation
                && let Some(position) = witness.entry_position
                && let Some(cut) = &mut self.source_cut
            {
                cut.read.through = cut.read.through.max(position);
            }
            self.apply(observation);
        }
        if let Some(through) = through {
            self.batch.changed |=
                through > self.journal_through || self.source_state.journal_failure;
            self.journal_through = self.journal_through.max(through);
            self.read_through = self.read_through.max(through);
            self.source_state.source_unavailable = false;
            self.source_state.journal_failure = false;
            if !nested {
                self.finish_publication();
            }
        } else {
            self.batch.staging = nested;
            self.source_state.source_unavailable = true;
            self.source_state.journal_failure = true;
            self.read_failure = Some("native Journal observation source unavailable".into());
            self.wake_subscribers();
        }
    }

    pub(crate) fn apply_manual_compaction(
        &mut self,
        request: Option<&crate::runtime::identity::ManualCompactionRequestId>,
        batch: Option<&rustx_session::observation::NativeObservationBatch>,
    ) {
        let Some(batch) = batch else {
            self.mark_observation_unavailable("native manual compaction source unavailable".into());
            return;
        };
        let (rustx_session::observation::NativeObservationTransition::Single(witness)
        | rustx_session::observation::NativeObservationTransition::Compaction(witness)) =
            &batch.transition
        else {
            self.mark_observation_unavailable(
                "invalid native manual compaction source family".into(),
            );
            return;
        };
        self.snapshot.context.manual_compaction =
            Some(super::super::snapshot::ViewManualCompaction {
                request_id: request.cloned(),
                released: !matches!(
                    witness.event_kind.as_str(),
                    "compaction_started" | "compaction_chunk_accepted"
                ),
                skipped: witness.event_kind == "compaction_skipped",
                cancelled: witness.event_kind == "compaction_cancelled",
                error: (witness.event_kind == "compaction_failed")
                    .then(|| {
                        witness
                            .value
                            .get("error")
                            .and_then(serde_json::Value::as_str)
                            .map(bounded_diagnostic)
                    })
                    .flatten(),
            });
        self.apply_native_batch(batch);
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn apply_native_batch(
        &mut self,
        batch: &rustx_session::observation::NativeObservationBatch,
    ) {
        use rustx_session::observation::NativeObservationTransition;
        let mut observations = Vec::with_capacity(34);
        let model_turn = matches!(
            batch.transition,
            NativeObservationTransition::ModelTurnSettlement { .. }
        );
        if !model_turn {
            if let Some(pending) = &batch.pending {
                self.apply_pending_receipt(Some(pending));
            }
            self.prepare_native_canonical(batch, &mut observations);
        }
        match &batch.transition {
            NativeObservationTransition::Single(value)
            | NativeObservationTransition::Adoption(value)
            | NativeObservationTransition::Compaction(value) => {
                self.prepare_native_witness(batch, value, &mut observations);
            }
            NativeObservationTransition::RequestStart {
                started,
                contributions,
                statuses,
                ..
            } => {
                self.prepare_native_witness(batch, started, &mut observations);
                for contribution in contributions {
                    self.prepare_native_witness(batch, contribution, &mut observations);
                }
                observations.extend(
                    statuses
                        .iter()
                        .cloned()
                        .map(ConversationObservation::Status),
                );
            }
            NativeObservationTransition::AttemptFirstTurn {
                attempt: first,
                turn: second,
            }
            | NativeObservationTransition::WorkflowTerminal {
                terminal: first,
                output: second,
            } => {
                self.prepare_native_witness(batch, first, &mut observations);
                self.prepare_native_witness(batch, second, &mut observations);
            }
            NativeObservationTransition::ModelTurnSettlement {
                provider,
                canonical,
                assistant,
                boundary,
            } => {
                use rustx_session::observation::ModelTurnObservationBoundary;
                self.prepare_native_witness(batch, provider, &mut observations);
                self.prepare_native_canonical_receipt(
                    assistant,
                    canonical.attempt_id.clone(),
                    &mut observations,
                );
                self.prepare_native_witness(batch, canonical, &mut observations);
                match boundary {
                    Some(ModelTurnObservationBoundary::PendingHooks { turn }) => {
                        self.prepare_native_witness(batch, turn, &mut observations);
                    }
                    Some(ModelTurnObservationBoundary::Completed { turn, attempt }) => {
                        self.prepare_native_witness(batch, turn, &mut observations);
                        self.prepare_native_witness(batch, attempt, &mut observations);
                    }
                    Some(ModelTurnObservationBoundary::Adopted {
                        turn,
                        adoption,
                        canonical,
                    }) => {
                        self.prepare_native_witness(batch, turn, &mut observations);
                        if let Some(pending) = &batch.pending {
                            observations
                                .push(ConversationObservation::PendingReceipt(pending.clone()));
                        }
                        self.prepare_native_canonical_receipt(
                            canonical,
                            adoption.attempt_id.clone(),
                            &mut observations,
                        );
                        self.prepare_native_witness(batch, adoption, &mut observations);
                    }
                    None => {}
                }
            }
        }
        self.record_native_cut(batch.read_cut.clone());
        self.source_state.source_unavailable = false;
        self.install_native_trace_total(batch.trace_total);
        self.publication_state.installing_native_batch = true;
        self.apply(ConversationObservation::ObservationBatch(observations));
        self.publication_state.installing_native_batch = false;
        if batch.source_unavailable {
            self.mark_observation_unavailable("native Journal display family unavailable".into());
        }
    }

    pub(crate) fn needs_journal_failure(
        &self,
        witness: &rustx_session::observation::ObservationEventWitness,
    ) -> bool {
        if witness.auxiliary_call_id.is_some()
            || matches!(
                witness.owner,
                Some(rustx_session::observation::RequestOwnerKind::Auxiliary)
            )
            || (!witness.source_unavailable && witness.sequence <= self.journal_through)
        {
            return false;
        }
        !self.expects_attempt_receipt(witness)
    }

    fn prepare_native_witness(
        &mut self,
        batch: &rustx_session::observation::NativeObservationBatch,
        witness: &rustx_session::observation::ObservationEventWitness,
        observations: &mut Vec<ConversationObservation>,
    ) {
        if let Some(failure) = &batch.failure {
            self.prepare_failure(witness.sequence, failure.clone());
        }
        if batch.failure_deferred || batch.finish_reason_deferred {
            self.prepared_outcomes.insert(
                witness.sequence,
                (
                    batch.failure_deferred,
                    batch
                        .failure_sequence
                        .filter(|_| batch.failure_deferred && batch.failure_readable_end > 0)
                        .map(|sequence| crate::observation::tool::JournalFieldRef {
                            sequence,
                            path: vec!["normalized_failure".into()],
                            encoded_bytes: batch.failure_readable_end,
                        }),
                    batch.finish_reason_deferred,
                    batch.finish_reason.as_ref().map(|source| {
                        crate::observation::tool::JournalFieldRef {
                            sequence: source.sequence,
                            path: source.path.clone(),
                            encoded_bytes: source.encoded_bytes,
                        }
                    }),
                ),
            );
        }
        observations.push(ConversationObservation::JournalFact(witness.clone()));
    }

    fn prepare_native_canonical_receipt(
        &mut self,
        canonical: &Arc<rustx_session::CanonicalObservationBatch>,
        attempt_id: Option<AttemptId>,
        observations: &mut Vec<ConversationObservation>,
    ) {
        self.install_content_metadata(
            canonical
                .head
                .iter()
                .flat_map(|header| {
                    header
                        .content
                        .iter()
                        .map(|binding| Arc::clone(&binding.content_ref))
                })
                .collect(),
        );
        observations.push(ConversationObservation::CanonicalCommitted {
            attempt_id,
            batch: Arc::clone(canonical),
        });
    }

    pub(super) fn prepare_native_canonical(
        &mut self,
        batch: &rustx_session::observation::NativeObservationBatch,
        observations: &mut Vec<ConversationObservation>,
    ) {
        use rustx_session::observation::NativeObservationTransition;
        if let Some(canonical) = &batch.canonical {
            let attempt_id = match &batch.transition {
                NativeObservationTransition::Single(witness)
                | NativeObservationTransition::Adoption(witness)
                | NativeObservationTransition::Compaction(witness) => witness.attempt_id.clone(),
                NativeObservationTransition::RequestStart { started, .. } => {
                    started.attempt_id.clone()
                }
                _ => None,
            };
            self.prepare_native_canonical_receipt(canonical, attempt_id, observations);
        }
    }

    pub(super) fn install_native_trace_total(&mut self, total: Option<u64>) {
        let Some(total) = total else {
            self.mark_observation_unavailable("native Trace count source unavailable".into());
            return;
        };
        let loaded = self.snapshot.trace.records.len() as u64;
        let previous = self
            .source_frontiers
            .get("trace.records")
            .map_or(0, |frontier| frontier.total);
        let total = total.max(previous);
        let mut frontier = super::super::trace::checkpoint_frontier(
            total,
            loaded,
            self.snapshot.trace.next_cursor.as_ref(),
        );
        if loaded < total {
            frontier.next_offset = Some(0);
        }
        self.source_frontiers
            .insert("trace.records".into(), frontier);
    }

    pub(crate) fn prepare_failure(&mut self, sequence: u64, failure: ViewAttemptFailure) {
        self.prepared_failures.insert(sequence, failure);
    }

    #[cfg(test)]
    pub(crate) fn fold_workflows(
        &mut self,
        workflows: crate::runtime::workflow::read_model::WorkflowSnapshot,
    ) {
        self.apply(ConversationObservation::Workflow(vec![
            crate::observation::workflow_source::WorkflowReadSource::new(std::sync::Arc::new(
                workflows,
            )),
        ]));
    }
    pub(super) fn bind_workflow_interactions(
        workflows: &mut crate::runtime::workflow::read_model::WorkflowSnapshot,
        pending_interactions: &[crate::observation::interaction::ViewInteractionHeader],
    ) {
        for pending in pending_interactions {
            let Some(node) = pending.workflow_node.as_deref() else {
                continue;
            };
            let reason = match pending.kind {
                crate::observation::interaction::ViewInteractionKind::Review => {
                    rustx_transcript::runtime::workflow::read_model::WorkflowWait::Review
                }
                crate::observation::interaction::ViewInteractionKind::Approval => {
                    rustx_transcript::runtime::workflow::read_model::WorkflowWait::Approval
                }
                crate::observation::interaction::ViewInteractionKind::Questionnaire => {
                    rustx_transcript::runtime::workflow::read_model::WorkflowWait::Questionnaire
                }
            };
            if let Some(run) = workflows
                .runs
                .iter_mut()
                .find(|run| run.id == node.block.run)
                && let Some(instance) = run.instances.iter_mut().find(|instance| {
                    instance.block == node.block
                        && instance.node.as_ref() == Some(&node.node)
                        && instance.visit == Some(node.visit)
                })
                && instance.state
                    == (crate::runtime::workflow::read_model::WorkflowState::Waiting { reason })
            {
                instance.interaction = Some(pending.interaction.clone());
            }
        }
    }

    pub(super) fn domain_revision(&self, domain: &str) -> u64 {
        self.domain_revisions.domain_revision(domain)
    }

    pub(super) fn advance_domain_revisions(&mut self, observation: &ConversationObservation) {
        let owners: &[&'static str] = match observation {
            ConversationObservation::JournalSourceReady => &[],
            ConversationObservation::CanonicalCommitted { batch, .. } => {
                if batch.tool_results.is_empty() {
                    &["messages", "transcript", "attempt"]
                } else {
                    &["messages", "transcript", "attempt", "attempt.foreground"]
                }
            }
            #[cfg(test)]
            ConversationObservation::Committed { .. } => &["messages", "transcript", "attempt"],
            ConversationObservation::PublicationOpened { .. } => &["attempt"],
            #[cfg(test)]
            ConversationObservation::Publication { .. } => &["attempt"],
            ConversationObservation::PublicationDiscarded { .. } => &["attempt"],
            ConversationObservation::PendingReceipt(_) => &["inbound"],
            #[cfg(test)]
            ConversationObservation::InboundEnqueued(_)
            | ConversationObservation::InboundDrained(_)
            | ConversationObservation::PendingInboundChanged(_) => &["inbound"],
            ConversationObservation::PendingHead { .. }
            | ConversationObservation::InteractionPending { .. }
            | ConversationObservation::InteractionSettled { .. } => {
                &["pending_interactions", "transcript"]
            }
            #[cfg(test)]
            ConversationObservation::InteractionRemoved { .. } => {
                &["pending_interactions", "transcript"]
            }
            ConversationObservation::GoalChanged(_) => &["goal"],
            ConversationObservation::Background(_) => &["jobs"],
            ConversationObservation::SubagentLifecycle { .. }
            | ConversationObservation::SubagentActivity(_) => &["agents"],
            ConversationObservation::Capability { .. } => &["capabilities"],
            ConversationObservation::Resources { .. } => &[
                "resources",
                "capabilities",
                "model",
                "effective_plugins",
                "model_catalog",
            ],
            ConversationObservation::SessionModelChanged { .. } => &["model"],
            ConversationObservation::Status(_) => &["statuses"],
            #[cfg(test)]
            ConversationObservation::ManualCompactionEvent { .. } => &[],
            ConversationObservation::ToolProgress { .. } => &["attempt"],
            ConversationObservation::AttemptAdmitted { .. } => &["attempt", "attempt.model"],
            #[cfg(test)]
            ConversationObservation::Event {
                event: RuntimeEvent::CompactionChunkAccepted { .. },
                ..
            } => &[],
            #[cfg(test)]
            ConversationObservation::Event { event, .. }
                if event.is_auxiliary_model_request() || event.auxiliary_call_id().is_some() =>
            {
                &["auxiliary"]
            }
            ConversationObservation::JournalFact(witness)
                if witness.event_kind == "workflow_delivery_committed" =>
            {
                &["transcript"]
            }
            ConversationObservation::JournalFact(witness)
                if witness.event_kind == "compaction_chunk_accepted" =>
            {
                &[]
            }
            ConversationObservation::JournalFact(witness)
                if witness.auxiliary_call_id.is_some()
                    || matches!(
                        witness.owner.as_ref(),
                        Some(rustx_session::observation::RequestOwnerKind::Auxiliary)
                    ) =>
            {
                &["auxiliary"]
            }
            _ => &["attempt", "trace"],
        };
        for owner in owners {
            if self.domain_revisions.advance_revision(owner).is_none() {
                self.publication_failed(&ViewError::ProjectionExhausted);
                return;
            }
        }
    }
}

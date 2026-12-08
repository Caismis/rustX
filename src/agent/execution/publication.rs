//! Publication and canonical acceptance of model output: the open release
//! stream of the in-flight request, the compound canonical commits that
//! settle it, and Event Journal emission.

use super::terminal::{CanonicalCommitError, TerminalCommitState};
use super::{AgentExecution, DurableFailureKind};
use crate::durable::TranscriptCursor;
use crate::durable::observation::NativeObservationBatch;
use crate::events::types::{RuntimeEvent, RuntimeEventEnvelope};
use crate::message::types::{AssistantMessageBlock, MessageBlock};
use crate::model::event::ModelEvent;
use crate::publication::{
    PublicationCoalescer, PublicationFrame, PublicationPayload, PublicationStreamStart,
};
use crate::runtime::identity::{EventId, MessageId, PublicationStreamId, TurnId};
use crate::runtime::types::RuntimeError;
use chrono::Utc;

/// The open publication stream of one in-flight model request.
///
/// The stream owns the release plane of exactly one provider request: the
/// bounded coalescer that decides when a frame exists, and the durable facts
/// of whether U has committed. It is deliberately not the assembler: the
/// assembler builds the canonical message, this builds what rustX committed
/// for release.
pub(super) struct OpenPublication {
    pub(super) persist_deadline: Option<u64>,
    /// The frozen identity, pinned to the exact request generation.
    pub(super) start: PublicationStreamStart,
    /// The bounded coalescer of this stream.
    pub(super) coalescer: PublicationCoalescer,
    /// Whether the publication terminal transaction (U) committed.
    terminal_committed: bool,
    pub(super) provider_completion: Option<RuntimeEventEnvelope>,
}

impl AgentExecution<'_> {
    /// Accepts ordinary output atomically with its pending provider completion,
    /// final frames and optional no-tool inbox boundary. Workflow-owned output
    /// retains its already prepared provider/publication facts across that owner.
    pub(super) fn commit_assistant_message(
        &mut self,
        message_id: &MessageId,
        content: Vec<crate::message::types::AssistantContentBlock>,
        start_tools: &[crate::runtime::identity::ToolCallId],
        pre_hooks: Option<&crate::durable::hooks::HookOccurrence>,
        stop_hooks: Option<&crate::durable::hooks::HookOccurrence>,
    ) -> Result<Option<bool>, CanonicalCommitError> {
        let block = MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: message_id.clone(),
            content,
        });
        if self
            .publication
            .as_ref()
            .is_some_and(|publication| publication.provider_completion.is_some())
        {
            return self.commit_model_output(block, start_tools, pre_hooks, stop_hooks);
        }
        if self.workflow_output.is_none() {
            return Err(CanonicalCommitError::Durable(
                crate::durable::ConversationStoreError::PublicationViolation(
                    "ordinary model output requires its atomic completion boundary".into(),
                ),
            ));
        }
        let Some(publication) = self.publication.as_ref() else {
            return Err(CanonicalCommitError::Durable(
                crate::durable::ConversationStoreError::PublicationViolation(format!(
                    "Assistant message {message_id} has no open publication stream"
                )),
            ));
        };
        let stream_id = publication.start.stream_id.clone();
        let prepared = self.conversation.prepare_owned_commit(block)?;
        let event =
            Self::canonical_event(prepared.message()).expect("an Assistant commit has its event");
        let (persisted, receipt) = self
            .store
            .commit_canonical_publication(
                &stream_id,
                prepared.message(),
                self.event_envelope(event),
            )
            .map_err(CanonicalCommitError::Durable)?;
        // The committed Assistant now owns the output.
        self.publication = None;
        self.install_observed_canonical(prepared, &receipt);
        self.record_persisted_event(persisted);
        Ok(None)
    }

    pub(super) fn install_observed_canonical(
        &mut self,
        prepared: crate::conversation::PreparedCanonicalCommit,
        receipt: &crate::durable::TranscriptCommitReceipt,
    ) {
        let id = self.conversation.install_prepared(prepared);
        if let Some(observer) = self.observer {
            let installed = self
                .conversation
                .ledger()
                .get(&id)
                .expect("installed canonical fact");
            observer.observe_committed(&self.request.attempt_id, installed, receipt);
        }
    }

    /// Commits one complete `ToolResult` batch atomically.
    ///
    /// The whole batch prepares (validates) first, then appends to the
    /// durable Message Ledger in **one** transaction, and only then installs
    /// each member in memory. A durable failure of any member appends and
    /// installs none of them, so a partial tool-result group can never become
    /// canonical — the prior review's tool-batch atomicity requirement.
    ///
    /// Returns the durable transcript position the batch settled at: the
    /// highest cursor the atomic append allocated, or `None` when the batch
    /// committed no visible transcript item. That position is the batch's
    /// own, read from its receipts under the commit that allocated them, and
    /// it is the placement fact of any `PostToolBatch` status opportunity
    /// this batch establishes — produced here rather than sampled later from
    /// a moving frontier.
    pub(super) fn commit_tool_result_batch(
        &mut self,
        blocks: Vec<MessageBlock>,
        todos: Option<crate::tools::todo::TodoBatch>,
        hooks: crate::durable::hooks::ToolBatchHooks,
        handover: crate::durable::ToolRoundHandover,
    ) -> Result<Option<TranscriptCursor>, CanonicalCommitError> {
        let prepared = self.conversation.prepare_owned_batch(blocks)?;
        let envelopes = prepared
            .messages()
            .iter()
            .map(|block| {
                Self::canonical_event(block)
                    .map(|event| self.event_envelope(event))
                    .ok_or_else(|| {
                        CanonicalCommitError::Durable(
                            crate::durable::ConversationStoreError::InvalidReference(
                                "a ToolResult batch contains a non-tool message".to_owned(),
                            ),
                        )
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (persisted_events, receipts) = self
            .store
            .commit_tool_result_batch(prepared.messages(), &envelopes, hooks, Some(handover))
            .map_err(CanonicalCommitError::Durable)?;
        let mut batch_anchor: Option<TranscriptCursor> = None;
        let mut todo_messages = Vec::new();
        for (commit, receipt) in prepared.into_commits().zip(receipts) {
            if todos.is_some() {
                todo_messages.push(commit.message_id().clone());
            }
            self.install_observed_canonical(commit, &receipt);
            batch_anchor = batch_anchor.max(receipt.transcript_cursor);
        }
        for event in persisted_events {
            self.record_persisted_event(event);
        }
        if let Some(todos) = todos {
            todos.settle(todo_messages.iter().map(|id| {
                self.conversation
                    .ledger()
                    .get(id)
                    .expect("committed tool result")
            }));
        }
        Ok(batch_anchor)
    }

    /// Starts the in-memory publication owner for one model request.
    ///
    /// The stream is pinned to the exact request generation that started it:
    /// attempt, turn, request, and provisional message identity are frozen
    /// here, so a resource, Skill, or Tool configuration edit that lands
    /// during streaming can never re-associate this stream with a newer
    /// generation. The first durable frame or settlement admits this exact
    /// generation in its own transaction; opening alone writes nothing.
    pub(super) fn open_publication(&mut self, message_id: &MessageId) {
        let Some(request_id) = self.last_request_id.clone() else {
            self.record_publication_failure(
                "a publication stream cannot open without a started request",
            );
            return;
        };
        let start = PublicationStreamStart {
            stream_id: PublicationStreamId::for_request(&self.request.attempt_id, message_id),
            attempt_id: self.request.attempt_id.clone(),
            turn_id: TurnId::new(self.turn.to_string()),
            request_id,
            message_id: message_id.clone(),
        };
        let coalescer = PublicationCoalescer::new(
            start.stream_id.clone(),
            message_id.clone(),
            self.publication_policy,
            std::sync::Arc::clone(&self.monotonic_clock),
        );
        if let Some(observer) = self.observer {
            observer.observe_publication_opened(&self.request.attempt_id, &start);
        }
        self.publication = Some(OpenPublication {
            start,
            coalescer,
            persist_deadline: None,
            terminal_committed: false,
            provider_completion: None,
        });
    }

    /// The publication payload of one non-terminal model event, when the
    /// event carries user-facing semantic output.
    ///
    /// Usage and provider continuation state are request bookkeeping, not
    /// released output, so they produce no publication frame.
    fn publication_payload(event: ModelEvent) -> Option<PublicationPayload> {
        match event {
            ModelEvent::TextDelta { block_index, text } => Some(PublicationPayload::TextSuffix {
                block_index,
                suffix: text,
            }),
            ModelEvent::ReasoningDelta { block_index, text } => {
                Some(PublicationPayload::ReasoningSuffix {
                    block_index,
                    suffix: text,
                })
            }
            ModelEvent::RefusalDelta { block_index, text } => {
                Some(PublicationPayload::RefusalSuffix {
                    block_index,
                    suffix: text,
                })
            }
            ModelEvent::ToolCallStarted { block_index, call } => {
                Some(PublicationPayload::ProposedToolCallStarted { block_index, call })
            }
            ModelEvent::ToolCallArgumentsDelta {
                block_index,
                call_id,
                arguments_delta,
            } => Some(PublicationPayload::ProposedToolCallArgumentsSuffix {
                block_index,
                call_id,
                suffix: arguments_delta,
            }),
            ModelEvent::ToolCallCompleted { block_index, call } => {
                Some(PublicationPayload::ProposedToolCallCompleted { block_index, call })
            }
            ModelEvent::Started
            | ModelEvent::UsageUpdate { .. }
            | ModelEvent::ContinuationState { .. }
            | ModelEvent::Completed { .. }
            | ModelEvent::Failed { .. } => None,
        }
    }

    /// Buffers one non-terminal model event into the publication coalescer
    /// and performs the bounded flush the policy requires.
    pub(super) fn publish_model_event(&mut self, event: ModelEvent) {
        let Some(payload) = Self::publication_payload(event) else {
            return;
        };
        let Some(publication) = self.publication.as_mut() else {
            self.record_publication_failure(
                "a model delta arrived with no open publication stream",
            );
            return;
        };
        let must_flush = publication.coalescer.push(payload);
        if must_flush || publication.coalescer.latency_elapsed() {
            self.flush_publication();
        }
    }

    /// Release live frames from memory and checkpoint the held prefix when due.
    pub(super) fn flush_publication(&mut self) {
        const PERSIST_WITHIN_MILLIS: u64 = 1_000;
        let Some(publication) = self.publication.as_mut() else {
            return;
        };
        let now = self.monotonic_clock.now_millis();
        let frames = publication.coalescer.take_frames();
        let receipts = if frames.is_empty() {
            Vec::new()
        } else {
            match self
                .store
                .hold_publication_frames(&publication.start, &frames)
            {
                Ok((receipts, began)) => {
                    if began {
                        publication.persist_deadline =
                            Some(now.saturating_add(PERSIST_WITHIN_MILLIS));
                    }
                    receipts
                }
                Err(error) => {
                    self.record_publication_failure(&format!("live publication failed: {error}"));
                    return;
                }
            }
        };
        if publication
            .persist_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            if let Err(error) = self.store.persist_held_publication(&publication.start) {
                self.record_publication_failure(&format!(
                    "held publication checkpoint failed: {error}"
                ));
                return;
            }
            publication.persist_deadline = None;
        }
        self.release_publication(&frames, &receipts);
    }

    /// Prepares Workflow or rejected output: commits pending P, then U, and
    /// releases its final buffered payload. Ordinary accepted output uses
    /// the atomic model settlement and publishes its canonical receipt.
    ///
    /// The native U transition requires durable P. When no
    /// visible payload remains, a terminal-only frame still commits and no
    /// visible text is delayed.
    pub(super) fn commit_publication_terminal(&mut self) -> Result<(), RuntimeError> {
        if let Some(completion) = self
            .publication
            .as_mut()
            .and_then(|publication| publication.provider_completion.take())
        {
            match self.store.append_event(completion) {
                Ok(persisted) => self.record_persisted_event(persisted),
                Err(error) => {
                    let message = format!("provider completion could not be committed: {error}");
                    self.durable_failure_kind = Some(DurableFailureKind::EventJournal);
                    self.durable_failure = Some(message.clone());
                    return Err(RuntimeError::DurableStore { message });
                }
            }
        }
        let Some(publication) = self.publication.as_mut() else {
            return Ok(());
        };
        if publication.terminal_committed {
            return Ok(());
        }
        let start = publication.start.clone();
        let frames = publication.coalescer.take_terminal_frames();
        let receipts = match self.store.commit_publication_terminal(&start, &frames) {
            Ok(receipts) => receipts,
            Err(error) => {
                let message =
                    format!("the publication terminal could not be committed durably: {error}");
                self.record_publication_failure(&message);
                return Err(RuntimeError::DurableStore { message });
            }
        };
        if let Some(publication) = self.publication.as_mut() {
            publication.terminal_committed = true;
        }
        self.release_publication(&frames, &receipts);
        Ok(())
    }

    /// Releases indexed frames and their readable receipts to live observers.
    fn release_publication(
        &self,
        frames: &[PublicationFrame],
        receipts: &[crate::publication::PublicationFrameReceipt],
    ) {
        let Some(observer) = self.observer else {
            return;
        };
        assert_eq!(
            frames.len(),
            receipts.len(),
            "one native receipt per staged Frame"
        );
        for (frame, receipt) in frames.iter().zip(receipts) {
            observer.observe_publication(&self.request.attempt_id, frame, receipt);
        }
    }

    /// Moves buffered output into the live document without publishing it or committing separately.
    pub(super) fn hold_interrupted_output(&mut self) {
        if let Some(publication) = self.publication.as_mut() {
            let frames = publication.coalescer.take_frames();
            if !frames.is_empty()
                && let Err(error) = self
                    .store
                    .hold_publication_frames(&publication.start, &frames)
            {
                self.record_publication_failure(&format!("live publication failed: {error}"));
            }
        }
    }

    pub(super) fn abort_publication(&mut self) -> Result<(), RuntimeError> {
        self.settle_interrupted_output(None)
    }

    /// Converts the live prefix after a generation ends without acceptance.
    pub(super) fn settle_interrupted_output(
        &mut self,
        failure: Option<RuntimeEventEnvelope>,
    ) -> Result<(), RuntimeError> {
        if self.durable_failure.is_none()
            && self
                .publication
                .as_ref()
                .is_some_and(|publication| publication.provider_completion.is_some())
        {
            self.commit_publication_terminal()?;
        }
        let Some(publication) = self.publication.as_ref() else {
            if let Some(failure) = failure {
                self.emit_envelope(failure);
            }
            return Ok(());
        };
        let start = publication.start.clone();
        let timestamp = failure
            .as_ref()
            .map_or_else(Utc::now, |event| event.timestamp);
        let (aborted, failed_request) = match self
            .store
            .settle_interrupted_publication(&start, timestamp, failure)
        {
            Ok(settlement) => settlement,
            Err(error) => {
                let message = format!("could not settle interrupted Assistant output: {error}");
                self.record_publication_failure(&message);
                self.publication_settlement_failed = true;
                self.logical_step.terminal_commit_state = TerminalCommitState::Blocked;
                return Err(RuntimeError::DurableStore { message });
            }
        };
        self.publication.take();
        if let Some(event) = failed_request {
            self.record_persisted_event(event);
        }
        // Publish the canonical replacement before retiring its provisional stream.
        // Readers may observe the callbacks independently.
        let committed = aborted.map(|aborted| {
            let prepared = self
                .conversation
                .prepare_owned_commit(aborted.message)
                .expect("the durable aborted Assistant owns a new message identity");
            self.install_observed_canonical(prepared, &aborted.receipt);
            aborted.event
        });
        if let Some(observer) = self.observer {
            observer.observe_publication_discarded(&start);
        }
        if let Some(event) = committed {
            self.record_persisted_event(event);
        }
        Ok(())
    }

    /// Records a publication-plane durability failure exactly once.
    ///
    /// A publication failure is a durable-authority failure like any other:
    /// the attempt must not report a healthy durability state afterwards.
    fn record_publication_failure(&mut self, message: &str) {
        if self.durable_failure.is_none() {
            self.durable_failure_kind = Some(DurableFailureKind::Publication);
            self.durable_failure = Some(message.to_owned());
        }
    }

    pub(super) fn canonical_event(block: &MessageBlock) -> Option<RuntimeEvent> {
        match block {
            MessageBlock::Assistant(message) => Some(RuntimeEvent::AssistantMessageCommitted {
                aborted: message.aborted,
                message_id: message.id.clone(),
            }),
            MessageBlock::Tool(message) => Some(RuntimeEvent::ToolMessageCommitted {
                message_id: message.id.clone(),
                tool_call_id: message.tool_call_id.clone(),
            }),
            MessageBlock::User(_) => None,
        }
    }

    pub(super) fn event_envelope(&self, event: RuntimeEvent) -> RuntimeEventEnvelope {
        // Attempt lifecycle facts are attempt-level facts, not events in the
        // model turn that just completed. Keeping their turn identity empty
        // lets the durable Journal enforce turn terminality without treating
        // the enclosing attempt lifecycle as a contradictory turn fact.
        let turn_id = if matches!(
            &event,
            RuntimeEvent::AttemptStarted { .. }
                | RuntimeEvent::AttemptCompleted { .. }
                | RuntimeEvent::AttemptCancelled { .. }
                | RuntimeEvent::AttemptTimedOut { .. }
                | RuntimeEvent::AttemptLimitExceeded { .. }
                | RuntimeEvent::AttemptFailed { .. }
        ) {
            None
        } else {
            Some(TurnId::new(self.turn.to_string()))
        };
        RuntimeEventEnvelope {
            tool_occurrence: None,
            observation: None,
            event_id: EventId::new(""),
            sequence: 0,
            conversation_id: self.request.conversation_id.clone(),
            attempt_id: Some(self.request.attempt_id.clone()),
            turn_id,
            timestamp: Utc::now(),
            event,
        }
    }

    pub(super) fn record_persisted_event(&self, envelope: RuntimeEventEnvelope) {
        let event = envelope.event;
        if let Some(observer) = self.observer {
            observer.observe_event(
                &self.request.attempt_id,
                &event,
                envelope.sequence,
                envelope.tool_occurrence.as_ref(),
                envelope
                    .observation
                    .as_ref()
                    .and_then(|ephemeral| ephemeral.get::<NativeObservationBatch>()),
            );
        }
    }

    pub(super) fn emit_envelope(&mut self, envelope: RuntimeEventEnvelope) {
        if let Err(error) = self.append_shared(envelope) {
            self.record_event_failure(&error);
        }
    }

    pub(super) fn emit(&mut self, event: RuntimeEvent) {
        self.emit_envelope(self.event_envelope(event));
    }

    /// Persists and observes one runtime fact while outstanding `&self` tool
    /// futures may already be borrowed (parallel authorize-and-start).
    ///
    /// On journal failure this returns the message and does not record
    /// [`Self::durable_failure`]: the caller must surface
    /// [`CanonicalCommitError`] so the attempt terminal records durability.
    /// The envelope is built here, so permission events do not carry projection
    /// observation facts; callers that already have those facts use
    /// [`Self::emit_envelope`].
    pub(super) fn emit_shared(&self, event: RuntimeEvent) -> Result<(), String> {
        self.append_shared(self.event_envelope(event))
            .map_err(|error| {
                format!("runtime event could not be persisted before publication: {error}")
            })
    }

    fn append_shared(
        &self,
        envelope: RuntimeEventEnvelope,
    ) -> Result<(), crate::durable::ConversationStoreError> {
        debug_assert!(
            !self.terminal_emitted,
            "no runtime events may follow the terminal event"
        );
        if self.durable_failure.is_some() {
            return Ok(());
        }
        match self.store.append_event(envelope) {
            Ok(envelope) => {
                self.record_persisted_event(envelope);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests;

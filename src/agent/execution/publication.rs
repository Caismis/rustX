use super::terminal::{CanonicalCommitError, TerminalCommitState};
use super::{AgentExecution, DurableFailureKind};
use crate::runtime::identity::{EventId, MessageId, PublicationStreamId, TurnId};
use chrono::Utc;
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_host::coalescer::PublicationCoalescer;
use rustx_model::event::ModelEvent;
use rustx_session::stream::{PublicationPayload, PublicationStreamStart};
use rustx_transcript::durable::canonical::TranscriptCursor;
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::runtime::types::RuntimeError;

pub(super) struct OpenPublication {
    pub(super) persist_deadline: Option<u64>,
    pub(super) start: PublicationStreamStart,
    pub(super) coalescer: PublicationCoalescer,
    pub(super) provider_completion: Option<RuntimeEventEnvelope>,
}

impl AgentExecution<'_> {
    pub(super) fn install_observed_canonical(
        &mut self,
        prepared: rustx_session::working_set::PreparedCanonicalCommit,
        receipt: &rustx_session::TranscriptCommitReceipt,
    ) {
        #[cfg(test)]
        let id = prepared.message_id().clone();
        self.conversation.install_prepared(prepared);
        #[cfg(not(test))]
        let _ = receipt;
        #[cfg(test)]
        if let Some(observer) = self.delivery.capture {
            let installed = self
                .conversation
                .get(&id)
                .expect("installed canonical fact");
            observer.observe_committed(&self.request.attempt_id, installed, receipt);
        }
    }

    pub(super) fn publish_tools(
        &mut self,
        round: rustx_session::ToolRound,
        todos: Option<crate::tools::todo::TodoBatch>,
        hooks: rustx_session::hooks::ToolBatchHooks,
    ) -> Result<Option<TranscriptCursor>, CanonicalCommitError> {
        let blocks = round
            .outputs
            .iter()
            .map(|output| MessageBlock::Tool(output.message.clone()))
            .collect();
        let prepared = self.conversation.prepare_owned_batch(blocks)?;
        let (persisted_events, receipts) = self
            .store
            .settle_tools(round, hooks)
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
            self.record_persisted_event(&event);
        }
        if let Some(todos) = todos {
            todos.settle(
                todo_messages
                    .iter()
                    .map(|id| self.conversation.get(id).expect("committed tool result")),
            );
        }
        Ok(batch_anchor)
    }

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
        if let Some(live) = self.delivery.live {
            live.observe_publication_opened(&self.request.attempt_id, &start);
        }
        #[cfg(test)]
        if let Some(capture) = self.delivery.capture {
            capture.observe_publication_opened(&self.request.attempt_id, &start);
        }
        self.publication = Some(OpenPublication {
            start,
            coalescer,
            persist_deadline: None,
            provider_completion: None,
        });
    }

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

    pub(super) fn flush_publication(&mut self) {
        const PERSIST_WITHIN_MILLIS: u64 = 1_000;
        let Some(publication) = self.publication.as_mut() else {
            return;
        };
        let now = self.monotonic_clock.now_millis();
        let frames = publication.coalescer.take_frames();
        let count = frames.len() as u64;
        let output = if frames.is_empty() {
            None
        } else {
            match self
                .store
                .hold_publication_frames(&publication.start, frames)
            {
                Ok((output, began)) => {
                    if began {
                        publication.persist_deadline =
                            Some(now.saturating_add(PERSIST_WITHIN_MILLIS));
                    }
                    Some(output)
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
        if let Some(output) = output {
            self.release_publication(count, &output);
        }
    }

    pub(super) fn finish_unaccepted_request(&mut self) -> Result<(), RuntimeError> {
        if let Some(completion) = self
            .publication
            .as_mut()
            .and_then(|publication| publication.provider_completion.take())
        {
            match self.store.settle_request(completion) {
                Ok(persisted) => self.record_persisted_event(&persisted),
                Err(error) => {
                    let message = format!("provider completion could not be committed: {error}");
                    self.durable_failure_kind = Some(DurableFailureKind::EventJournal);
                    self.durable_failure = Some(message.clone());
                    return Err(RuntimeError::DurableStore { message });
                }
            }
        }
        self.release_unaccepted_frames()
    }

    fn release_unaccepted_frames(&mut self) -> Result<(), RuntimeError> {
        let Some(publication) = self.publication.as_mut() else {
            return Ok(());
        };
        let frames = publication.coalescer.take_terminal_frames();
        let count = frames.len() as u64;
        let (output, _) = self
            .store
            .hold_publication_frames(&publication.start, frames)
            .map_err(|e| RuntimeError::DurableStore {
                message: e.to_string(),
            })?;
        self.release_publication(count, &output);
        Ok(())
    }

    fn release_publication(&self, count: u64, output: &rustx_session::stream::ReleasedOutput) {
        for sequence in output.revision() - count..output.revision() {
            let frame = output.frame(sequence).expect("released publication frame");
            if let Some(live) = self.delivery.live {
                live.observe_publication(&self.request.attempt_id, frame, output);
            }
            #[cfg(test)]
            if let Some(capture) = self.delivery.capture {
                capture.observe_publication(&self.request.attempt_id, frame, output);
            }
        }
    }

    pub(super) fn hold_interrupted_output(&mut self) {
        if let Some(publication) = self.publication.as_mut() {
            let frames = publication.coalescer.take_frames();
            if !frames.is_empty()
                && let Err(error) = self
                    .store
                    .hold_publication_frames(&publication.start, frames)
            {
                self.record_publication_failure(&format!("live publication failed: {error}"));
            }
        }
    }

    pub(super) fn abort_publication(&mut self) -> Result<(), RuntimeError> {
        self.settle_interrupted_output(None)
    }

    pub(super) fn settle_interrupted_output(
        &mut self,
        failure: Option<rustx_session::stream::FailedRequest>,
    ) -> Result<(), RuntimeError> {
        if self.durable_failure.is_none()
            && self
                .publication
                .as_ref()
                .is_some_and(|publication| publication.provider_completion.is_some())
        {
            self.finish_unaccepted_request()?;
        }
        let start = self
            .publication
            .as_ref()
            .map(|publication| publication.start.clone());
        if start.is_none() && failure.is_none() {
            return Ok(());
        }
        let timestamp = failure
            .as_ref()
            .map_or_else(Utc::now, |failed| failed.failure.timestamp);
        let (aborted, failed_request) =
            match self
                .store
                .settle_interrupted_publication(start.as_ref(), timestamp, failure)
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
        if let Some(failed) = &failed_request {
            self.record_persisted_event(&failed.failure);
        }
        if let Some(aborted) = aborted {
            let prepared = self
                .conversation
                .prepare_owned_commit(aborted.message)
                .expect("the durable aborted Assistant owns a new message identity");
            self.install_observed_canonical(prepared, &aborted.receipt);
            self.record_persisted_event(&aborted.event);
        } else if let Some(start) = start {
            self.discard_output(&start);
        }
        if let Some(retry) = failed_request.and_then(|request| request.retry) {
            self.record_persisted_event(&retry);
        }
        Ok(())
    }

    pub(super) fn correct_workflow_output(&mut self) -> Result<(), super::terminal::Terminal> {
        use super::terminal::Terminal;
        use rustx_events::types::AttemptFailure;
        self.release_unaccepted_frames()
            .map_err(|error| Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            })?;
        let publication = self.publication.as_mut().expect("workflow output");
        let completion = publication
            .provider_completion
            .take()
            .expect("plain workflow answer");
        let (provider, turn) = self
            .store
            .correct_workflow_output(&publication.start, completion)
            .map_err(|error| self.durable_failure_terminal("commit workflow correction", &error))?;
        self.record_persisted_event(&provider);
        let Some(turn) = turn else {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime {
                    error: RuntimeError::MissingWorkflowOutput,
                },
            });
        };
        self.record_persisted_event(&turn);
        self.discard_output(&self.publication.as_ref().expect("workflow output").start);
        self.publication = None;
        Ok(())
    }

    pub(super) fn finish_workflow_turn(&mut self) {
        if self.durable_failure.is_some() {
            return;
        }
        let publication = self
            .publication
            .as_ref()
            .expect("workflow turn owns its output");
        match self.store.finish_workflow_turn(&publication.start) {
            Ok(committed) => {
                let publication = self.publication.take().expect("completed workflow output");
                self.record_persisted_event(&committed);
                self.discard_output(&publication.start);
            }
            Err(error) => self.record_event_failure(&error),
        }
    }

    fn discard_output(&self, start: &PublicationStreamStart) {
        if let Some(live) = self.delivery.live {
            live.observe_publication_discarded(start);
        }
        #[cfg(test)]
        if let Some(capture) = self.delivery.capture {
            capture.observe_publication_discarded(start);
        }
    }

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

    pub(super) fn record_persisted_event(&self, envelope: &RuntimeEventEnvelope) {
        self.delivery
            .committed_event(&self.request.attempt_id, envelope);
    }

    pub(super) fn record_step(
        &mut self,
        receipt: Result<RuntimeEventEnvelope, rustx_session::StoreError>,
    ) {
        match receipt {
            Ok(committed) => self.record_persisted_event(&committed),
            Err(error) => self.record_event_failure(&error),
        }
    }

    pub(super) fn advance_turn(&mut self, step: rustx_session::TurnStep) {
        if self.durable_failure.is_none() {
            self.record_step(
                self.store
                    .advance_turn(&self.request.attempt_id, self.turn, step),
            );
        }
    }

    pub(super) fn start_tool_effect(&self, step: rustx_session::TurnStep) -> Result<(), String> {
        if let Some(error) = &self.durable_failure {
            return Err(error.clone());
        }
        let committed = self
            .store
            .advance_turn(&self.request.attempt_id, self.turn, step)
            .map_err(|error| {
                format!("runtime event could not be persisted before publication: {error}")
            })?;
        self.record_persisted_event(&committed);
        Ok(())
    }
}

#[cfg(test)]
mod tests;

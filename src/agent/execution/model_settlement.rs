use super::terminal::CanonicalCommitError;
use super::{AgentExecution, MessageBlock, RuntimeEvent};
use crate::durable::{ConversationStoreError, ModelTurnBoundary, ModelTurnSettlement};

impl AgentExecution<'_> {
    #[allow(clippy::too_many_lines)]
    pub(super) fn commit_model_output(
        &mut self,
        block: MessageBlock,
        start_tools: &[crate::runtime::identity::ToolCallId],
        pre_tool_hooks: Option<&crate::durable::hooks::HookOccurrence>,
        stop_hooks: Option<&crate::durable::hooks::HookOccurrence>,
    ) -> Result<Option<bool>, CanonicalCommitError> {
        let prepared = self.conversation.prepare_owned_commit(block)?;
        let block = prepared.message();
        let publication = self
            .publication
            .as_ref()
            .expect("model completion owns its stream");
        let start = publication.start.clone();
        let completion = publication
            .provider_completion
            .clone()
            .expect("pending provider completion");
        let RuntimeEvent::ModelRequestCompleted { finish_reason, .. } = &completion.event else {
            unreachable!("pending model completion")
        };
        let finish_reason = finish_reason.clone();
        let has_tools = matches!(block, MessageBlock::Assistant(message) if message.content.iter().any(|part| matches!(part, crate::message::types::AssistantContentBlock::ToolCall(_))));
        let canonical = self.event_envelope(Self::canonical_event(block).expect("Assistant event"));
        let mailbox = self.tool_runtime.mailbox();
        let steering = (!has_tools).then(|| mailbox.steering.clone());
        let mut gate = steering
            .as_ref()
            .map(|gate| gate.lock().expect("steering admission"));
        let publication_lease = (!has_tools).then(|| mailbox.pending_publication());
        let mut staged = None;
        let committed = (|| {
            let boundary = if has_tools {
                None
            } else {
                let batch = mailbox.select_steering_batch().map_err(|error| {
                    CanonicalCommitError::Durable(ConversationStoreError::Storage(
                        error.to_string(),
                    ))
                })?;
                let batch = batch.filter(|batch| {
                    batch.items().iter().any(|item| {
                        item.message().kind == crate::message::types::InboundKind::Message
                            && (stop_hooks.is_none()
                                || item.message().source == crate::message::UserSource::Human)
                    })
                });
                if let Some(batch) = &batch {
                    for item in batch.items() {
                        self.conversation
                            .prepare_commit(&crate::durable::canonical_block(item.message()))?;
                    }
                }
                Some(ModelTurnBoundary {
                    pending: batch.map(|batch| {
                        if batch.requires_request_commit() {
                            staged = Some(batch);
                            crate::durable::BoundaryInput::StageForRequest
                        } else {
                            crate::durable::BoundaryInput::Adopt(batch.watermark())
                        }
                    }),
                    turn_completed: self.event_envelope(RuntimeEvent::TurnCompleted),
                    attempt_completed: self.event_envelope(RuntimeEvent::AttemptCompleted {
                        attempt_id: self.request.attempt_id.clone(),
                        finish_reason,
                    }),
                })
            };
            let frames = self
                .publication
                .as_mut()
                .expect("model publication")
                .coalescer
                .take_terminal_frames();
            self.store
                .settle_model_turn(ModelTurnSettlement {
                    start_tools,
                    pre_tool_hooks,
                    stop_hooks,
                    start: &start,
                    provider: completion,
                    frames: &frames,
                    assistant: prepared.message(),
                    canonical,
                    boundary,
                })
                .map_err(CanonicalCommitError::Durable)
        })();
        if let Some(gate) = &mut gate
            && gate.target.active() == Some(&self.request.attempt_id)
        {
            match &committed {
                Err(_) => gate.target = crate::runtime::inbound::SteeringTarget::Closed,
                Ok(result)
                    if result
                        .boundary
                        .as_ref()
                        .is_some_and(|boundary| boundary.attempt_completed.is_some()) =>
                {
                    gate.target = crate::runtime::inbound::SteeringTarget::Completed;
                }
                Ok(_) => {}
            }
        }
        let committed = committed?;
        self.record_persisted_event(committed.provider);
        self.install_observed_canonical(prepared, &committed.canonical_receipt);
        self.record_persisted_event(committed.canonical);
        for event in committed.tool_intent {
            self.record_persisted_event(event);
        }
        self.publication = None;
        let Some(boundary) = committed.boundary else {
            return Ok(None);
        };
        self.record_persisted_event(boundary.turn_completed);
        if let Some(staged) = staged {
            self.stage_step(staged);
        }
        if let Some(adopted) = boundary.adopted {
            let adopted = publication_lease
                .as_ref()
                .expect("no-tool mailbox lease")
                .publish_adoption(adopted);
            assert!(self.install_adopted_boundary(adopted));
            Ok(Some(true))
        } else if let Some(terminal) = boundary.attempt_completed {
            self.precommitted_terminal = Some(terminal.event.clone());
            debug_assert!(!self.terminal_emitted);
            self.terminal_emitted = true;
            self.record_persisted_event(terminal);
            Ok(Some(false))
        } else {
            Ok(Some(true))
        }
    }
}

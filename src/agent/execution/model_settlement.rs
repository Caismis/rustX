use super::step::{Next, ToolPlan};
use super::terminal::CanonicalCommitError;
use super::{AgentExecution, MessageBlock};
use rustx_host::agent::{Batch, Step, Turn};
use rustx_session::{ModelTurnSettlement, TextOutcome, TurnOutcome};

impl AgentExecution<'_> {
    pub(super) fn commit_model_output(
        &mut self,
        block: MessageBlock,
        mut tools: ToolPlan,
        stop_hooks: Option<&rustx_session::hooks::HookOccurrence>,
    ) -> Result<Option<Next>, CanonicalCommitError> {
        let start_tools = self.admit_auto_tools(&mut tools.slots, &tools.hooks);
        let has_tools = !tools.slots.is_empty();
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
        let canonical = self.event_envelope(Self::canonical_event(block).expect("Assistant event"));
        let mailbox = self.tool_runtime.mailbox();
        let steering = (!has_tools).then(|| mailbox.steering.clone());
        let mut gate = steering
            .as_ref()
            .map(|gate| gate.lock().expect("steering admission"));
        let publication_lease = (!has_tools).then(|| mailbox.pending_publication());
        let frames = self
            .publication
            .as_mut()
            .expect("model publication")
            .coalescer
            .take_terminal_frames();
        let committed = self
            .store
            .settle_model_turn(ModelTurnSettlement {
                start_tools: &start_tools,
                batch: rustx_session::work::BatchPolicy {
                    pre: tools.hooks.pre.as_ref(),
                    post: tools.hooks.post.as_ref(),
                    malformed_batches: self.malformed_tool_batches,
                },
                stop_hooks,
                start: &start,
                provider: completion,
                frames: &frames,
                assistant: prepared.message(),
                canonical,
            })
            .map_err(CanonicalCommitError::Durable);
        if let Some(gate) = &mut gate
            && gate.target.active() == Some(&self.request.attempt_id)
        {
            match &committed {
                Err(_) => gate.target = crate::runtime::inbound::SteeringTarget::Closed,
                Ok(result) if matches!(&result.outcome, TurnOutcome::Text(boundary) if matches!(boundary.next, TextOutcome::Complete(_))) =>
                {
                    gate.target = crate::runtime::inbound::SteeringTarget::Completed;
                }
                Ok(_) => {}
            }
        }
        let committed = committed?;
        self.record_persisted_event(&committed.provider);
        self.install_observed_canonical(prepared, &committed.canonical_receipt);
        self.record_persisted_event(&committed.canonical);
        self.publication = None;
        let boundary = match committed.outcome {
            TurnOutcome::Tools { order, intents } => {
                for event in intents {
                    self.record_persisted_event(&event);
                }
                return Ok(Some(Step::Tools(Batch::Prepared(tools, order))));
            }
            TurnOutcome::Text(boundary) => boundary,
        };
        self.record_persisted_event(&boundary.turn_completed);
        match boundary.next {
            TextOutcome::Complete(terminal) => {
                self.precommitted_terminal = Some(terminal.event.clone());
                debug_assert!(!self.terminal_emitted);
                self.terminal_emitted = true;
                self.record_persisted_event(&terminal);
                Ok(None)
            }
            TextOutcome::Stop(stop) => {
                self.stop_boundary = Some(stop);
                Ok(Some(Step::Stop { reclaim: false }))
            }
            TextOutcome::Adopted(adopted) => {
                let batch = publication_lease
                    .as_ref()
                    .expect("no-tool mailbox lease")
                    .publish_adoption(*adopted);
                assert!(self.install_adopted_boundary(batch));
                Ok(Some(Step::Prepare(Turn::Advance)))
            }
            TextOutcome::Staged(staged) => {
                self.stage_step(staged);
                Ok(Some(Step::Prepare(Turn::Advance)))
            }
        }
    }
}

use super::shared_snapshot;
use super::{
    Arc, AttemptId, ForegroundSettlement, ForegroundToolState, LiveProjection, MessageId,
    ToolCallId, ToolExecutionResult, arguments_of, canonical_locator_position,
    foreground_slot_for_event,
};

impl LiveProjection {
    pub(super) fn fold_canonical_batch(
        &mut self,
        attempt_id: Option<&AttemptId>,
        batch: &rustx_session::CanonicalObservationBatch,
    ) -> bool {
        self.native_canonical_highwater = self
            .native_canonical_highwater
            .max(batch.read_cut.ledger_through);
        if batch.last_position <= self.canonical_observed_through {
            return false;
        }
        self.message_gap |= batch.head.is_empty()
            || batch.first_position > self.canonical_observed_through.saturating_add(1);
        let mut changed = false;
        for header in &batch.head {
            self.install_canonical_tool_proposals(attempt_id, header, &mut changed);
            self.rebind_canonical_foreground(header, &mut changed);
        }
        self.canonical_observed_through = batch.read_cut.ledger_through;
        self.source_state.source_layout_failure = batch.source_unavailable;
        self.source_state.source_unavailable = self.source_state.source_layout_failure;
        if batch.source_unavailable {
            self.mark_observation_unavailable("native canonical display source unavailable".into());
        }
        self.record_native_cut(batch.read_cut.clone());
        for header in &batch.head {
            changed |= self.fold_canonical_header(header.clone());
        }
        for tool in &batch.tool_results {
            self.install_tool_result(tool);
        }
        if let Some(todos) = &batch.todos
            && self.snapshot.todos.is_some()
        {
            self.install_todo_head(todos);
            changed = true;
        }
        changed
    }
    pub(super) fn install_canonical_descriptor(
        &mut self,
        descriptor: Arc<crate::observation::transcript::ViewMessageDescriptor>,
    ) -> Option<MessageId> {
        let head = &mut self.snapshot.message_descriptors;
        if let Some(index) = head
            .iter()
            .position(|row| row.locator == descriptor.locator)
        {
            head.set(index, descriptor);
        } else {
            let position = canonical_locator_position(&descriptor.locator);
            let index = head
                .iter()
                .position(|row| canonical_locator_position(&row.locator) > position)
                .unwrap_or(head.len());
            head.insert(index, descriptor);
        }
        let evicted = if self.snapshot.message_descriptors.len()
            > super::super::checkpoint::CHECKPOINT_NATIVE_HEAD_ITEMS
        {
            self.snapshot.message_descriptors.remove(0).identity.clone()
        } else {
            None
        };
        if let Some(identity) = &evicted {
            self.snapshot
                .messages
                .retain(|message| message.id() != identity);
        }
        evicted
    }

    fn fold_canonical_header(&mut self, header: rustx_session::observation::MessageHeader) -> bool {
        let Some(descriptor) =
            crate::observation::transcript::ViewMessageDescriptor::from_header(&header)
        else {
            return false;
        };
        self.install_canonical_descriptor(Arc::new(descriptor));
        if let Some(message) = header.display {
            self.snapshot.messages.push(message);
        }
        true
    }
    pub(super) fn rebind_canonical_foreground(
        &mut self,
        header: &rustx_session::observation::MessageHeader,
        changed: &mut bool,
    ) {
        if header.role == "assistant" {
            if let Some(locator) = header.locator.clone() {
                self.canonical_foreground =
                    Some(crate::observation::cut::CanonicalForegroundReadCut {
                        locator: locator.clone(),
                        total: header.tool_call_count,
                    });
            }
            if let Some(attempt) = self.snapshot.attempt.as_mut() {
                for slot in &mut attempt.foreground {
                    let same_message = header.locator.as_ref() == Some(&slot.occurrence.locator)
                        || header
                            .identity
                            .as_ref()
                            .is_some_and(|identity| slot.message_id.as_ref() == Some(identity));
                    if !same_message {
                        continue;
                    }
                    let Some(locator) = header.locator.clone() else {
                        continue;
                    };
                    if slot.occurrence.locator == locator {
                        continue;
                    }
                    slot.occurrence.locator.clone_from(&locator);
                    slot.metadata_ref = header
                        .content
                        .iter()
                        .find_map(|binding| match &binding.content_ref.source {
                            rustx_observation::content::ContentSource::CanonicalMessageBlock {
                                component: rustx_observation::content::CanonicalContentComponent::BlockMetadata,
                                block_index,
                                ..
                            } if *block_index == slot.block_index => {
                                Some(binding.content_ref.as_ref().clone())
                            }
                            _ => None,
                        })
                        .or_else(|| {
                            self.content_metadata
                                .get(&(
                                    "cb",
                                    locator.key().into_owned(),
                                    slot.block_index.get(),
                                    rustx_observation::content::ContentRepresentation::CanonicalJsonV1.key(),
                                ))
                                .map(Arc::as_ref)
                                .cloned()
                        });
                    *changed = true;
                }
                if attempt
                    .in_flight
                    .as_ref()
                    .is_some_and(|flight| header.identity.as_ref() == Some(&flight.message_id))
                {
                    attempt.in_flight = shared_snapshot::CowDomain::default();
                    self.publication_start = None;
                    *changed = true;
                    self.live = None;
                }
            }
        }
    }

    pub(super) fn settle_foreground(
        &mut self,
        attempt_id: &AttemptId,
        call_id: &ToolCallId,
        occurrence: Option<&rustx_transcript::message::types::ToolCallOccurrenceRef>,
        result: &ToolExecutionResult,
    ) -> ForegroundSettlement {
        let Some(attempt) = self
            .snapshot
            .attempt
            .as_mut()
            .filter(|attempt| attempt.attempt_id.as_ref() == Some(attempt_id))
        else {
            return ForegroundSettlement::Missing;
        };
        let slot = if let Some(native) = occurrence {
            attempt.foreground.iter_mut().find(|slot| {
                slot.message_id.as_ref() == Some(&native.assistant_message_id)
                    && slot.block_index == native.block_index
            })
        } else {
            foreground_slot_for_event(
                &mut attempt.foreground,
                call_id,
                self.tool_occurrence.as_ref(),
            )
        };
        let Some(slot) = slot else {
            return ForegroundSettlement::Missing;
        };
        if occurrence.is_some_and(|owner| {
            Some(&owner.assistant_message_id) != slot.message_id.as_ref()
                || owner.block_index != slot.block_index
        }) {
            return ForegroundSettlement::Missing;
        }
        if matches!(&slot.state, ForegroundToolState::Settled { .. }) {
            return ForegroundSettlement::AlreadySettled;
        }
        let arguments = arguments_of(&slot.state);
        slot.state = ForegroundToolState::Settled {
            arguments,
            result: result.clone(),
        };
        if !matches!(result.status, super::ToolExecutionStatus::Success) {
            self.wake_subscribers();
        }
        ForegroundSettlement::Applied
    }
}

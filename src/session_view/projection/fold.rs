#[cfg(test)]
use super::InboundDrainView;
#[cfg(test)]
use super::MessageBlock;
#[cfg(test)]
use super::RuntimeEvent;
use super::shared_attempt;
use super::shared_snapshot::CowDomain;
#[cfg(test)]
use super::views::inbound_item_view;
use super::{
    Arc, ConversationObservation, ForegroundResultContent, ForegroundToolState,
    InFlightAssistantMessage, LiveProjection, ViewAttemptPhase, activity_view, admit_status,
    agent_view, background_view, update_stored_tool_slots, upsert_background, upsert_interaction,
    upsert_subagent,
};

impl LiveProjection {
    pub(super) fn install_tool_result(
        &mut self,
        tool: &rustx_session::observation::NativeToolResultCommit,
    ) {
        let occurrence = crate::observation::tool::ViewToolOccurrence {
            locator: rustx_observation::content::CanonicalContentLocator::ByLedgerPosition {
                position: tool.occurrence.ledger_position,
            },
            block_index: tool.occurrence.block_index,
        };
        update_stored_tool_slots(&mut self.snapshot, &occurrence, |slot| {
            let mut result = tool.result.clone();
            crate::observation::tool::defer_result(&mut result);
            slot.committed_result = Some(result.clone());
            slot.committed_result_deferred =
                tool.result_deferred || crate::observation::tool::has_result_body(&tool.result);
            slot.result_metadata_ref = Some(tool.metadata.clone());
            if let ForegroundToolState::Settled {
                result: settled, ..
            } = &mut slot.state
            {
                crate::observation::tool::defer_result(settled);
            }
        });
        let frontier = crate::observation::cut::CollectionFrontier {
            domain: format!("messages.ledger:{}.blocks", tool.result_ledger_position),
            revision: 0,
            total: tool.content_total,
            loaded: 0,
            next_offset: (tool.content_total > 0).then_some(0),
        };
        for descriptor in &mut self.snapshot.message_descriptors {
            let Some(index) = descriptor
                .tool_calls
                .iter()
                .position(|slot| slot.occurrence == occurrence)
            else {
                continue;
            };
            if descriptor
                .collections
                .iter()
                .any(|found| found.domain == frontier.domain)
            {
                continue;
            }
            let descriptor = Arc::make_mut(descriptor);
            let mut bindings = crate::observation::tool::result_bindings(
                &descriptor.tool_calls[index],
                &tool.content,
            );
            for binding in &mut bindings {
                binding
                    .path
                    .splice(0..0, ["tool_calls".into(), index.to_string()]);
            }
            descriptor.content.extend(bindings);
            descriptor.collections.push(frontier.clone());
        }
        let Some(attempt) = self.snapshot.attempt.as_mut() else {
            return;
        };
        self.foreground_content.retain(|known| {
            attempt
                .foreground
                .iter()
                .any(|slot| slot.occurrence == known.occurrence)
        });
        let Some(slot) = attempt
            .foreground
            .iter_mut()
            .find(|slot| slot.occurrence == occurrence)
        else {
            return;
        };
        slot.result_metadata_ref = Some(tool.metadata.clone());
        slot.committed_result_deferred = tool.result_deferred;
        let result = tool.result.clone();
        let source = ForegroundResultContent {
            occurrence: occurrence.clone(),
            metadata: tool.metadata.clone(),
            content: tool.content.iter().take(4).cloned().collect(),
            frontier,
        };
        if let Some(current) = self
            .foreground_content
            .iter_mut()
            .find(|known| known.occurrence == occurrence)
        {
            *current = source;
        } else if self.foreground_content.len() < 32 {
            self.foreground_content.push(source);
        }
        slot.committed_result = Some(result.clone());
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn fold(&mut self, observation: ConversationObservation) -> bool {
        match observation {
            ConversationObservation::ObservationBatch(_)
            | ConversationObservation::JournalBatch { .. } => {
                unreachable!("batches are applied at the synchronization boundary")
            }
            ConversationObservation::Published { observation, .. }
            | ConversationObservation::CollectionProof { observation, .. }
            | ConversationObservation::ToolOccurrenceProof { observation, .. } => {
                self.fold(*observation)
            }
            ConversationObservation::Workflow(cuts) => {
                for source in cuts {
                    self.domain_revisions
                        .insert("workflows".into(), source.revision().0);
                    let pending = self.snapshot.pending_interactions.clone();
                    let cut = source.clone();
                    self.snapshot.workflows = super::shared_snapshot::Header::new(move || {
                        let mut header = cut.header();
                        Self::bind_workflow_interactions(&mut header, &pending);
                        (header, cut.frontiers())
                    });
                    let value = Arc::new(super::super::domain::SourceValue::new(Arc::new(source)));
                    let source = Arc::new(super::super::domain::DomainSource::Workflow(value));
                    self.install_domain_sources([source]);
                    self.publish();
                }
                false
            }
            ConversationObservation::GoalChanged(view) => {
                self.snapshot.goal = (Some(view.clone())).into();
                true
            }
            ConversationObservation::PendingReceipt(_) => {
                unreachable!("pending receipt has a finite source fold")
            }
            ConversationObservation::JournalFact(witness) => self.fold_journal_fact(witness),
            ConversationObservation::JournalSourceReady => false,
            #[cfg(test)]
            ConversationObservation::Event { attempt_id, event } => {
                self.fold_event(&attempt_id, &event)
            }
            #[cfg(test)]
            ConversationObservation::ManualCompactionEvent { event, request_id } => {
                self.snapshot.context.manual_compaction =
                    Some(super::super::snapshot::ViewManualCompaction {
                        request_id,
                        released: !matches!(
                            event,
                            RuntimeEvent::CompactionStarted { .. }
                                | RuntimeEvent::CompactionChunkAccepted { .. }
                        ),
                        skipped: matches!(event, RuntimeEvent::CompactionSkipped { .. }),
                        cancelled: matches!(event, RuntimeEvent::CompactionCancelled { .. }),
                        error: if let RuntimeEvent::CompactionFailed { error, .. } = &event {
                            Some(error.clone())
                        } else {
                            None
                        },
                    });
                self.fold_compaction_event(None, &event)
            }
            ConversationObservation::CanonicalCommitted { attempt_id, batch } => {
                self.fold_canonical_batch(attempt_id.as_ref(), &batch)
            }
            ConversationObservation::PublicationDiscarded { start } => {
                if self.publication_start.as_ref() == Some(&start) {
                    self.publication_start = None;
                    self.live = None;
                    if let Some(attempt) = self.snapshot.attempt.as_mut() {
                        attempt.in_flight = CowDomain::default();
                        attempt
                            .foreground
                            .retain(|slot| slot.message_id.as_ref() != Some(&start.message_id));
                    }
                    true
                } else {
                    false
                }
            }
            #[cfg(test)]
            ConversationObservation::Committed {
                attempt_id,
                block,
                transcript_cursor,
            } => {
                let projected_block = self
                    .prepared_messages
                    .get(block.id())
                    .and_then(|(header, _)| header.display.clone())
                    .unwrap_or_else(|| {
                        let mut capture =
                            crate::observation::capture::Capture::new(self.cursor.get());
                        capture.message(&block, &self.snapshot.conversation_id, &[])
                    });
                if let (Some(attempt_id), MessageBlock::Tool(tool)) =
                    (attempt_id.as_ref(), &projected_block)
                {
                    self.settle_foreground(
                        attempt_id,
                        &tool.tool_call_id,
                        Some(&tool.occurrence),
                        &tool.result,
                    );
                }
                if matches!(block, MessageBlock::Assistant(_))
                    && self
                        .publication_start
                        .as_ref()
                        .is_some_and(|start| &start.message_id == block.id())
                    && let Some(attempt) = self.snapshot.attempt.as_mut()
                {
                    attempt.in_flight = CowDomain::default();
                    self.publication_start = None;
                    self.live = None;
                }
                if let Some(current) = self.snapshot.todos.as_mut()
                    && let Some(Ok(todos)) =
                        rustx_transcript::tools::todo::published_snapshot(&block)
                {
                    *current = todos;
                }
                let header = self
                    .prepared_messages
                    .remove(block.id())
                    .map(|(header, revision)| {
                        if let (Some(cut), Some(revision)) = (&mut self.source_cut, revision) {
                            cut.surface_revision = cut.surface_revision.max(revision);
                        }
                        header
                    });
                if let Some(header) = &header
                    && let Some(position) = header.ledger_position
                {
                    use rustx_observation::content::{
                        CanonicalContentComponent, CanonicalContentLocator, ContentRepresentation,
                        ContentSource,
                    };

                    if let MessageBlock::Assistant(assistant) = &block {
                        self.canonical_foreground =
                            Some(crate::observation::cut::CanonicalForegroundReadCut {
                                locator: CanonicalContentLocator::ByLedgerPosition { position },
                                total: header.tool_call_count,
                            });
                        self.native_tool_occurrences.clear();
                        if let Some(attempt) = self.snapshot.attempt.as_ref() {
                            for slot in &attempt.foreground {
                                if slot.message_id.as_ref() != Some(&assistant.id) {
                                    continue;
                                }
                                if let Some(
                                    rustx_transcript::message::types::AssistantContentBlock::ToolCall(call),
                                ) = assistant.content.get(slot.block_index.get() as usize)
                                {
                                    self.native_tool_occurrences.insert(
                                        call.id.clone(),
                                        crate::observation::tool::ViewToolOccurrence {
                                            locator: CanonicalContentLocator::ByLedgerPosition {
                                                position,
                                            },
                                            block_index: slot.block_index,
                                        },
                                    );
                                }
                            }
                        }
                    }
                    if let Some(attempt) = self.snapshot.attempt.as_mut() {
                        for slot in attempt
                            .foreground
                            .iter_mut()
                            .filter(|slot| slot.message_id.as_ref() == Some(block.id()))
                        {
                            slot.occurrence.locator =
                                CanonicalContentLocator::ByLedgerPosition { position };
                            slot.metadata_ref = self
                                .content_metadata
                                .get(&(
                                    "cb",
                                    format!("ledger:{position}"),
                                    slot.block_index.get(),
                                    ContentRepresentation::CanonicalJsonV1.key(),
                                ))
                                .map(Arc::as_ref)
                                .cloned()
                                .or_else(|| {
                                    header.content.iter().find_map(|binding| {
                                        match &binding.content_ref.source {
                                            ContentSource::CanonicalMessageBlock {
                                                component: CanonicalContentComponent::BlockMetadata,
                                                block_index,
                                                ..
                                            } if *block_index == slot.block_index => {
                                                Some(binding.content_ref.as_ref().clone())
                                            }
                                            _ => None,
                                        }
                                    })
                                });
                        }
                    }
                }
                let descriptor = header
                    .as_ref()
                    .and_then(crate::observation::transcript::ViewMessageDescriptor::from_header)
                    .map(Arc::new);
                if let Some(descriptor) = descriptor.as_ref() {
                    self.snapshot
                        .message_descriptors
                        .push_back(Arc::clone(descriptor));
                    if self.snapshot.message_descriptors.len()
                        > super::super::checkpoint::CHECKPOINT_NATIVE_HEAD_ITEMS
                    {
                        self.snapshot.message_descriptors.remove(0);
                    }
                }
                if let Some(cursor) = transcript_cursor {
                    self.observe_transcript_position(cursor);
                }
                if let Some(cut) = self.source_cut.as_mut() {
                    if let Some(position) =
                        header.as_ref().and_then(|header| header.ledger_position)
                    {
                        cut.ledger_through = cut.ledger_through.max(position);
                    }
                    if self.snapshot.messages.len()
                        >= super::super::checkpoint::CHECKPOINT_NATIVE_HEAD_ITEMS
                    {
                        self.snapshot.messages.remove(0);
                    }
                    if let Some(display) = header.and_then(|header| header.display) {
                        self.snapshot.messages.push(display);
                    }
                } else {
                    self.snapshot.messages.push(block.clone());
                }
                true
            }
            ConversationObservation::PublicationOpened { attempt_id, start } => {
                self.publication_start = Some(start.clone());
                self.canonical_foreground = None;
                self.native_tool_occurrences.clear();
                self.live = None;
                self.visible_blocks.clear();
                self.ensure_attempt(&attempt_id);
                self.snapshot
                    .attempt
                    .as_mut()
                    .expect("attempt view exists")
                    .foreground
                    .clear();
                self.snapshot
                    .attempt
                    .as_mut()
                    .expect("attempt view exists")
                    .in_flight = Some(InFlightAssistantMessage {
                    request_id: Some(start.request_id.clone()),
                    message_id: start.message_id.clone(),
                    blocks: Vec::new(),
                })
                .into();
                true
            }
            #[cfg(test)]
            ConversationObservation::Publication { .. } => {
                unreachable!("test frame has a release cut")
            }
            ConversationObservation::Status(view) => {
                admit_status(&mut self.snapshot.statuses, view);
                true
            }
            #[cfg(test)]
            ConversationObservation::PendingInboundChanged(items) => {
                self.snapshot.inbound.pending = self.prepared_pending.take().unwrap_or_else(|| {
                    items
                        .iter()
                        .take(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS)
                        .map(inbound_item_view)
                        .collect()
                });
                true
            }
            #[cfg(test)]
            ConversationObservation::InboundEnqueued(item) => {
                if let Some(pending) = self.prepared_pending.take() {
                    self.snapshot.inbound.pending = pending;
                    true
                } else {
                    let view = inbound_item_view(&item);
                    self.snapshot.inbound.pending.push(view.clone());
                    self.snapshot
                        .inbound
                        .pending
                        .truncate(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS);
                    true
                }
            }
            #[cfg(test)]
            ConversationObservation::InboundDrained(batch) => {
                if let Some(pending) = self.prepared_pending.take() {
                    self.snapshot.inbound.pending = pending;
                } else {
                    self.snapshot.inbound.pending.retain(|pending| {
                        !batch
                            .items
                            .iter()
                            .any(|item| item.message.id == pending.message.id)
                    });
                }
                self.snapshot.inbound.last_drain = Some(InboundDrainView {
                    watermark: batch.watermark,
                    count: batch.items.len(),
                });
                true
            }
            ConversationObservation::PendingHead { owner, cut, head } => {
                if self
                    .collection_cuts
                    .get(owner)
                    .is_some_and(|current| current.generation > cut.generation)
                {
                    return false;
                }
                self.collection_cuts.insert(owner.into(), cut);
                self.pending_heads.insert(owner.into(), head.clone());
                self.rebuild_pending_head();
                true
            }
            ConversationObservation::InteractionPending { interaction, .. } => {
                upsert_interaction(&mut self.snapshot.pending_interactions, interaction);
                true
            }
            ConversationObservation::InteractionSettled { interaction, .. } => {
                self.snapshot
                    .pending_interactions
                    .retain(|pending| pending.interaction != interaction);
                true
            }
            ConversationObservation::ConfigurationApplied => true,
            #[cfg(test)]
            ConversationObservation::InteractionRemoved { interaction } => {
                self.snapshot
                    .pending_interactions
                    .retain(|pending| pending.interaction != interaction);
                true
            }
            ConversationObservation::Background(snapshot) => {
                let view = background_view(&snapshot);
                let position = self.collection_ordinal.unwrap_or(0);
                if position < 32 {
                    upsert_background(&mut self.snapshot.jobs, view);
                }
                true
            }
            ConversationObservation::ToolProgress {
                attempt_id,
                tool_call_id,
                progress,
                ..
            } => {
                let occurrence = self
                    .tool_display_occurrence()
                    .or_else(|| self.native_tool_occurrences.get(&tool_call_id).cloned());
                if let Some(attempt) = self.snapshot.attempt.as_mut()
                    && attempt.attempt_id.as_ref() == Some(&attempt_id)
                    && let Some(slot) = attempt
                        .foreground
                        .iter_mut()
                        .find(|slot| Some(&slot.occurrence) == occurrence.as_ref())
                    && let ForegroundToolState::Running { arguments, .. } = &slot.state
                {
                    slot.state = ForegroundToolState::Running {
                        arguments: arguments.clone(),
                        progress: Some(progress.clone()),
                    };
                }
                true
            }
            ConversationObservation::SubagentLifecycle { agent, snapshot } => {
                let Some(agent) = agent else {
                    return false;
                };
                if !matches!(
                    snapshot.ownership,
                    rustx_events::types::SubagentOwnershipKind::Normal
                ) {
                    return false;
                }
                let view = agent_view(&agent, &snapshot);
                let position = self.collection_ordinal.unwrap_or(0);
                if position < 32
                    && !upsert_subagent(
                        &mut self.snapshot.agents,
                        &mut self.seen_activations,
                        view.clone(),
                    )
                {
                    return false;
                }
                if snapshot.state.is_terminal() {
                    self.snapshot.pending_interactions.retain(|pending| {
                        pending.interaction.conversation_id != snapshot.child_conversation_id
                    });
                }
                true
            }
            ConversationObservation::SubagentActivity(snapshot) => {
                if !matches!(
                    snapshot.ownership,
                    rustx_events::types::SubagentOwnershipKind::Normal
                ) {
                    return false;
                }
                let Some(existing) = self.snapshot.agents.iter().find(|agent| {
                    agent.agent_id == snapshot.child_agent_id
                        && agent.activation_id == snapshot.subagent_id
                }) else {
                    return false;
                };
                let Some(view) = activity_view(existing, &snapshot) else {
                    return false;
                };
                upsert_subagent(&mut self.snapshot.agents, &mut self.seen_activations, view)
            }
            ConversationObservation::Capability { source } => {
                self.snapshot.capabilities = source.into();
                true
            }
            ConversationObservation::Resources {
                model,
                approval_mode,
                snapshot,
                capability,
                display,
            } => {
                self.install_source_frontiers(vec![crate::observation::cut::CollectionFrontier {
                    domain: "model_catalog.models".into(),
                    revision: 0,
                    total: model.catalog_source().model_count() as u64,
                    loaded: 0,
                    next_offset: (model.catalog_source().model_count() > 0).then_some(0),
                }]);
                self.snapshot.capabilities = capability.into();
                let model_status = model.status();
                let model = model.inline().map(Box::new);
                self.install_model_frontier(model.is_some());
                let resources = display.header();
                self.install_source_frontiers(display.frontiers());
                let plugins = snapshot.root_profile().map(|profile| {
                    super::super::settings::EffectivePlugins::project(&profile.extensions)
                });
                self.snapshot.effective_plugins.replace_from(&plugins);

                self.snapshot.resources.replace_from(&resources);
                self.snapshot.model = (model.as_deref().cloned()).into();
                self.snapshot.model_status = Some(model_status);
                self.snapshot.effective_approval_mode = approval_mode;
                true
            }
            ConversationObservation::AttemptAdmitted {
                attempt_id,
                model,
                resource_revision,
                approval_mode,
            } => {
                if self
                    .snapshot
                    .attempt
                    .as_ref()
                    .is_none_or(|attempt| attempt.attempt_id.as_ref() != Some(&attempt_id))
                {
                    self.foreground_content.clear();
                }

                let retained = self
                    .snapshot
                    .attempt
                    .take()
                    .filter(|current| current.attempt_id.as_ref() == Some(&attempt_id));
                self.snapshot.attempt = Some(shared_attempt::SharedAttempt {
                    attempt_id: Some(attempt_id),
                    attempt_id_source: None,
                    phase: retained
                        .as_ref()
                        .map_or(ViewAttemptPhase::Admitted, |current| current.phase.clone()),
                    turn: 0,
                    last_usage: None,
                    in_flight: retained
                        .as_ref()
                        .map_or_default(|current| current.in_flight.clone()),
                    foreground: retained.map_or_default(|current| current.foreground),
                    execution_settings: Some(super::super::settings::AdmittedSettings {
                        resource_revision,
                        approval_mode,
                    })
                    .into(),
                    model: super::shared_snapshot::Header::new(move || {
                        let value = model.inline().map(Box::new);
                        let deferred = value.is_none();
                        (value, shared_attempt::ModelPage { deferred })
                    }),
                })
                .into();
                true
            }
            ConversationObservation::SessionModelChanged { model } => {
                let model_status = model.status();
                let model = model.inline().map(Box::new);
                self.install_model_frontier(model.is_some());
                self.snapshot.model = (model.as_deref().cloned()).into();
                self.snapshot.model_status = Some(model_status);
                true
            }
            ConversationObservation::Shutdown => {
                self.snapshot.shutting_down = true;
                true
            }
            ConversationObservation::DurableFailure => false,
            ConversationObservation::DurabilityFailed {
                operation,
                diagnostic,
            } => {
                self.snapshot.durability_failure =
                    (Some(super::super::snapshot::RuntimeDurabilityFailure {
                        operation: operation.clone(),
                        diagnostic: diagnostic.clone(),
                    }))
                    .into();
                true
            }
        }
    }
}

#[cfg(test)]
use super::InboundDrainView;
#[cfg(test)]
use super::MessageBlock;
#[cfg(test)]
use super::RuntimeEvent;
use super::shared_attempt;
#[cfg(test)]
use super::views::inbound_item_view;
use super::{
    Arc, AttemptId, ContentBlockIndex, ConversationObservation, ForegroundResultContent,
    ForegroundToolExecution, ForegroundToolState, InFlightAssistantMessage, InFlightBlock,
    PublicationFrame, PublicationPayload, RuntimeClientAttempt, RuntimeClientAttemptPhase,
    RuntimeClientError, RuntimeClientProjection, TextKind, activity_view, admit_status, agent_view,
    background_view, inline_prefix, push_in_flight_block, update_stored_tool_slots,
    upsert_background, upsert_interaction, upsert_subagent,
};

impl RuntimeClientProjection {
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
                    let header = source.header();
                    self.domain_revisions
                        .insert("workflows".into(), header.revision.0);
                    let removed: Vec<_> = self
                        .source_frontiers
                        .keys()
                        .filter(|domain| domain.starts_with("workflows."))
                        .cloned()
                        .collect();
                    for domain in removed {
                        self.source_frontiers.remove(&domain);
                    }
                    self.install_source_frontiers(source.frontiers());
                    let value = Arc::new(super::super::domain::SourceValue::new(Arc::new(source)));
                    let source = Arc::new(super::super::domain::DomainSource::Workflow(value));
                    self.install_domain_sources([source]);
                    self.fold_workflows(header);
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
            ConversationObservation::NativeToolResultCommit(tool) => {
                let occurrence = crate::observation::tool::RuntimeClientToolOccurrence {
                    locator:
                        crate::observation::content::CanonicalContentLocator::ByLedgerPosition {
                            position: tool.occurrence.ledger_position,
                        },
                    block_index: tool.occurrence.block_index,
                };
                update_stored_tool_slots(&mut self.snapshot, &occurrence, |slot| {
                    let mut result = tool.result.clone();
                    crate::observation::tool::defer_result(&mut result);
                    slot.committed_result = Some(result.clone());
                    slot.committed_result_deferred = tool.result_deferred
                        || crate::observation::tool::has_result_body(&tool.result);
                    slot.result_metadata_ref = Some(tool.metadata.clone());
                    if let ForegroundToolState::Settled {
                        result: settled, ..
                    } = &mut slot.state
                    {
                        crate::observation::tool::defer_result(settled);
                    }
                });
                let Some(attempt) = self.snapshot.attempt.as_mut() else {
                    return false;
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
                    return false;
                };
                slot.result_metadata_ref = Some(tool.metadata.clone());
                slot.committed_result_deferred = tool.result_deferred;
                let result = tool.result.clone();
                let source = ForegroundResultContent {
                    occurrence: occurrence.clone(),
                    metadata: tool.metadata.clone(),
                    content: tool.content.iter().take(4).cloned().collect(),
                    frontier: crate::observation::cut::CollectionFrontier {
                        domain: format!("messages.ledger:{}.blocks", tool.result_ledger_position),
                        revision: 0,
                        total: tool.content_total,
                        loaded: 0,
                        next_offset: (tool.content_total > 0).then_some(0),
                    },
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
                true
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
                    Some(super::super::snapshot::RuntimeClientManualCompaction {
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
            ConversationObservation::CanonicalCommitted {
                attempt_id,
                receipt,
            } => self.fold_canonical_receipt(attempt_id.as_ref(), receipt),
            ConversationObservation::PublicationDiscarded { start } => {
                if self.publication_start.as_ref() == Some(&start) {
                    self.publication_start = None;
                    self.live_frontiers.clear();
                    if let Some(attempt) = self.snapshot.attempt.as_mut() {
                        attempt.in_flight = super::shared_snapshot::CowDomain::default();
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
                    attempt.in_flight = super::shared_snapshot::CowDomain::default();
                    self.publication_start = None;
                    self.live_frontiers.clear();
                }
                if let Some(current) = self.snapshot.todos.as_mut()
                    && let Some(Ok(todos)) = crate::tools::todo::published_snapshot(&block)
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
                    use crate::observation::content::{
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
                                    crate::message::types::AssistantContentBlock::ToolCall(call),
                                ) = assistant.content.get(slot.block_index.get() as usize)
                                {
                                    self.native_tool_occurrences.insert(
                                        call.id.clone(),
                                        crate::observation::tool::RuntimeClientToolOccurrence {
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
                    .and_then(
                        crate::observation::transcript::RuntimeClientMessageDescriptor::from_header,
                    )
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
                self.live_revision = 0;
                self.live_block_total = 0;
                self.live_tool_total = 0;
                self.live_block_ordinal = None;
                self.live_tool_ordinal = None;
                self.live_frontiers.clear();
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
            ConversationObservation::Publication { attempt_id, frame } => {
                self.fold_publication_frame(&attempt_id, &frame)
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
                            .items()
                            .iter()
                            .any(|item| item.message().id == pending.message.id)
                    });
                }
                self.snapshot.inbound.last_drain = Some(InboundDrainView {
                    watermark: batch.watermark(),
                    count: batch.items().len(),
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
                    crate::events::types::SubagentOwnershipKind::Normal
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
                    crate::events::types::SubagentOwnershipKind::Normal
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
                let capabilities = source.header();
                self.capability_head = source.prepared_head();
                self.install_source_frontiers(source.frontiers());
                self.snapshot.capabilities = Arc::new(capabilities.clone());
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
                let capabilities = capability.header();
                self.capability_head = capability.prepared_head();
                self.install_source_frontiers(capability.frontiers());
                let model_status = model.status();
                let model = model.inline().map(Box::new);
                self.install_model_frontier(model.is_some());
                let resources = display.header();
                self.install_source_frontiers(display.frontiers());
                let plugins = snapshot.root_profile().map(|profile| {
                    super::super::settings::EffectivePlugins::project(&profile.extensions)
                });
                self.snapshot.effective_plugins.replace_from(&plugins);
                self.snapshot.capabilities = Arc::new(capabilities.clone());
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
                self.install_source_frontiers(vec![crate::observation::cut::CollectionFrontier {
                    domain: "attempt.model".into(),
                    revision: 0,
                    total: 1,
                    loaded: u64::from(model.inline().is_some()),
                    next_offset: model.inline().is_none().then_some(0),
                }]);
                let retained = self
                    .snapshot
                    .attempt
                    .take()
                    .filter(|current| current.attempt_id.as_ref() == Some(&attempt_id));
                self.snapshot.attempt = (Some(RuntimeClientAttempt {
                    attempt_id: Some(attempt_id),
                    attempt_id_source: None,
                    phase: retained
                        .as_ref()
                        .map_or(RuntimeClientAttemptPhase::Admitted, |current| {
                            current.phase.clone()
                        }),
                    turn: 0,
                    last_usage: None,
                    in_flight: retained.as_ref().and_then(|current| {
                        current
                            .in_flight
                            .as_ref()
                            .map(shared_attempt::SharedInFlight::owned)
                    }),
                    foreground: retained
                        .map_or_else(Vec::new, |current| current.foreground.owned()),
                    model: model.inline().map(Box::new),
                    execution_settings: Some(super::super::settings::AdmittedSettings {
                        resource_revision,
                        approval_mode,
                    }),
                }))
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

    pub(super) fn fold_publication_frame(
        &mut self,
        attempt_id: &AttemptId,
        frame: &PublicationFrame,
    ) -> bool {
        let Some(revision) = frame.sequence.checked_add(1) else {
            self.publication_failed(&RuntimeClientError::ProjectionExhausted);
            return false;
        };
        self.live_revision = self.live_revision.max(revision);

        match &frame.payload {
            PublicationPayload::TextSuffix {
                block_index,
                suffix,
            } => {
                self.ensure_attempt(attempt_id);
                self.append_text(*block_index, suffix, TextKind::Text);
                self.content_advanced(
                    attempt_id,
                    frame,
                    *block_index,
                    suffix,
                    crate::observation::content::ContentRepresentation::Utf8Text,
                )
            }
            PublicationPayload::ReasoningSuffix {
                block_index,
                suffix,
            } => {
                self.ensure_attempt(attempt_id);
                self.append_text(*block_index, suffix, TextKind::Reasoning);
                self.content_advanced(
                    attempt_id,
                    frame,
                    *block_index,
                    suffix,
                    crate::observation::content::ContentRepresentation::Utf8Text,
                )
            }
            PublicationPayload::RefusalSuffix {
                block_index,
                suffix,
            } => {
                self.ensure_attempt(attempt_id);
                self.append_text(*block_index, suffix, TextKind::Refusal);
                self.content_advanced(
                    attempt_id,
                    frame,
                    *block_index,
                    suffix,
                    crate::observation::content::ContentRepresentation::Utf8Text,
                )
            }
            PublicationPayload::ProposedToolCallStarted { block_index, call } => {
                self.fold_proposed_tool_start(attempt_id, frame, *block_index, call)
            }
            PublicationPayload::ProposedToolCallArgumentsSuffix {
                block_index,
                call_id: _,
                suffix,
            } => {
                self.append_arguments(*block_index, suffix);
                self.content_advanced(
                    attempt_id,
                    frame,
                    *block_index,
                    suffix,
                    crate::observation::content::ContentRepresentation::RawJsonUtf8,
                )
            }
            PublicationPayload::ProposedToolCallCompleted { block_index, .. } => {
                self.fold_proposed_tool_completed(attempt_id, frame, *block_index)
            }
            PublicationPayload::TerminalOnly => false,
        }
    }

    pub(super) fn fold_proposed_tool_start(
        &mut self,
        attempt_id: &AttemptId,
        frame: &PublicationFrame,
        block_index: ContentBlockIndex,
        call: &crate::tools::types::ToolCallStart,
    ) -> bool {
        let message_id = frame.message_id.clone();
        let metadata_ref = self.observed_structural_content(
            attempt_id,
            frame,
            block_index,
            crate::observation::content::PublicationContentComponent::BlockMetadata,
        );
        self.ensure_attempt(attempt_id);
        let attempt = self.snapshot.attempt.as_mut().expect("attempt view exists");
        if self.live_tool_ordinal.is_none_or(|position| position < 32)
            && attempt.foreground.len() < 32
        {
            attempt.foreground.push(ForegroundToolExecution {
                code_mode: None,
                committed_result: None,
                committed_result_deferred: false,
                result_source: None,
                result_metadata_ref: None,
                occurrence: crate::observation::tool::RuntimeClientToolOccurrence {
                    locator: crate::observation::content::CanonicalContentLocator::ByMessageId {
                        message_id: message_id.clone(),
                    },
                    block_index,
                },
                message_id: Some(message_id.clone()),
                block_index,
                call_id: crate::observation::tool::inline_call_id(&call.id),
                metadata_ref: metadata_ref.clone(),
                assembly_complete: false,
                tool_id: crate::observation::tool::inline_tool_id(&call.tool_id),
                name: inline_prefix(&call.name),
                state: ForegroundToolState::Assembled {
                    arguments: String::new(),
                },
            });
        }
        if self.live_block_ordinal.is_none_or(|position| position < 32) {
            push_in_flight_block(
                &mut attempt.in_flight,
                InFlightBlock::ToolCall {
                    block_index,
                    call_id: crate::observation::tool::inline_call_id(&call.id),
                    metadata_ref: metadata_ref.clone(),
                    tool_id: crate::observation::tool::inline_tool_id(&call.tool_id),
                    name: inline_prefix(&call.name),
                    arguments: String::new(),
                },
            );
        }
        true
    }

    pub(super) fn fold_proposed_tool_completed(
        &mut self,
        attempt_id: &AttemptId,
        frame: &PublicationFrame,
        block_index: ContentBlockIndex,
    ) -> bool {
        use crate::observation::content::PublicationContentComponent;
        self.observed_structural_content(
            attempt_id,
            frame,
            block_index,
            PublicationContentComponent::Payload,
        );
        self.observed_structural_content(
            attempt_id,
            frame,
            block_index,
            PublicationContentComponent::BlockMetadata,
        );
        self.set_assembled(block_index);
        true
    }
}

#[cfg(test)]
use super::AttemptId;
#[cfg(test)]
use super::ContentBlockIndex;
#[cfg(test)]
use super::ForegroundToolExecution;
#[cfg(test)]
use super::ForegroundToolState;
#[cfg(test)]
use super::in_flight::inline_label;
use super::prepared_capture;
use super::{
    ApprovalMode, Arc, CapabilityView, ContentMetadata, ConversationId, DomainSources,
    ForegroundResultContent, HashMap, InboundDiagnostics, MessageBlock, NativePublicationState,
    ObservationSourceState, PreparedDurableToolReading, RuntimeClientAttempt,
    RuntimeClientContextView, RuntimeClientCursor, RuntimeClientProjection, RuntimeClientSnapshot,
    SessionModelView, VecDeque, agent_view, background_view, inbound_item_view, upsert_background,
};
use crate::observation::head::RuntimeClientCompactionView;

pub(super) fn initial_client_snapshot(
    conversation_id: ConversationId,
    initial_messages: Vec<MessageBlock>,
    initial_capabilities: CapabilityView,
    initial_model: Option<SessionModelView>,
) -> RuntimeClientSnapshot {
    RuntimeClientSnapshot {
        settings_evidence: super::super::settings::SettingsEvidence::LiveSession,
        effective_plugins: None,
        workflows: crate::runtime::workflow::read_model::WorkflowSnapshot::default(),
        conversation_id,
        shutting_down: false,
        effective_approval_mode: ApprovalMode::Plan,
        durability_failure: None,
        messages: initial_messages,
        message_descriptors: Vec::new(),
        transcript: crate::observation::transcript::RuntimeClientTranscriptPage::default(),
        trace: crate::observation::trace::TracePage::default(),
        trace_updates: Vec::new(),
        attempt: None,
        inbound: InboundDiagnostics {
            followups: Vec::new(),
            followup_total: 0,
            pending: Vec::new(),
            last_drain: None,
        },
        pending_interactions: Vec::new(),
        jobs: Vec::new(),
        agents: Vec::new(),
        statuses: Vec::new(),
        context: RuntimeClientContextView::default(),
        capabilities: Arc::new(initial_capabilities),
        resources: crate::observation::resource_source::RuntimeClientResourcesView::default(),
        model: initial_model,
        model_status: None,
        todos: None,
        goal: None,
    }
}

impl RuntimeClientProjection {
    pub(crate) fn new(
        conversation_id: ConversationId,
        initial_messages: Vec<MessageBlock>,
        initial_capabilities: CapabilityView,
        initial_model: Option<SessionModelView>,
        replay_limit: usize,
    ) -> Self {
        Self {
            #[cfg(test)]
            encoding_profile: None,
            activation_id: None,
            staged_publication: None,
            published_seed: None,
            published_sources: None,
            seen_activations: std::collections::HashSet::new(),
            journal_through: 0,
            native_canonical_highwater: 0,
            canonical_observed_through: 0,
            publication_state: NativePublicationState::default(),
            read_through: 0,
            source_cut: None,
            head_bindings: imbl::OrdMap::new(),
            transcript_bindings: prepared_capture::PreparedBindingHead::default(),
            transcript_head: crate::observation::transcript::PreparedTranscriptHead::default(),
            foreground_content: Vec::new(),
            #[cfg(test)]
            prepared_messages: std::collections::BTreeMap::new(),
            bootstrap_transcript_through: 0,
            publication_start: None,
            content_metadata: ContentMetadata::new(),
            prepared_publication_content: Vec::new(),
            batch_events: None,
            #[cfg(test)]
            prepared_terminals: std::collections::BTreeMap::new(),
            #[cfg(test)]
            prepared_pending: None,
            deferred_events: (Vec::new(), 0, false),
            canonical_foreground: None,
            native_tool_occurrences: std::collections::BTreeMap::new(),
            live_revision: 0,
            live_block_total: 0,
            live_tool_total: 0,
            live_block_ordinal: None,
            live_tool_ordinal: None,
            pending_epoch_wait: None,
            pending_mutation_revision: 0,
            pending_observed_through: 0,
            source_state: ObservationSourceState::default(),
            prepared_outcomes: std::collections::BTreeMap::new(),
            prepared_journal: std::collections::BTreeMap::new(),
            live_frontiers: imbl::OrdMap::new(),
            read_domains_dirty: false,
            read_domains_requested: false,
            read_failure: None,
            read_revision: 0,
            latest_read_revision: Arc::default(),
            domain_revisions: crate::observation::metadata::MetadataFragment::default(),
            auxiliary_audit_total: None,
            domain_sources: DomainSources::new(),
            domain_source_bytes: 0,
            source_frontiers: imbl::OrdMap::default(),
            collection_cuts: crate::observation::metadata::MetadataFragment::default(),
            pending_heads: std::collections::BTreeMap::new(),
            collection_ordinal: None,
            tool_occurrence: None,
            cursor: RuntimeClientCursor::new(0),
            exhausted: false,
            trace_head: super::super::checkpoint::PreparedTraceHead::default(),
            capability_head: crate::observation::capability_source::PreparedCapabilityHead::new(
                &initial_capabilities,
                Vec::new(),
            ),
            snapshot: initial_client_snapshot(
                conversation_id,
                initial_messages,
                initial_capabilities,
                initial_model,
            )
            .into(),
            replay: VecDeque::new(),
            replay_cut_cursors: HashMap::new(),
            live_page_revisions: HashMap::new(),
            initial_read_cut: None,
            replay_sizes: VecDeque::new(),
            replay_bytes: 0,
            replay_limit,
            subscribers: Vec::new(),
            next_subscriber_id: 1,
            #[cfg(test)]
            probe: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn install_probe(
        &mut self,
        probe: crate::runtime_client::test_sync::ProjectionProbe,
    ) {
        self.probe = Some(probe);
    }

    pub(crate) fn set_settings_evidence(
        &mut self,
        evidence: super::super::settings::SettingsEvidence,
    ) {
        self.snapshot.settings_evidence = evidence;
    }

    pub(crate) fn set_auxiliary_audit_total(&mut self, total: u64) {
        self.auxiliary_audit_total = Some(total);
    }

    pub(crate) fn set_effective_plugins(
        &mut self,
        extensions: super::super::settings::EffectivePlugins,
    ) {
        self.snapshot.effective_plugins = (Some(extensions)).into();
    }

    pub(super) fn bootstrap_agents(
        &mut self,
        agents: &[(
            crate::runtime::subagent::AgentSnapshot,
            crate::runtime::subagent::SubagentSnapshot,
        )],
    ) {
        self.snapshot.agents.clear();
        self.seen_activations.clear();
        for (agent, activation) in agents {
            self.seen_activations
                .insert(agent.latest_activation.clone());
            self.snapshot.agents.push(agent_view(agent, activation));
        }
    }

    pub(crate) fn bootstrap(
        &mut self,
        seed: &crate::runtime::conversation_runtime::RuntimeBootstrapSnapshot,
    ) {
        self.source_cut.clone_from(&seed.observation_cut);
        self.pending_mutation_revision = seed
            .observation_cut
            .as_ref()
            .map_or(0, |cut| cut.read.mutation_revision);
        self.pending_observed_through = seed
            .observation_cut
            .as_ref()
            .map_or(0, |cut| cut.read.pending_through);
        self.source_state.source_unavailable = seed.source_failure.is_some();
        self.source_state.source_layout_failure = seed.source_failure.is_some();
        self.read_failure.clone_from(&seed.source_failure);
        self.journal_through = seed.journal_through;
        self.read_through = seed.journal_through;
        self.snapshot.transcript =
            (crate::observation::transcript::transcript_page_view(seed.transcript.clone())
                .expect("runtime bootstrap transcript is valid"))
            .into();
        self.transcript_bindings = self.snapshot.transcript.content.clone().into();
        self.transcript_head = crate::observation::transcript::PreparedTranscriptHead::from_entries(
            &self.snapshot.conversation_id,
            &self.snapshot.transcript.entries,
        );
        self.bootstrap_transcript_through =
            seed.transcript.entries.last().map_or(0, |e| e.cursor.get());
        self.snapshot.shutting_down = seed.shutting_down;
        self.collection_cuts
            .insert("jobs".into(), seed.background_cut);
        self.collection_cuts
            .insert("agents".into(), seed.agents_cut);
        self.snapshot.effective_approval_mode = seed.approval_mode;
        self.snapshot.inbound.pending =
            seed.inbound_pending.iter().map(inbound_item_view).collect();
        if let Some(page) = &seed.followups {
            self.snapshot.inbound.followups = Self::followup_views(&page.headers);
            self.snapshot.inbound.followup_total = page.total;
        }
        self.collection_cuts
            .insert("pending_primary".into(), seed.pending_primary_cut);
        self.collection_cuts
            .insert("pending_children".into(), seed.pending_children_cut);
        for owner in ["pending_primary", "pending_children"] {
            let head: Vec<_> = seed
                .pending_interactions
                .iter()
                .filter(|header| {
                    (owner == "pending_primary")
                        == matches!(
                            header.source,
                            crate::runtime::interaction::InteractionSource::Primary
                        )
                })
                .take(32)
                .cloned()
                .collect();
            self.pending_heads.insert(owner.into(), head);
        }
        self.rebuild_pending_head();
        for existing in &seed.background {
            upsert_background(&mut self.snapshot.jobs, background_view(existing));
        }
        self.bootstrap_agents(&seed.agents);
        self.snapshot.todos.replace_from(&seed.todos);
        self.snapshot.goal.replace_from(&seed.goal);
        self.snapshot.model_status = Some(seed.model.status());
    }

    pub(crate) fn bootstrap_compaction(
        &mut self,
        compaction: Option<RuntimeClientCompactionView>,
        operations: Vec<crate::context::operation::CompactionOperationStatus>,
    ) {
        self.snapshot.context.compaction_count = u64::from(compaction.is_some());
        self.snapshot.context.latest_compaction = compaction;
        self.snapshot.context.compaction_operations = operations
            .into_iter()
            .map(
                |status| crate::runtime_client::snapshot::RuntimeClientCompactionOperation {
                    status,
                    live: false,
                },
            )
            .collect();
    }

    pub(crate) fn bootstrap_durable_reading(
        &mut self,
        attempt: Option<RuntimeClientAttempt>,
        context: super::super::snapshot::RuntimeClientContextView,
        tools: Vec<PreparedDurableToolReading>,
    ) {
        self.snapshot.attempt = (attempt).into();
        self.snapshot.context = (context).into();
        for tool in tools {
            let PreparedDurableToolReading {
                occurrence,
                content: bindings,
                collections,
            } = tool;
            self.install_content_metadata(
                bindings
                    .iter()
                    .map(|binding| Arc::clone(&binding.content_ref))
                    .collect(),
            );
            let slot = self.snapshot.attempt.as_ref().and_then(|attempt| {
                attempt
                    .foreground
                    .iter()
                    .find(|slot| slot.occurrence == occurrence)
            });
            if let Some(metadata) = slot.and_then(|slot| slot.result_metadata_ref.clone())
                && let Some(frontier) = collections.into_iter().next()
            {
                self.foreground_content.push(ForegroundResultContent {
                    occurrence,
                    metadata,
                    content: bindings
                        .into_iter()
                        .filter(|binding| {
                            binding.path.get(1).is_some_and(|field| field == "result")
                        })
                        .collect(),
                    frontier,
                });
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn bootstrap_durable_message(
        &mut self,
        attempt_id: &AttemptId,
        message: &MessageBlock,
    ) {
        let MessageBlock::Assistant(assistant) = message else {
            if let MessageBlock::Tool(tool) = message
                && let Some(attempt) = self
                    .snapshot
                    .attempt
                    .as_mut()
                    .filter(|attempt| attempt.attempt_id.as_ref() == Some(attempt_id))
                && let Some(slot) = attempt.foreground.iter_mut().find(|slot| {
                    slot.message_id.as_ref() == Some(&tool.occurrence.assistant_message_id)
                        && slot.block_index == tool.occurrence.block_index
                })
            {
                slot.committed_result = Some(tool.result.as_ref().clone());
            }
            return;
        };
        self.ensure_attempt(attempt_id);
        let attempt = self
            .snapshot
            .attempt
            .as_mut()
            .expect("durable message bootstrap creates the attempt view");
        for (index, block) in assistant.content.iter().enumerate() {
            let crate::message::types::AssistantContentBlock::ToolCall(call) = block else {
                continue;
            };
            if attempt
                .foreground
                .iter()
                .any(|slot| slot.call_id.as_ref() == Some(&call.id))
            {
                continue;
            }
            if attempt.foreground.len() >= 32 {
                break;
            }
            attempt.foreground.push(ForegroundToolExecution {
                code_mode: None,
                committed_result: None,
                committed_result_deferred: false,
                result_source: None,
                result_metadata_ref: None,
                occurrence: crate::observation::tool::RuntimeClientToolOccurrence {
                    locator: crate::observation::content::CanonicalContentLocator::ByMessageId {
                        message_id: assistant.id.clone(),
                    },
                    block_index: ContentBlockIndex::new(
                        u32::try_from(index).expect("canonical block index"),
                    ),
                },
                message_id: crate::observation::tool::inline_message_id(&assistant.id),
                block_index: ContentBlockIndex::new(
                    u32::try_from(index).expect("canonical block index"),
                ),
                call_id: crate::observation::tool::inline_call_id(&call.id),
                metadata_ref: None,
                assembly_complete: true,
                tool_id: crate::observation::tool::inline_tool_id(&call.tool_id),
                name: inline_label(&call.name),
                state: ForegroundToolState::Assembled {
                    arguments: String::new(),
                },
            });
        }
    }

    pub(super) fn rebuild_pending_head(&mut self) {
        let mut head: Vec<_> = self.pending_heads.values().flatten().cloned().collect();
        head.sort_by_key(|header| header.source_offset);
        head.truncate(32);
        self.snapshot.pending_interactions = (head).into();
    }

    pub(crate) fn bind_activation(
        &mut self,
        activation: Option<crate::runtime::identity::SubagentId>,
    ) {
        self.activation_id = activation;
    }

    pub(crate) fn activation_id(&self) -> Option<&crate::runtime::identity::SubagentId> {
        self.activation_id.as_ref()
    }

    pub(crate) fn initialize_publication_view(&mut self) {
        self.retire_initial_read_cut();
        let cut = self.working_read_cut();
        self.snapshot.trace.stamp_cut(&cut);
        let seed = Arc::new(self.capture_working_seed());
        if self.cursor.get() == 0 && self.replay.is_empty() {
            self.initial_read_cut = Some(seed.read_cut.clone());
            self.replay_cut_cursors
                .insert(seed.read_cut.revision, self.cursor);
            self.replay_bytes += crate::observation::bounded::CHECKPOINT_TARGET_BYTES;
        }
        self.published_seed = Some(seed);
        self.published_sources = Some(self.domain_sources.clone());
    }
}

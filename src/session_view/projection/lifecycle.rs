#[cfg(test)]
use super::AttemptId;
#[cfg(test)]
use super::ContentBlockIndex;
#[cfg(test)]
use super::ForegroundToolExecution;
#[cfg(test)]
use super::ForegroundToolState;
use super::ReadDemand;
#[cfg(test)]
use super::in_flight::inline_prefix;
use super::shared_snapshot::CowDomain;
use super::{
    ApprovalMode, Arc, CheckpointSeed, ContentMetadata, ConversationId, DomainSources,
    ForegroundResultContent,
    InboundDiagnostics, LiveProjection, MessageBlock, NativePublicationState,
    ObservationSourceState, PreparedDurableToolReading, SessionModelView, SharedSnapshot,
    ViewAttempt, ViewContext, ViewCursor, agent_view, background_view, inbound_item_view,
    upsert_background,
};
use crate::observation::head::ViewCompaction;

pub(super) fn initial_client_snapshot(
    conversation_id: ConversationId,
    initial_messages: Vec<MessageBlock>,
    initial_capabilities: impl Into<super::shared_snapshot::CapabilityHeader>,
    initial_model: Option<SessionModelView>,
) -> SharedSnapshot {
    SharedSnapshot {
        settings_evidence: super::super::settings::SettingsEvidence::LiveSession,
        effective_plugins: CowDomain::default(),
        workflows: crate::runtime::workflow::read_model::WorkflowSnapshot::default().into(),
        conversation_id,
        shutting_down: false,
        effective_approval_mode: ApprovalMode::Plan,
        durability_failure: CowDomain::default(),
        messages: initial_messages.into(),
        message_descriptors: CowDomain::default(),
        transcript: crate::observation::transcript::ViewTranscriptPage::default().into(),
        trace: crate::observation::trace::TracePage::default().into(),
        trace_updates: CowDomain::default(),
        attempt: CowDomain::default(),
        inbound: InboundDiagnostics {
            followups: Vec::new(),
            followup_total: 0,
            pending: Vec::new(),
            last_drain: None,
        }
        .into(),
        pending_interactions: CowDomain::default(),
        jobs: CowDomain::default(),
        agents: CowDomain::default(),
        statuses: CowDomain::default(),
        context: ViewContext::default().into(),
        capabilities: initial_capabilities.into(),
        resources: crate::observation::resource_source::ViewResources::default().into(),
        model: initial_model.into(),
        model_status: None,
        todos: CowDomain::default(),
        goal: CowDomain::default(),
    }
}

impl LiveProjection {
    pub(crate) fn new(
        conversation_id: ConversationId,
        initial_messages: Vec<MessageBlock>,
        initial_capabilities: impl Into<super::shared_snapshot::CapabilityHeader>,
        initial_model: Option<SessionModelView>,
    ) -> Self {
        Self {
            activation_id: None,
            batch: super::PublicationBatch::default(),
            published_seed: None,
            seed_ring: std::collections::VecDeque::new(),
            seen_activations: std::collections::HashSet::new(),
            journal_through: 0,
            native_canonical_highwater: 0,
            canonical_observed_through: 0,
            message_gap: false,
            publication_state: NativePublicationState::default(),
            read_through: 0,
            source_cut: None,
            transcript_head: crate::observation::transcript::PreparedTranscriptHead::default(),
            foreground_content: Vec::new(),
            #[cfg(test)]
            prepared_messages: std::collections::BTreeMap::new(),
            bootstrap_transcript_through: 0,
            publication_start: None,
            content_metadata: ContentMetadata::new(),
            #[cfg(test)]
            prepared_terminals: std::collections::BTreeMap::new(),
            #[cfg(test)]
            prepared_pending: None,
            canonical_foreground: None,
            native_tool_occurrences: std::collections::BTreeMap::new(),
            live: None,
            published_output: None,
            visible_blocks: Vec::new(),
            pending_epoch_wait: None,
            pending_mutation_revision: 0,
            pending_observed_through: 0,
            source_state: ObservationSourceState::default(),
            prepared_outcomes: std::collections::BTreeMap::new(),
            prepared_failures: std::collections::BTreeMap::new(),
            read_demand: ReadDemand::Current,
            read_failure: None,
            read_revision: 0,
            latest_read_revision: Arc::default(),
            domain_revisions: crate::observation::metadata::MetadataFragment::default(),
            domain_sources: DomainSources::new(),
            source_frontiers: imbl::OrdMap::default(),
            collection_cuts: crate::observation::metadata::MetadataFragment::default(),
            pending_heads: std::collections::BTreeMap::new(),
            collection_ordinal: None,
            tool_occurrence: None,
            cursor: ViewCursor::new(0),
            exhausted: false,
            trace_head: super::super::checkpoint::PreparedTraceHead::default(),
            snapshot: initial_client_snapshot(
                conversation_id,
                initial_messages,
                initial_capabilities,
                initial_model,
            ),
            subscribers: Vec::new(),
            next_subscriber_id: 1,
            #[cfg(test)]
            probe: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn install_probe(&mut self, probe: crate::session_view::test_sync::ProjectionProbe) {
        self.probe = Some(probe);
    }

    pub(crate) fn set_settings_evidence(
        &mut self,
        evidence: super::super::settings::SettingsEvidence,
    ) {
        self.snapshot.settings_evidence = evidence;
    }

    pub(crate) fn set_auxiliary_audit_total(&mut self, total: u64) {
        let domain = crate::session_view::auxiliary::DOMAIN;
        self.source_frontiers.insert(
            domain.into(),
            crate::observation::cut::CollectionFrontier {
                domain: domain.into(),
                revision: 0,
                total,
                loaded: 0,
                next_offset: (total > 0).then_some(0),
            },
        );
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

    pub(crate) fn bootstrap(&mut self, seed: &crate::runtime::driver::RuntimeBootstrapSnapshot) {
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
                            rustx_events::runtime::interaction::InteractionSource::Primary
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
        compaction: Option<ViewCompaction>,
        operations: Vec<rustx_events::context::operation::CompactionOperationStatus>,
    ) {
        self.snapshot.context.compaction_count = u64::from(compaction.is_some());
        self.snapshot.context.latest_compaction = compaction;
        self.snapshot.context.compaction_operations = operations
            .into_iter()
            .map(
                |status| crate::session_view::snapshot::ViewCompactionOperation {
                    status,
                    live: false,
                },
            )
            .collect();
    }

    pub(crate) fn bootstrap_durable_reading(
        &mut self,
        attempt: Option<ViewAttempt>,
        context: super::super::snapshot::ViewContext,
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
            let rustx_transcript::message::types::AssistantContentBlock::ToolCall(call) = block
            else {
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
                occurrence: crate::observation::tool::ViewToolOccurrence {
                    locator: rustx_observation::content::CanonicalContentLocator::ByMessageId {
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
                name: inline_prefix(&call.name),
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

    pub(super) fn record_seed(&mut self, seed: Arc<CheckpointSeed>) {
        if self
            .seed_ring
            .back()
            .is_some_and(|back| back.cursor == seed.cursor)
        {
            if let Some(back) = self.seed_ring.back()
                && Arc::ptr_eq(back, &seed)
            {
                return;
            }
            let replaceable = self.seed_ring.back().is_some_and(|back| {
                back.read_domains.is_some()
                    && seed.read_domains.is_none()
                    && self.subscribers.iter().all(|s| s.consumed < seed.cursor)
            });
            self.seed_ring.pop_back();
            if !replaceable {
                // Same cursor was replaced by a different seed after a subscriber
                // may have observed it; drop it so no delta is ever computed
                // against the overwritten version.
                return;
            }
        }
        if self
            .seed_ring
            .back()
            .is_some_and(|back| seed.cursor < back.cursor)
        {
            return;
        }
        self.seed_ring.push_back(seed);
        while self.seed_ring.len() > super::SEED_RING_CAPACITY {
            self.seed_ring.pop_front();
        }
    }

    pub(crate) fn initialize_publication_view(&mut self) {
        let cut = self.working_read_cut();
        self.snapshot.trace.stamp_cut(&cut);
        let seed = Arc::new(self.capture_seed_at(cut));
        self.record_seed(Arc::clone(&seed));
        self.published_seed = Some(seed);
        self.publish_output();
    }
}

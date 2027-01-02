use super::attempt_view;
use super::prepared_attempt;
use super::prepared_capture;
use super::{
    Arc, CheckpointSeed, ForegroundToolExecution, ForegroundToolState, InFlightBlock, MessageBlock,
    ViewContext, ViewError, ViewSnapshot, bounded_diagnostic, bounded_outcome, deferred_live_block,
    inline_block_bytes,
};
use super::{ReadDomainValues, deferred_foreground_tool, merge_source_frontiers};

impl CheckpointSeed {
    pub(crate) fn live_workflows_at(
        &self,
        cut: &crate::observation::cut::ViewSources,
    ) -> Option<&crate::observation::workflow_source::WorkflowReadSource> {
        if cut.domain_revision("workflows") != self.read_cut.domain_revision("workflows") {
            return None;
        }
        match self.domain_sources.get("workflows")?.as_ref() {
            super::super::domain::DomainSource::Workflow(value) => Some(value.value()),
            _ => None,
        }
    }

    pub(super) fn checkpoint_read_cut(&self) -> crate::observation::cut::ViewSources {
        self.read_cut.clone()
    }
    pub(crate) fn retain_foreground_progress(
        &self,
        page: &mut super::super::checkpoint::CheckpointPage,
    ) -> Result<(), ViewError> {
        if page.read_cut != self.read_cut {
            return Ok(());
        }
        let Some(attempt) = self.snapshot.attempt.as_ref() else {
            return Ok(());
        };
        for item in &mut page.items {
            let Some(value) = item.value.take() else {
                continue;
            };
            let mut source: ForegroundToolExecution =
                crate::observation::bounded::decode_domain_value(value).map_err(|_| {
                    ViewError::ObservationUnavailable {
                        message: "native foreground source header unavailable".into(),
                    }
                })?;
            if let ForegroundToolState::Running { progress, .. } = &mut source.state
                && let Some(current) = attempt
                    .foreground
                    .iter()
                    .find(|current| current.occurrence == source.occurrence)
                && let ForegroundToolState::Running { progress: live, .. } = &current.state
            {
                progress.clone_from(live);
            }
            item.value = Some(
                crate::observation::bounded::structural_value(&source).ok_or_else(|| {
                    ViewError::ObservationUnavailable {
                        message: "finite foreground source header unavailable".into(),
                    }
                })?,
            );
        }
        Ok(())
    }

    pub(super) fn domain_revision(&self, domain: &str) -> u64 {
        self.read_cut.domain_revision(domain)
    }
    pub(super) fn capture_context(
        &self,
        capture: &mut crate::observation::capture::Capture,
    ) -> ViewContext {
        let mut context = ViewContext {
            projection_head: self.snapshot.context.projection_head.clone(),
            compaction_operations: self.snapshot.context.compaction_operations.clone(),
            compaction_in_progress: self.snapshot.context.compaction_in_progress,
            compaction_progress: self.snapshot.context.compaction_progress.clone(),
            compaction_count: self.snapshot.context.compaction_count,
            latest_compaction: capture
                .item(
                    "context.latest_compaction",
                    &self.snapshot.context.latest_compaction,
                )
                .flatten(),
            manual_compaction: capture
                .item(
                    "context.manual_compaction",
                    &self.snapshot.context.manual_compaction,
                )
                .flatten(),
            compaction_error: capture
                .item(
                    "context.compaction_error",
                    &self.snapshot.context.compaction_error,
                )
                .flatten(),
            occupancy: capture
                .item("context.occupancy", &self.snapshot.context.occupancy)
                .flatten(),
        };
        context.compaction_error = self
            .snapshot
            .context
            .compaction_error
            .as_ref()
            .map(|diagnostic| bounded_diagnostic(diagnostic));
        context
    }
    pub(super) fn capture_attempt_view(
        &self,
        capture: &mut crate::observation::capture::Capture,
    ) -> Option<attempt_view::AttemptView<'_>> {
        let prepared = self.prepared_attempt.select(self.snapshot.attempt.owner());
        let mut bindings = Vec::new();
        let result = self.snapshot.attempt.as_ref().map(|attempt| {
            let in_flight = attempt.in_flight.as_ref().map(|flight| {
                let (blocks, fit) = self.capture_live_blocks_view(
                    capture,
                    flight.blocks.iter(),
                    &mut bindings,
                    Some(&prepared),
                );
                attempt_view::InFlightView {
                    request_id: &flight.request_id,
                    message_id: &flight.message_id,
                    blocks,
                    fit,
                }
            });
            let (foreground, foreground_budget) = self.capture_foreground_view(
                capture,
                &attempt.foreground,
                &mut bindings,
                Some(&prepared),
            );
            let mut view = attempt_view::AttemptView {
                fit: None,
                attempt_id: &attempt.attempt_id,
                attempt_id_source: &attempt.attempt_id_source,
                phase: match &attempt.phase {
                    super::snapshot::ViewAttemptPhase::Incomplete => {
                        super::snapshot::ViewAttemptPhase::Incomplete
                    }
                    super::snapshot::ViewAttemptPhase::Admitted => {
                        super::snapshot::ViewAttemptPhase::Admitted
                    }
                    super::snapshot::ViewAttemptPhase::Running => {
                        super::snapshot::ViewAttemptPhase::Running
                    }
                    super::snapshot::ViewAttemptPhase::Settled { outcome } => {
                        super::snapshot::ViewAttemptPhase::Settled {
                            outcome: bounded_outcome(outcome),
                        }
                    }
                },
                turn: attempt.turn,
                last_usage: &attempt.last_usage,
                in_flight,
                foreground,
                model: prepared_attempt::capture_shared(capture, &prepared.model, |capture| {
                    capture.item("attempt.model", &*attempt.model).flatten()
                }),
                execution_settings: prepared_attempt::capture_shared(
                    capture,
                    &prepared.settings,
                    |capture| {
                        capture
                            .item(
                                "attempt.execution_settings",
                                attempt.execution_settings.value(),
                            )
                            .flatten()
                    },
                ),
            };
            view.fit = view.measure(&prepared, foreground_budget);
            view
        });
        self.attempt_bindings.append(bindings, &mut capture.content);
        result
    }

    #[cfg(test)]
    pub(super) fn capture_attempt(
        &self,
        capture: &mut crate::observation::capture::Capture,
    ) -> Option<super::snapshot::ViewAttempt> {
        self.capture_attempt_view(capture)
            .map(attempt_view::AttemptView::into_owned)
    }

    pub(crate) fn native_read_cut(
        &self,
    ) -> Option<&rustx_session::observation::ObservationReadCut> {
        self.read_cut.source_cut.as_ref()
    }

    pub(crate) fn preview(
        &self,
        store: &rustx_session::SessionReader,
        cut: &rustx_session::observation::ObservationReadCut,
    ) -> Result<rustx_session::observation::CheckpointHead, ViewError> {
        self.preview.get_or_init(|| store.mount_view());
        store
            .live_checkpoint_head(
                cut,
                cut.read.journal,
                super::checkpoint::CHECKPOINT_NATIVE_HEAD_ITEMS,
                &|| false,
            )
            .map_err(ViewError::observation_store_error)
    }

    pub(crate) fn load_domains(
        &self,
        store: &rustx_session::SessionReader,
    ) -> Result<Option<(&super::ReadDomainCut, ReadDomainValues)>, ViewError> {
        self.read_domains
            .as_ref()
            .filter(|_| !self.exhausted && !self.journal_failure)
            .map(|cut| {
                cut.read_checkpoint(store, &|| false)
                    .map(|values| (cut, values))
                    .map_err(ViewError::observation_store_error)
            })
            .transpose()
    }

    pub(crate) fn diff_owners(&self, other: &CheckpointSeed) -> super::SnapshotSameOwners {
        let left = &self.snapshot;
        let right = &other.snapshot;
        let (attempt_in_flight, attempt_foreground, attempt_model, attempt_execution_settings) =
            match (left.attempt.as_ref(), right.attempt.as_ref()) {
                (Some(a), Some(b)) => (
                    a.in_flight.same_owner(&b.in_flight),
                    a.foreground.same_owner(&b.foreground),
                    a.model.same_owner(&b.model),
                    a.execution_settings.same_owner(&b.execution_settings),
                ),
                _ => (false, false, false, false),
            };
        let transcript_model_recovery =
            match (&left.transcript.model_recovery, &right.transcript.model_recovery) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            };
        super::SnapshotSameOwners {
            effective_plugins: left.effective_plugins.same_owner(&right.effective_plugins),
            workflows: left.workflows.same_owner(&right.workflows),
            durability_failure: left.durability_failure.same_owner(&right.durability_failure),
            messages: left.conversation_id == right.conversation_id
                && left.messages.same_owner(&right.messages),
            message_descriptors: left
                .message_descriptors
                .same_owner(&right.message_descriptors),
            transcript_model_recovery,
            transcript_content: left
                .transcript
                .content
                .same_owner(&right.transcript.content),
            transcript_collections: left
                .transcript
                .collections
                .same_owner(&right.transcript.collections),
            transcript_deferred_entries: left
                .transcript
                .deferred_entries
                .same_owner(&right.transcript.deferred_entries),
            transcript_statistics: left
                .transcript
                .statistics
                .same_owner(&right.transcript.statistics),
            transcript_entries: self.transcript_head.same_owners(&other.transcript_head)
                && left.transcript.entries.same_owner(&right.transcript.entries),
            trace_records: self.trace_head.same_owner(&other.trace_head)
                && left.trace.records.same_owner(&right.trace.records),
            trace_updates_page: left.trace.updates.same_owner(&right.trace.updates),
            trace_updates: left.trace_updates.same_owner(&right.trace_updates),
            attempt: left.attempt.same_owner(&right.attempt),
            attempt_in_flight,
            attempt_foreground,
            attempt_model,
            attempt_execution_settings,
            inbound: left.inbound.same_owner(&right.inbound),
            pending_interactions: left
                .pending_interactions
                .same_owner(&right.pending_interactions),
            jobs: left.jobs.same_owner(&right.jobs),
            agents: left.agents.same_owner(&right.agents),
            statuses: left.statuses.same_owner(&right.statuses),
            context: left.context.same_owner(&right.context),
            capabilities: left.capabilities.same_owner(&right.capabilities),
            resources: left.resources.same_owner(&right.resources),
            model: left.model.same_owner(&right.model),
            todos: left.todos.same_owner(&right.todos),
            goal: left.goal.same_owner(&right.goal),
            domain_revisions: self
                .read_cut
                .domain_revisions
                .same_owner(&other.read_cut.domain_revisions),
            collection_cuts: self
                .read_cut
                .collection_cuts
                .same_owner(&other.read_cut.collection_cuts),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn checkpoint_with_read_domains(
        &self,
        store: &rustx_session::SessionReader,
    ) -> Result<super::checkpoint::ViewCheckpoint, ViewError> {
        self.checkpoint_with_read_domains_with_eviction(store)
            .map(|(v, _)| v)
    }

    pub(crate) fn checkpoint_with_read_domains_with_eviction(
        &self,
        store: &rustx_session::SessionReader,
    ) -> Result<(super::checkpoint::ViewCheckpoint, bool), ViewError> {
        match self.load_domains(store)? {
            Some((_, values)) => self.frozen_checkpoint_with_eviction(values),
            None => self.checkpoint_candidate_with_eviction(),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn frozen_checkpoint(
        &self,
        values: ReadDomainValues,
    ) -> Result<super::checkpoint::ViewCheckpoint, ViewError> {
        self.frozen_checkpoint_with_eviction(values).map(|(v, _)| v)
    }

    pub(crate) fn frozen_checkpoint_with_eviction(
        &self,
        values: ReadDomainValues,
    ) -> Result<(super::checkpoint::ViewCheckpoint, bool), ViewError> {
        let ReadDomainValues {
            messages,
            projection_head,
            transcript,
            transcript_rows,
            occupancy,
            trace_total,
            ..
        } = values;
        let mut seed = self.clone();
        seed.frozen_head = std::sync::OnceLock::new();
        seed.display = std::sync::OnceLock::new();
        seed.encoded_view = std::sync::OnceLock::new();
        seed.encoded_deltas = Arc::default();
        if let Some(messages) = messages {
            messages.install(
                &mut seed.snapshot,
                &mut seed.content_metadata,
                &mut seed.source_frontiers,
            );
        }
        let mut frontier = super::trace::checkpoint_frontier(trace_total, 0, None);
        frontier.next_offset = (trace_total > 0).then_some(0);
        seed.source_frontiers
            .insert("trace.records".into(), frontier);
        seed.snapshot.transcript = (transcript).into();
        seed.transcript_head = transcript_rows;
        seed.snapshot.context.occupancy = occupancy;
        seed.snapshot.context.projection_head = projection_head;
        seed.snapshot.trace = crate::observation::trace::TracePage::default().into();
        seed.trace_head = super::checkpoint::PreparedTraceHead::default();
        seed.prepared = prepared_capture::PreparedCaptures::default();
        seed.checkpoint_candidate_with_eviction()
    }

    #[cfg(test)]
    pub(super) fn checkpoint_prepared(
        &self,
    ) -> Result<(super::checkpoint::ViewCheckpoint, bool, Option<usize>), ViewError> {
        let captured = self.capture_checkpoint()?;
        let evicted = captured.evicted;
        let budget = captured.fit_budget;
        Ok((captured.materialize(), evicted, budget))
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn capture_checkpoint(
        &self,
    ) -> Result<prepared_capture::CapturedCheckpoint<impl FnOnce() -> ViewSnapshot + '_>, ViewError>
    {
        use crate::observation::capture::Capture;
        if self.exhausted {
            return Err(ViewError::ProjectionExhausted);
        }
        if self.journal_failure {
            return Err(ViewError::ObservationUnavailable {
                message: "native Journal observation source unavailable".into(),
            });
        }
        let source = &self.snapshot;
        let mut capture = Capture::new(self.cursor.get());
        let mut budget = prepared_capture::FitBudget::new();
        macro_rules! cached {
            ($field:ident, $build:expr) => {{
                let (value, charge) =
                    self.prepared
                        .capture(stringify!($field), &mut capture, $build);
                budget.field(stringify!($field), charge);
                value
            }};
        }
        let goal = cached!(goal, |capture| capture
            .item("goal", source.goal.value())
            .flatten());
        let context = cached!(context, |capture| self.capture_context(capture));
        let attempt = self.capture_attempt_view(&mut capture);
        budget.field(
            "attempt",
            attempt.as_ref().map_or(Some(4), |value| {
                value.fit.and_then(|budget| budget.checked_add(1))
            }),
        );
        budget.value("settings_evidence", &source.settings_evidence);
        let effective_plugins = cached!(effective_plugins, |capture| capture
            .item("effective_plugins", source.effective_plugins.value())
            .flatten());
        let workflows = cached!(workflows, |capture| {
            crate::runtime::workflow::read_model::WorkflowSnapshot {
                revision: source.workflows.revision,
                runs: capture.page("workflows.runs", &source.workflows.runs),
                omitted_runs: source.workflows.omitted_runs,
            }
        });
        budget.value("conversation_id", &source.conversation_id);
        budget.value("shutting_down", &source.shutting_down);
        budget.value("effective_approval_mode", &source.effective_approval_mode);
        let durability_failure = source.durability_failure.as_ref().map(|failure| {
            super::snapshot::RuntimeDurabilityFailure {
                operation: bounded_diagnostic(&failure.operation),
                diagnostic: bounded_diagnostic(&failure.diagnostic),
            }
        });
        budget.value("durability_failure", &durability_failure);
        let messages = cached!(messages, |capture| capture.message_page(
            "messages",
            &source.messages,
            &source.conversation_id
        ));
        let message_descriptors = cached!(message_descriptors, |capture| self
            .capture_message_descriptors(capture));
        let (transcript_deferred_entries, deferred_budget) =
            self.prepared
                .capture("transcript_deferred_entries", &mut capture, |capture| {
                    capture.page(
                        "transcript.deferred_entries",
                        &source.transcript.deferred_entries,
                    )
                });
        let (transcript_statistics, statistics_budget) =
            self.prepared
                .capture("transcript_statistics", &mut capture, |capture| {
                    capture
                        .item(
                            "transcript.statistics",
                            source.transcript.statistics.value(),
                        )
                        .flatten()
                });
        let (transcript_entries, entries_budget) = self.transcript_head.capture(&mut capture);
        let mut transcript_budget = prepared_capture::FitBudget::new();
        transcript_budget.value("model_recovery", &source.transcript.model_recovery);
        transcript_budget.value("source_cut", &source.transcript.source_cut);
        transcript_budget.field("content", source.transcript.content.size().budget);
        transcript_budget.value("collections", &source.transcript.collections);
        transcript_budget.field("deferred_entries", deferred_budget);
        transcript_budget.value("inherited_through", &source.transcript.inherited_through);
        transcript_budget.field("statistics", statistics_budget);
        transcript_budget.field("entries", entries_budget);
        transcript_budget.value("next_cursor", &source.transcript.next_cursor);
        budget.field("transcript", transcript_budget.finish());
        let mut trace_budget = prepared_capture::FitBudget::new();
        trace_budget.value("read_cut", &source.trace.read_cut);
        let (trace_records, charge) =
            self.prepared
                .capture("trace_records", &mut capture, |capture| {
                    self.trace_head.capture(&source.trace.records, capture)
                });
        trace_budget.field("records", charge);
        let (trace_page_updates, charge) =
            self.prepared
                .capture("trace_page_updates", &mut capture, |capture| {
                    capture.page("trace.updates", &source.trace.updates)
                });
        trace_budget.field("updates", charge);
        trace_budget.value("next_cursor", &source.trace.next_cursor);
        budget.field("trace", trace_budget.finish());
        let trace_updates = cached!(trace_updates, |capture| capture
            .page("trace_updates", &source.trace_updates));
        let inbound = cached!(inbound, |capture| super::snapshot::InboundDiagnostics {
            followups: capture.page("inbound.followups", &source.inbound.followups),
            followup_total: source.inbound.followup_total,
            pending: capture.page("inbound.pending", &source.inbound.pending),
            last_drain: capture
                .item("inbound.last_drain", &source.inbound.last_drain)
                .flatten(),
        });
        let pending_interactions = cached!(pending_interactions, |capture| capture
            .interaction_page(&source.pending_interactions));
        let jobs = cached!(jobs, |capture| capture.page("jobs", &source.jobs));
        let agents = cached!(agents, |capture| capture.page("agents", &source.agents));
        let statuses = cached!(statuses, |capture| capture
            .page("statuses", &source.statuses));
        let capabilities = cached!(capabilities, |capture| Arc::new(
            self.capture_capabilities(capture)
        ));
        let resources = cached!(resources, |capture| {
            crate::observation::resource_source::ViewResources {
                revision: source.resources.revision,
                inspection: capture
                    .item("resources.inspection", &source.resources.inspection)
                    .unwrap_or_default(),
                context_files: capture
                    .page("resources.context_files", &source.resources.context_files),
                agent_profile: source.resources.agent_profile,
            }
        });
        let model = cached!(model, |capture| capture
            .item("model", source.model.value())
            .flatten());
        let mut model_status = source.model_status;
        if let Some(status) = &mut model_status {
            status.body_deferred = model.is_none();
        }
        budget.value("model_status", &model_status);
        let todos = cached!(todos, |capture| source.todos.as_ref().map(|todos| {
            rustx_transcript::tools::todo::TodoSnapshot {
                todos: capture.page("todos.todos", &todos.todos),
                counts: todos.counts,
            }
        }));
        self.capture_collection_frontiers(&mut capture);
        let read_cut = self.checkpoint_read_cut();
        let prepared_metadata = self.metadata_arrays.prepare_capture(
            &read_cut,
            capture.content,
            self.metadata_frontiers.prepare(capture.collections),
        );
        let metadata = prepared_metadata.metadata(read_cut);
        let metadata_budget = prepared_metadata.fragment_budget();
        let mut complete_budget = prepared_capture::FitBudget::from_budget(metadata_budget);
        complete_budget.field("snapshot", budget.finish());
        complete_budget.value("cursor", &self.cursor);
        Ok(prepared_capture::CapturedCheckpoint {
            snapshot: move || {
                #[cfg(test)]
                crate::observation::capture::record_capture_work(4);
                ViewSnapshot {
                    settings_evidence: source.settings_evidence,
                    effective_plugins: effective_plugins.into_owned(),
                    workflows: workflows.into_owned(),
                    conversation_id: source.conversation_id.clone(),
                    shutting_down: source.shutting_down,
                    effective_approval_mode: source.effective_approval_mode,
                    durability_failure,
                    messages: messages.into_owned(),
                    message_descriptors: message_descriptors.into_owned(),
                    transcript: crate::observation::transcript::ViewTranscriptPage {
                        model_recovery: source.transcript.model_recovery.clone(),
                        source_cut: source.transcript.source_cut.clone(),
                        content: source.transcript.content.clone(),
                        collections: source.transcript.collections.clone(),
                        deferred_entries: transcript_deferred_entries.into_owned().into(),
                        inherited_through: source.transcript.inherited_through,
                        statistics: transcript_statistics.into_owned(),
                        entries: transcript_entries.into_entries().into(),
                        next_cursor: source.transcript.next_cursor,
                    },
                    trace: crate::observation::trace::TracePage {
                        read_cut: source.trace.read_cut.clone(),
                        records: trace_records.into_owned(),
                        updates: trace_page_updates.into_owned(),
                        record_cuts: std::collections::BTreeMap::default(),
                        next_cursor: source.trace.next_cursor.clone(),
                    },
                    trace_updates: trace_updates.into_owned(),
                    attempt: attempt.map(attempt_view::AttemptView::into_owned),
                    inbound: inbound.into_owned(),
                    pending_interactions: pending_interactions.into_owned(),
                    jobs: jobs.into_owned(),
                    agents: agents.into_owned(),
                    statuses: statuses.into_owned(),
                    context: context.into_owned(),
                    capabilities: capabilities.into_owned(),
                    resources: resources.into_owned(),
                    model: model.into_owned(),
                    model_status,
                    todos: todos.into_owned(),
                    goal: goal.into_owned(),
                }
            },
            metadata,
            cursor: self.cursor,
            #[cfg(test)]
            evicted: capture.evicted,
            fit_budget: complete_budget.finish(),
        })
    }

    pub(crate) fn checkpoint_candidate_with_eviction(
        &self,
    ) -> Result<(super::super::checkpoint::ViewCheckpoint, bool), ViewError> {
        let captured = self.capture_checkpoint()?;
        let fit_budget = captured.fit_budget;
        let mut checkpoint = captured.materialize();
        let evicted =
            super::super::checkpoint::fit_checkpoint_with_budget(&mut checkpoint, fit_budget)?;
        Ok((checkpoint, evicted))
    }

    pub(crate) fn checkpoint_candidate(
        &self,
    ) -> Result<super::super::checkpoint::ViewCheckpoint, ViewError> {
        self.checkpoint_candidate_with_eviction().map(|(v, _)| v)
    }

    #[cfg(test)]
    pub(super) fn checkpoint_unfitted(
        &self,
    ) -> Result<(super::super::checkpoint::ViewCheckpoint, bool), ViewError> {
        use super::super::checkpoint::ViewCheckpoint;
        use crate::observation::capture::Capture;
        if self.exhausted {
            return Err(ViewError::ProjectionExhausted);
        }
        if self.journal_failure {
            return Err(ViewError::ObservationUnavailable {
                message: "native Journal observation source unavailable".into(),
            });
        }
        let source = &self.snapshot;
        let mut capture = Capture::new(self.cursor.get());
        let goal = capture.item("goal", source.goal.value()).flatten();
        let context = self.capture_context(&mut capture);
        let attempt = self.capture_attempt(&mut capture);
        let mut snapshot = ViewSnapshot {
            settings_evidence: source.settings_evidence,
            effective_plugins: capture
                .item("effective_plugins", source.effective_plugins.value())
                .flatten(),
            workflows: crate::runtime::workflow::read_model::WorkflowSnapshot {
                revision: source.workflows.revision,
                runs: capture.page("workflows.runs", &source.workflows.runs),
                omitted_runs: source.workflows.omitted_runs,
            },
            conversation_id: source.conversation_id.clone(),
            shutting_down: source.shutting_down,
            effective_approval_mode: source.effective_approval_mode,
            durability_failure: source.durability_failure.as_ref().map(|failure| {
                super::super::snapshot::RuntimeDurabilityFailure {
                    operation: bounded_diagnostic(&failure.operation),
                    diagnostic: bounded_diagnostic(&failure.diagnostic),
                }
            }),
            messages: capture.message_page("messages", &source.messages, &source.conversation_id),
            message_descriptors: self.capture_message_descriptors(&mut capture),
            transcript: self.capture_transcript(&mut capture),
            trace: crate::observation::trace::TracePage {
                read_cut: source.trace.read_cut.clone(),
                records: self.trace_head.capture(&source.trace.records, &mut capture),
                updates: capture.page("trace.updates", &source.trace.updates),
                record_cuts: std::collections::BTreeMap::default(),
                next_cursor: source.trace.next_cursor.clone(),
            },
            trace_updates: capture.page("trace_updates", &source.trace_updates),
            attempt,
            inbound: super::super::snapshot::InboundDiagnostics {
                followups: capture.page("inbound.followups", &source.inbound.followups),
                followup_total: source.inbound.followup_total,
                pending: capture.page("inbound.pending", &source.inbound.pending),
                last_drain: capture
                    .item("inbound.last_drain", &source.inbound.last_drain)
                    .flatten(),
            },
            pending_interactions: capture.interaction_page(&source.pending_interactions),
            jobs: capture.page("jobs", &source.jobs),
            agents: capture.page("agents", &source.agents),
            statuses: capture.page("statuses", &source.statuses),
            context,
            capabilities: Arc::new(self.capture_capabilities(&mut capture)),
            resources: crate::observation::resource_source::ViewResources {
                revision: source.resources.revision,
                inspection: capture
                    .item("resources.inspection", &source.resources.inspection)
                    .unwrap_or_default(),
                context_files: capture
                    .page("resources.context_files", &source.resources.context_files),
                agent_profile: source.resources.agent_profile,
            },
            model: capture.item("model", source.model.value()).flatten(),
            model_status: source.model_status,
            todos: source
                .todos
                .as_ref()
                .map(|todos| rustx_transcript::tools::todo::TodoSnapshot {
                    todos: capture.page("todos.todos", &todos.todos),
                    counts: todos.counts,
                }),
            goal,
        };
        if let Some(status) = &mut snapshot.model_status {
            status.body_deferred = snapshot.model.is_none();
        }
        self.capture_collection_frontiers(&mut capture);
        Ok((
            ViewCheckpoint {
                snapshot,
                cursor: self.cursor,
                read_cut: self.checkpoint_read_cut(),
                content: capture.content.into(),
                collections: Arc::new(capture.collections.into_iter().map(Into::into).collect()),
            },
            capture.evicted,
        ))
    }

    pub(super) fn capture_capabilities(
        &self,
        capture: &mut crate::observation::capture::Capture,
    ) -> crate::observation::capability_source::CapabilityView {
        self.snapshot.capabilities.metadata().capture(capture)
    }

    pub(super) fn capture_message_descriptors(
        &self,
        capture: &mut crate::observation::capture::Capture,
    ) -> Vec<Arc<crate::observation::transcript::ViewMessageDescriptor>> {
        self.snapshot
            .message_descriptors
            .iter()
            .map(|source| {
                let mut descriptor = Arc::clone(source);
                while crate::observation::bounded::bounded_len(&descriptor, 16_384).is_none() {
                    let Some(removed) = Arc::make_mut(&mut descriptor).tool_calls.pop() else {
                        break;
                    };
                    capture.evicted = true;
                    let loaded = descriptor.tool_calls.len();
                    Arc::make_mut(&mut descriptor).content.retain(|binding| {
                        binding
                            .path
                            .first()
                            .is_none_or(|field| field != "tool_calls")
                            || binding
                                .path
                                .get(1)
                                .and_then(|value| value.parse::<usize>().ok())
                                .is_some_and(|index| index < loaded)
                    });
                    let domain = format!("messages.{}.tools", descriptor.locator.key());
                    if let Some(frontier) = Arc::make_mut(&mut descriptor)
                        .collections
                        .iter_mut()
                        .find(|frontier| frontier.domain == domain)
                    {
                        frontier.loaded = loaded as u64;
                        frontier.next_offset = Some(u64::from(removed.block_index.get()));
                    }
                }
                descriptor
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn capture_transcript(
        &self,
        capture: &mut crate::observation::capture::Capture,
    ) -> crate::observation::transcript::ViewTranscriptPage {
        let source = &self.snapshot;
        crate::observation::transcript::ViewTranscriptPage {
            model_recovery: source.transcript.model_recovery.clone(),
            source_cut: source.transcript.source_cut.clone(),
            content: source.transcript.content.clone(),
            collections: source.transcript.collections.clone(),
            deferred_entries: capture
                .page(
                    "transcript.deferred_entries",
                    &source.transcript.deferred_entries,
                )
                .into(),
            inherited_through: source.transcript.inherited_through,
            statistics: capture
                .item(
                    "transcript.statistics",
                    source.transcript.statistics.value(),
                )
                .flatten(),
            entries: capture
                .transcript_page(
                    &source
                        .transcript
                        .entries
                        .iter()
                        .map(|row| row.as_ref().clone())
                        .collect::<Vec<_>>(),
                    &source.conversation_id,
                )
                .into_iter()
                .map(Arc::new)
                .collect::<Vec<_>>()
                .into(),
            next_cursor: source.transcript.next_cursor,
        }
    }

    pub(super) fn capture_collection_frontiers(
        &self,
        capture: &mut crate::observation::capture::Capture,
    ) {
        let mut sources = self.source_frontiers.clone();
        for frontier in self
            .snapshot
            .workflows
            .metadata()
            .iter()
            .cloned()
            .chain(self.snapshot.capabilities.metadata().frontiers())
        {
            sources.insert(frontier.domain.clone(), frontier);
        }
        merge_source_frontiers(&sources, &mut capture.collections);
        self.resolve_captured_content(&mut capture.content);
        for frontier in &mut capture.collections {
            frontier.revision = self.domain_revision(&frontier.domain);
            if let Some(cut) = self.read_cut.collection_cuts.get(frontier.domain.as_str()) {
                frontier.total = cut.total;
                frontier.next_offset =
                    (frontier.loaded < frontier.total).then_some(frontier.loaded);
            }
            if frontier.domain == "attempt.model"
                && self
                    .snapshot
                    .attempt
                    .as_ref()
                    .is_some_and(|a| a.model.metadata().deferred)
            {
                frontier.loaded = 0;
                frontier.next_offset = Some(0);
            }
            if frontier.domain == "attempt.in_flight.blocks" {
                frontier.total = self.live_block_total;
                frontier.next_offset =
                    (frontier.loaded < frontier.total).then_some(frontier.loaded);
            }
            if frontier.domain == "attempt.foreground" {
                frontier.total = self
                    .canonical_foreground
                    .as_ref()
                    .map_or(self.live_tool_total, |cut| cut.total);
                frontier.next_offset =
                    (frontier.loaded < frontier.total).then_some(frontier.loaded);
            }
            if let Some(cut) = &self.source_cut {
                match frontier.domain.as_str() {
                    "messages" => {
                        frontier.total = cut.ledger_through;
                        frontier.next_offset = (frontier.total > frontier.loaded).then_some(0);
                    }
                    "inbound.followups" => {
                        frontier.total = self.snapshot.inbound.followup_total;
                        frontier.next_offset =
                            (frontier.total > frontier.loaded).then_some(frontier.loaded);
                    }
                    "inbound.pending" => {
                        frontier.total = cut.read.pending_total;
                        frontier.next_offset = (frontier.total > frontier.loaded).then_some(0);
                    }
                    "transcript.entries" => {
                        frontier.total = cut.transcript_total;
                        frontier.next_offset = (frontier.total > frontier.loaded).then_some(0);
                    }
                    _ => {}
                }
            }
        }
        if let Some(frontier) = capture
            .collections
            .iter_mut()
            .find(|frontier| frontier.domain == "pending_interactions")
        {
            frontier.total = ["pending_primary", "pending_children"]
                .iter()
                .filter_map(|owner| self.read_cut.collection_cuts.get(*owner))
                .map(|cut| cut.total)
                .sum();
            frontier.next_offset = (frontier.loaded < frontier.total).then(|| {
                self.snapshot
                    .pending_interactions
                    .last()
                    .map_or(0, |header| header.source_offset.saturating_add(1))
            });
        }
    }

    #[cfg(test)]
    pub(super) fn capture_foreground_prepared(
        &self,
        capture: &mut crate::observation::capture::Capture,
        foreground: &[ForegroundToolExecution],
        bindings: &mut Vec<crate::observation::cut::ContentBinding>,
        prepared: Option<&prepared_attempt::Items>,
    ) -> Vec<ForegroundToolExecution> {
        self.capture_foreground_view(capture, foreground, bindings, prepared)
            .0
            .into_iter()
            .map(std::borrow::Cow::into_owned)
            .collect()
    }

    fn capture_foreground_view<'a>(
        &self,
        capture: &mut crate::observation::capture::Capture,
        foreground: &'a [ForegroundToolExecution],
        bindings: &mut Vec<crate::observation::cut::ContentBinding>,
        prepared: Option<&prepared_attempt::Items>,
    ) -> (
        Vec<std::borrow::Cow<'a, ForegroundToolExecution>>,
        Option<usize>,
    ) {
        let head: Vec<_> = foreground
            .iter()
            .take(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS)
            .enumerate()
            .map(|(index, tool)| {
                let admitted = if let Some(owner) = prepared.and_then(|p| p.tools.get(index)) {
                    *prepared_attempt::capture(capture, owner, |capture| capture.reserve(tool))
                } else {
                    capture.reserve(tool)
                };
                if admitted {
                    std::borrow::Cow::Borrowed(tool)
                } else {
                    let source = self
                        .foreground_content
                        .iter()
                        .find(|source| source.occurrence == tool.occurrence);
                    std::borrow::Cow::Owned(deferred_foreground_tool(tool, source))
                }
            })
            .collect();
        capture.frontier(
            "attempt.foreground",
            foreground.len() as u64,
            head.len() as u64,
            (head.len() < foreground.len()).then_some(head.len() as u64),
        );
        let mut budget = Some(2usize);
        for (index, value) in head.iter().enumerate() {
            let item = prepared
                .and_then(|items| items.tools.get(index))
                .map(Arc::as_ref);
            budget = budget
                .zip(prepared_attempt::tool_budget(
                    item,
                    value,
                    matches!(value, std::borrow::Cow::Borrowed(_)),
                ))
                .and_then(|(total, part)| total.checked_add(2)?.checked_add(part));
        }
        self.capture_foreground_evidence(
            capture,
            head.iter().map(std::borrow::Cow::as_ref),
            bindings,
        );
        (head, budget)
    }

    #[cfg(test)]
    pub(super) fn capture_foreground(
        &self,
        capture: &mut crate::observation::capture::Capture,
        foreground: &[ForegroundToolExecution],
        bindings: &mut Vec<crate::observation::cut::ContentBinding>,
    ) -> Vec<ForegroundToolExecution> {
        self.capture_foreground_prepared(capture, foreground, bindings, None)
    }

    fn capture_live_blocks_view<'a>(
        &self,
        capture: &mut crate::observation::capture::Capture,
        blocks: impl ExactSizeIterator<Item = &'a InFlightBlock>,
        bindings: &mut Vec<crate::observation::cut::ContentBinding>,
        prepared: Option<&prepared_attempt::Items>,
    ) -> (Vec<std::borrow::Cow<'a, InFlightBlock>>, Option<usize>) {
        let mut result = Vec::new();
        let mut budget = Some(2usize);
        let total = blocks.len();
        for (index, block) in blocks
            .take(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS)
            .enumerate()
        {
            let (block_index, representation, field) = match block {
                InFlightBlock::Text { block_index, .. }
                | InFlightBlock::Reasoning { block_index, .. }
                | InFlightBlock::Refusal { block_index, .. } => (
                    *block_index,
                    rustx_observation::content::ContentRepresentation::Utf8Text,
                    "text",
                ),
                InFlightBlock::ToolCall { block_index, .. } => (
                    *block_index,
                    rustx_observation::content::ContentRepresentation::RawJsonUtf8,
                    "arguments",
                ),
            };
            let copied = if let Some(owner) = prepared.and_then(|p| p.blocks.get(index)) {
                prepared_attempt::live_block_view(capture, owner, block)
            } else {
                capture.live_block(block).map(std::borrow::Cow::Owned)
            };
            let deferred = copied.is_none();
            let bounded =
                copied.unwrap_or_else(|| std::borrow::Cow::Owned(deferred_live_block(block)));
            if let Some(start) = &self.publication_start {
                let reference = self
                    .live_frontiers
                    .get(&(
                        start.stream_id.clone(),
                        block_index,
                        representation.key(),
                        "live",
                    ))
                    .filter(|reference| field != "arguments" || reference.readable_end > 0)
                    .or_else(|| {
                        (field == "arguments")
                            .then(|| {
                                self.live_frontiers.get(&(
                                    start.stream_id.clone(),
                                    block_index,
                                    rustx_observation::content::ContentRepresentation::CanonicalJsonV1.key(),
                                    "live",
                                ))
                            })
                            .flatten()
                    });
                if let Some(reference) = reference {
                    bindings.push(crate::observation::cut::ContentBinding {
                        source_path: None,
                        path: vec![
                            "attempt".into(),
                            "in_flight".into(),
                            "blocks".into(),
                            index.to_string(),
                            field.into(),
                        ],
                        content_ref: reference.clone().into(),
                        deferred: deferred
                            || reference.readable_end > inline_block_bytes(&bounded, field),
                    });
                }
                if let Some(reference) = self.live_frontiers.get(&(
                    start.stream_id.clone(),
                    block_index,
                    rustx_observation::content::ContentRepresentation::CanonicalJsonV1.key(),
                    "live_block_metadata",
                )) {
                    bindings.push(crate::observation::cut::ContentBinding {
                        source_path: Some(vec!["name".into()]),
                        path: vec![
                            "attempt".into(),
                            "in_flight".into(),
                            "blocks".into(),
                            index.to_string(),
                        ],
                        content_ref: reference.clone().into(),
                        deferred: true,
                    });
                }
            }
            let owner = prepared
                .and_then(|items| items.blocks.get(index))
                .map(Arc::as_ref);
            budget = budget
                .zip(prepared_attempt::block_budget(owner, &bounded, !deferred))
                .and_then(|(total, part)| total.checked_add(2)?.checked_add(part));
            result.push(bounded);
        }
        capture.frontier(
            "attempt.in_flight.blocks",
            total as u64,
            result.len() as u64,
            (result.len() < total).then_some(result.len() as u64),
        );
        (result, budget)
    }

    pub(super) fn capture_foreground_evidence<'a>(
        &self,
        capture: &mut crate::observation::capture::Capture,
        head: impl IntoIterator<Item = &'a ForegroundToolExecution>,
        bindings: &mut Vec<crate::observation::cut::ContentBinding>,
    ) {
        for (index, tool) in head.into_iter().enumerate() {
            let live_arguments = self.publication_start.as_ref().and_then(|start| {
                self.live_frontiers.get(&(
                    start.stream_id.clone(),
                    tool.block_index,
                    rustx_observation::content::ContentRepresentation::RawJsonUtf8.key(),
                    "live",
                ))
            });
            let canonical_arguments = self
                .content_metadata
                .get(&(
                    "canonical",
                    tool.occurrence.locator.key().into_owned(),
                    tool.block_index.get(),
                    rustx_observation::content::ContentRepresentation::RawJsonUtf8.key(),
                ))
                .map(Arc::as_ref);
            if let Some(reference) = live_arguments.or(canonical_arguments) {
                let arguments = match &tool.state {
                    ForegroundToolState::Assembled { arguments }
                    | ForegroundToolState::Running { arguments, .. }
                    | ForegroundToolState::Settled { arguments, .. } => arguments,
                };
                bindings.push(crate::observation::cut::ContentBinding {
                    source_path: None,
                    path: vec![
                        "attempt".into(),
                        "foreground".into(),
                        index.to_string(),
                        "state".into(),
                        "arguments".into(),
                    ],
                    content_ref: reference.clone().into(),
                    deferred: arguments.len() as u64 != reference.readable_end,
                });
            }
            if let Some(source) = self
                .foreground_content
                .iter()
                .find(|source| source.occurrence == tool.occurrence)
            {
                capture.collections.push(source.frontier.clone());
                for binding in source
                    .content
                    .iter()
                    .filter(|binding| binding.path.get(1).is_some_and(|field| field == "result"))
                {
                    let mut binding = binding.clone();
                    let mut path = vec![
                        "attempt".into(),
                        "foreground".into(),
                        index.to_string(),
                        "committed_result".into(),
                    ];
                    path.extend(binding.path.into_iter().skip(2));
                    binding.path = path;
                    bindings.push(binding);
                }
            }
            if let Some(reference) = &tool.result_metadata_ref {
                bindings.push(crate::observation::cut::ContentBinding {
                    source_path: Some(vec!["result".into()]),
                    path: vec![
                        "attempt".into(),
                        "foreground".into(),
                        index.to_string(),
                        "committed_result".into(),
                    ],
                    content_ref: reference.clone().into(),
                    deferred: tool.committed_result_deferred,
                });
            }
        }
    }

    pub(super) fn resolve_captured_content(
        &self,
        bindings: &mut [crate::observation::metadata::MetadataFragment<
            crate::observation::cut::ContentBinding,
        >],
    ) {
        for binding in bindings {
            if let rustx_observation::content::ContentSource::CanonicalMessageBlock {
                component,
                locator,
                block_index,
            } = &binding.content_ref.source
            {
                let representation = binding.content_ref.representation.key();
                let raw = rustx_observation::content::ContentRepresentation::RawJsonUtf8.key();
                let prefer_raw = binding
                    .path
                    .last()
                    .is_some_and(|field| field == "arguments");
                let mut key = (
                    component.key(),
                    locator.key().into_owned(),
                    block_index.get(),
                    if prefer_raw { raw } else { representation },
                );
                let reference = self.content_metadata.get(&key).or_else(|| {
                    if prefer_raw && representation != raw {
                        key.3 = representation;
                        self.content_metadata.get(&key)
                    } else {
                        None
                    }
                });
                if let Some(reference) = reference {
                    *binding = binding.resolve(reference);
                }
            }
        }
    }

    pub(crate) fn checkpoint_page(
        &self,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        offset: u64,
        limit: usize,
    ) -> Result<super::super::checkpoint::CheckpointPage, ViewError> {
        use super::super::checkpoint::page;
        if cut.conversation_id != self.snapshot.conversation_id
            || cut.activation_id != self.read_cut.activation_id
            || cut.domain_revision(domain) != self.domain_revision(domain)
        {
            return Err(ViewError::ReadCutExpired);
        }
        let source = &self.snapshot;
        macro_rules! list {
            ($items:expr,$identity:expr) => {
                page(domain, cut.clone(), $items, offset, limit, $identity)
            };
        }
        match domain {
            "model" => list!(
                &source.model.iter().collect::<Vec<_>>(),
                |_item: &&crate::model::session::SessionModelView| "model".into()
            ),
            "context" => list!(
                std::slice::from_ref(source.context.value()),
                |_item: &super::snapshot::ViewContext| "context".into()
            ),
            "capabilities" => list!(
                std::slice::from_ref(source.capabilities.as_ref()),
                |_item: &crate::observation::capability_source::CapabilityView| "capabilities"
                    .into()
            ),
            "goal" => list!(
                &source.goal.iter().collect::<Vec<_>>(),
                |_item: &&rustx_observation::goal::ViewGoal| "goal".into()
            ),
            "todos.todos" => list!(
                source
                    .todos
                    .as_ref()
                    .map_or(&[][..], |todos| todos.todos.as_slice()),
                |item: &rustx_transcript::tools::todo::TodoTask| format!(
                    "{:x}",
                    <sha2::Sha256 as sha2::Digest>::digest(item.content.as_bytes())
                )
            ),
            "messages" => self.checkpoint_messages_page(cut, domain, offset, limit),
            "transcript.entries" => list!(&source.transcript.entries, |entry: &Arc<
                crate::observation::transcript::ViewTranscriptEntry,
            >| entry
                .cursor
                .get()
                .to_string()),
            "pending_interactions" => self.checkpoint_pending_page(cut, domain, offset, limit),
            "agents" => list!(
                &source.agents,
                |agent: &super::super::snapshot::ViewAgent| agent.agent_id.to_string()
            ),
            "jobs" => list!(&source.jobs, |job: &super::super::snapshot::ViewJob| job
                .job_id
                .to_string()),
            "statuses" => list!(
                &source.statuses,
                |status: &crate::observation::status::AgentStatusView| status
                    .source_locator
                    .as_ref()
                    .map(|locator| locator.key().into_owned())
                    .or_else(|| status.status_message_id.as_ref().map(ToString::to_string))
                    .unwrap_or_default()
            ),
            "inbound.pending" => list!(
                &source.inbound.pending,
                |item: &super::super::snapshot::InboundItemView| item.message.id.to_string()
            ),
            "attempt.in_flight.blocks" | "attempt.foreground" => {
                self.checkpoint_attempt_page(cut, domain, offset, limit)
            }
            _ => self.checkpoint_auxiliary_page(cut, domain, offset, limit),
        }
    }
    pub(super) fn checkpoint_attempt_page(
        &self,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        offset: u64,
        limit: usize,
    ) -> Result<super::super::checkpoint::CheckpointPage, ViewError> {
        let source = &self.snapshot;
        macro_rules! list {
            ($items:expr, $identity:expr) => {
                super::super::checkpoint::page(
                    domain,
                    cut.clone(),
                    $items,
                    offset,
                    limit,
                    $identity,
                )
            };
        }
        match domain {
            "attempt.in_flight.blocks" => list!(
                source
                    .attempt
                    .as_ref()
                    .and_then(|attempt| attempt.in_flight.as_ref())
                    .map_or_else(Vec::new, |flight| flight.blocks.iter().collect::<Vec<_>>())
                    .as_slice(),
                |block: &&InFlightBlock| match *block {
                    InFlightBlock::Text { block_index, .. }
                    | InFlightBlock::Reasoning { block_index, .. }
                    | InFlightBlock::Refusal { block_index, .. }
                    | InFlightBlock::ToolCall { block_index, .. } => block_index.to_string(),
                }
            ),
            "attempt.foreground" => list!(
                source
                    .attempt
                    .as_ref()
                    .map_or(&[][..], |attempt| &attempt.foreground[..]),
                |tool: &ForegroundToolExecution| format!(
                    "{}:{}",
                    tool.occurrence.locator.key(),
                    tool.block_index
                )
            ),
            _ => unreachable!("native attempt domain"),
        }
    }

    pub(super) fn checkpoint_messages_page(
        &self,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        offset: u64,
        limit: usize,
    ) -> Result<super::super::checkpoint::CheckpointPage, ViewError> {
        let source = &self.snapshot;
        let mut result = super::super::checkpoint::page(
            domain,
            cut.clone(),
            &source.messages,
            offset,
            limit,
            |message: &MessageBlock| message.id().to_string(),
        )?;
        for item in &mut result.items {
            if item.deferred {
                let mut capture = crate::observation::capture::Capture::new(self.cursor.get());
                let message = capture.message(
                    &source.messages[usize::try_from(item.offset).expect("validated page offset")],
                    &source.conversation_id,
                    &[],
                );
                item.value = rustx_observation::bounded::bounded_bytes(
                    &message,
                    crate::observation::bounded::CHECKPOINT_ITEM_BYTES,
                )
                .and_then(|bytes| serde_json::from_slice(&bytes).ok());
                item.content = capture
                    .content
                    .into_iter()
                    .map(crate::observation::metadata::MetadataFragment::into_owned)
                    .collect();
            }
        }
        Ok(result)
    }

    pub(super) fn checkpoint_pending_page(
        &self,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        offset: u64,
        limit: usize,
    ) -> Result<super::super::checkpoint::CheckpointPage, ViewError> {
        let source = &self.snapshot;
        let mut result = super::super::checkpoint::page(
            domain,
            cut.clone(),
            &source.pending_interactions,
            offset,
            limit,
            |interaction: &crate::observation::interaction::ViewInteractionHeader| {
                interaction.interaction.to_string()
            },
        )?;
        for item in &mut result.items {
            let header = &source.pending_interactions
                [usize::try_from(item.offset).expect("validated interaction offset")];
            item.body_complete = Some(header.body_complete);
            item.deferred = !header.body_complete;
        }
        Ok(result)
    }

    pub(super) fn checkpoint_auxiliary_page(
        &self,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        offset: u64,
        limit: usize,
    ) -> Result<super::super::checkpoint::CheckpointPage, ViewError> {
        use super::super::checkpoint::page;
        let source = &self.snapshot;
        macro_rules! list {
            ($items:expr,$identity:expr) => {
                page(domain, cut.clone(), $items, offset, limit, $identity)
            };
        }
        match domain {
            "capabilities.tools" => list!(
                &source.capabilities.tools,
                |tool: &crate::observation::capability_source::ViewTool| tool.id.to_string()
            ),
            "capabilities.available_tools" => list!(
                &source.capabilities.available_tools,
                |tool: &crate::observation::capability_source::ViewTool| tool.id.to_string()
            ),
            "capabilities.skills" => list!(
                &source.capabilities.skills,
                |skill: &crate::observation::capability_source::ViewSkill| skill.id.to_string()
            ),
            "capabilities.sources" => list!(
                &source.capabilities.sources,
                |_: &crate::observation::capability_source::CapabilitySourceView| String::from(
                    "source"
                )
            ),
            "resources.context_files" => list!(
                &source.resources.context_files,
                |file: &crate::observation::resource_source::ViewContextFile| {
                    bounded_diagnostic(&file.path)
                }
            ),
            "workflows.runs" => list!(
                &source.workflows.runs,
                |run: &crate::runtime::workflow::read_model::WorkflowRunView| format!(
                    "{}:{}:{}",
                    run.id.conversation_id, run.id.origin, run.id.invocation
                )
            ),
            _ => Err(ViewError::InvalidRequest {
                message: "unknown checkpoint collection domain".into(),
            }),
        }
    }
}

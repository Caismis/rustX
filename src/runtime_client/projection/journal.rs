use super::{
    AttemptId, AttemptModelView, ForegroundSettlement, ForegroundToolState, RuntimeClientAttempt,
    RuntimeClientAttemptPhase, RuntimeClientCompactionView, RuntimeClientOutcome,
    RuntimeClientProjection, RuntimeEvent, ToolExecutionResult, ToolExecutionStatus, arguments_of,
    client_failure, foreground_slot_for_event, update_stored_tool_slots,
};

impl RuntimeClientProjection {
    #[allow(clippy::too_many_lines)]
    pub(super) fn fold_journal_fact(
        &mut self,
        witness: crate::durable::observation::ObservationEventWitness,
    ) -> bool {
        if witness.auxiliary_call_id.is_some()
            || matches!(
                witness.owner.as_ref(),
                Some(crate::durable::observation::RequestOwnerKind::Auxiliary)
            )
        {
            self.prepared_journal.remove(&witness.sequence);
            self.prepared_outcomes.remove(&witness.sequence);
            let total = self
                .source_frontiers
                .get(crate::runtime_client::auxiliary::DOMAIN)
                .map_or(0, |frontier| frontier.total)
                .saturating_add(1);
            if total > 9_007_199_254_740_991 {
                self.mark_observation_unavailable(
                    "auxiliary audit total exceeds the protocol integer domain".into(),
                );
                return false;
            }
            self.set_auxiliary_audit_total(total);
            return true;
        }
        if witness.source_unavailable {
            self.mark_observation_unavailable("native Journal display family unavailable".into());
        }
        self.install_native_trace_total(witness.trace_total);
        let outcome_source = self
            .prepared_outcomes
            .remove(&witness.sequence)
            .unwrap_or_default();
        if let Some(cursor) = witness.transcript_cursor {
            self.observe_transcript_position(cursor);
        }
        let prepared = self
            .prepared_journal
            .remove(&witness.sequence)
            .unwrap_or_default();
        if let Some(reading) = &witness.occupancy {
            let context = &self.snapshot.context;
            let manual_unreleased = context
                .manual_compaction
                .as_ref()
                .is_some_and(|manual| !manual.released)
                && context
                    .compaction_progress
                    .as_ref()
                    .is_some_and(|progress| {
                        progress.operation_id == reading.compaction.operation_id
                    });
            if manual_unreleased {
                return false;
            }
            return self.fold_compaction_reading(reading);
        }
        if witness.event_kind == "compaction_completed" {
            self.mark_observation_unavailable(
                "native compaction reading source unavailable".into(),
            );
            return false;
        }
        let Some(attempt) = witness.attempt_id.as_ref() else {
            if let Ok(event) =
                crate::observation::structural_json::decode::<RuntimeEvent>(witness.value)
                && matches!(
                    event,
                    RuntimeEvent::CompactionStarted { .. }
                        | RuntimeEvent::CompactionOperationUpdated { .. }
                        | RuntimeEvent::CompactionChunkAccepted { .. }
                        | RuntimeEvent::CompactionSkipped { .. }
                        | RuntimeEvent::CompactionCancelled { .. }
                        | RuntimeEvent::CompactionCompleted { .. }
                        | RuntimeEvent::CompactionFailed { .. }
                )
            {
                return self.fold_compaction_event(None, &event);
            }
            return false;
        };
        if matches!(
            witness.owner,
            Some(crate::durable::observation::RequestOwnerKind::Agent)
        ) && witness.event_kind == "model_request_completed"
        {
            let usage = witness.value.get("usage").cloned().and_then(|value| {
                crate::observation::bounded::decode_domain_value::<crate::model::ModelUsage>(value)
                    .ok()
            });
            return self.fold_request_usage(attempt, usage.as_ref());
        }
        self.tool_occurrence.clone_from(&witness.tool_occurrence);
        if witness.event_kind == "attempt_failed" {
            return prepared.0.is_some_and(|error| {
                self.settle_attempt(
                    attempt,
                    RuntimeClientOutcome::Failed {
                        error,
                        error_deferred: outcome_source.0,
                        error_source: outcome_source.1,
                    },
                )
            });
        }
        if matches!(
            witness.event_kind.as_str(),
            "tool_execution_started" | "tool_execution_completed" | "tool_execution_failed"
        ) {
            return self.fold_tool_witness(attempt, &witness, prepared.1);
        }
        if let Ok(event) =
            crate::observation::structural_json::decode::<RuntimeEvent>(witness.value)
        {
            if matches!(
                event,
                RuntimeEvent::CompactionStarted { .. }
                    | RuntimeEvent::CompactionOperationUpdated { .. }
                    | RuntimeEvent::CompactionChunkAccepted { .. }
                    | RuntimeEvent::CompactionSkipped { .. }
                    | RuntimeEvent::CompactionCancelled { .. }
                    | RuntimeEvent::CompactionCompleted { .. }
                    | RuntimeEvent::CompactionFailed { .. }
            ) {
                return self.fold_compaction_event(Some(attempt), &event);
            }
            if let RuntimeEvent::AttemptCompleted { finish_reason, .. } = event {
                return self.settle_attempt(
                    attempt,
                    RuntimeClientOutcome::Completed {
                        finish_reason,
                        finish_reason_deferred: outcome_source.2,
                        finish_reason_source: outcome_source.3,
                    },
                );
            }
            self.fold_event(attempt, &event)
        } else {
            false
        }
    }

    pub(super) fn fold_request_usage(
        &mut self,
        attempt_id: &AttemptId,
        usage: Option<&crate::model::ModelUsage>,
    ) -> bool {
        if let Some(usage) = usage
            && let Some(attempt) = self.snapshot.attempt.as_mut()
            && attempt.attempt_id.as_ref() == Some(attempt_id)
        {
            attempt.last_usage = Some(usage.clone());
            return true;
        }
        false
    }

    pub(super) fn start_tool_witness(
        &mut self,
        attempt: &AttemptId,
        occurrence: Option<&crate::observation::tool::RuntimeClientToolOccurrence>,
    ) {
        if let Some(occurrence) = occurrence {
            update_stored_tool_slots(&mut self.snapshot, occurrence, |slot| {
                if matches!(slot.state, ForegroundToolState::Assembled { .. }) {
                    slot.state = ForegroundToolState::Running {
                        arguments: arguments_of(&slot.state),
                        progress: None,
                    };
                }
            });
        }
        if let Some(slot) = self
            .snapshot
            .attempt
            .as_mut()
            .filter(|current| current.attempt_id.as_ref() == Some(attempt))
            .and_then(|current| {
                current
                    .foreground
                    .iter_mut()
                    .find(|slot| Some(&slot.occurrence) == occurrence)
            })
            && matches!(slot.state, ForegroundToolState::Assembled { .. })
        {
            slot.state = ForegroundToolState::Running {
                arguments: arguments_of(&slot.state),
                progress: None,
            };
        }
    }

    pub(super) fn fold_tool_witness(
        &mut self,
        attempt: &AttemptId,
        witness: &crate::durable::observation::ObservationEventWitness,
        source: Option<crate::observation::tool::JournalFieldRef>,
    ) -> bool {
        let occurrence = self.tool_display_occurrence();
        if witness.event_kind == "tool_execution_started" {
            self.start_tool_witness(attempt, occurrence.as_ref());
            return true;
        }
        let Some(mut result) = crate::observation::tool::tool_witness_result(witness) else {
            return false;
        };
        let result_source = source;
        if let Some(slot) = self
            .snapshot
            .attempt
            .as_mut()
            .filter(|current| current.attempt_id.as_ref() == Some(attempt))
            .and_then(|current| {
                current
                    .foreground
                    .iter_mut()
                    .find(|slot| Some(&slot.occurrence) == occurrence.as_ref())
            })
        {
            if matches!(slot.state, ForegroundToolState::Settled { .. }) {
                return false;
            }
            if let Some(committed) = &slot.committed_result {
                result.content.clone_from(&committed.content);
                result.artifacts.clone_from(&committed.artifacts);
                result.deliveries.clone_from(&committed.deliveries);
                result.workflow.clone_from(&committed.workflow);
                result.managed_output.clone_from(&committed.managed_output);
            }
            slot.state = ForegroundToolState::Settled {
                arguments: arguments_of(&slot.state),
                result: result.clone(),
            };
            slot.result_source.clone_from(&result_source);
        }
        if let Some(occurrence) = occurrence.as_ref() {
            update_stored_tool_slots(&mut self.snapshot, occurrence, |slot| {
                let mut settled = result.clone();
                if let Some(committed) = &slot.committed_result {
                    settled.content.clone_from(&committed.content);
                    settled.artifacts.clone_from(&committed.artifacts);
                    settled.deliveries.clone_from(&committed.deliveries);
                    settled.workflow.clone_from(&committed.workflow);
                    settled.managed_output.clone_from(&committed.managed_output);
                }
                crate::observation::tool::defer_result(&mut settled);
                slot.state = ForegroundToolState::Settled {
                    arguments: arguments_of(&slot.state),
                    result: settled,
                };
                slot.result_source.clone_from(&result_source);
            });
        }
        true
    }

    #[allow(clippy::too_many_lines, clippy::match_same_arms)]
    pub(super) fn fold_event(&mut self, attempt_id: &AttemptId, event: &RuntimeEvent) -> bool {
        match event {
            RuntimeEvent::ToolCallRequested { .. } => false,
            RuntimeEvent::ModelRequestStarted {
                owner: crate::model::snapshot::ModelRequestOwner::Auxiliary { .. },
                ..
            }
            | RuntimeEvent::ModelRequestCompleted {
                owner: crate::model::snapshot::ModelRequestOwner::Auxiliary { .. },
                ..
            }
            | RuntimeEvent::ModelRequestFailed {
                owner: crate::model::snapshot::ModelRequestOwner::Auxiliary { .. },
                ..
            }
            | RuntimeEvent::AuxiliaryCallStarted { .. }
            | RuntimeEvent::AuxiliaryCallSettled { .. }
            | RuntimeEvent::AuxiliaryRetryScheduled { .. } => false,
            RuntimeEvent::AttemptStarted { .. } => {
                let model = self.frozen_attempt_model(attempt_id);
                let execution_settings = self.frozen_execution_settings(attempt_id);
                self.snapshot.attempt = (Some(RuntimeClientAttempt {
                    attempt_id: Some(attempt_id.clone()),
                    attempt_id_source: None,
                    phase: RuntimeClientAttemptPhase::Running,
                    turn: 0,
                    last_usage: None,
                    in_flight: None,
                    foreground: Vec::new(),
                    model: model.clone(),
                    execution_settings: execution_settings.clone(),
                }))
                .into();
                true
            }
            RuntimeEvent::AttemptCompleted { finish_reason, .. } => self.settle_attempt(
                attempt_id,
                RuntimeClientOutcome::Completed {
                    finish_reason_deferred: false,
                    finish_reason_source: None,
                    finish_reason: finish_reason.clone(),
                },
            ),
            RuntimeEvent::AttemptCancelled { reason, .. } => self.settle_attempt(
                attempt_id,
                RuntimeClientOutcome::Cancelled { reason: *reason },
            ),
            RuntimeEvent::AttemptTimedOut { .. } => {
                self.settle_attempt(attempt_id, RuntimeClientOutcome::TimedOut)
            }
            RuntimeEvent::AttemptLimitExceeded { limit, .. } => self.settle_attempt(
                attempt_id,
                RuntimeClientOutcome::LimitExceeded { limit: *limit },
            ),
            RuntimeEvent::AttemptFailed { error, .. } => self.settle_attempt(
                attempt_id,
                RuntimeClientOutcome::Failed {
                    error_deferred: false,
                    error_source: None,
                    error: client_failure(error),
                },
            ),
            RuntimeEvent::TurnStarted => {
                if let Some(attempt) = self.snapshot.attempt.as_mut()
                    && attempt.attempt_id.as_ref() == Some(attempt_id)
                {
                    attempt.turn = attempt.turn.saturating_add(1);
                    return true;
                }
                false
            }
            RuntimeEvent::TurnCompleted
            | RuntimeEvent::ModelRequestStarted { .. }
            | RuntimeEvent::ModelRequestFailed { .. }
            | RuntimeEvent::ModelRetryScheduled { .. } => false,
            RuntimeEvent::ContextContributionEmitted { .. } => false,
            RuntimeEvent::ModelRequestCompleted { usage, .. } => {
                self.fold_request_usage(attempt_id, usage.as_ref())
            }
            RuntimeEvent::AssistantMessageCommitted { .. }
            | RuntimeEvent::ToolMessageCommitted { .. } => false,
            RuntimeEvent::InboundTurnAdopted { .. } => false,
            RuntimeEvent::ToolExecutionStarted {
                tool_call_id,
                tool_id: _,
            } => {
                if let Some(attempt) = self.snapshot.attempt.as_mut()
                    && attempt.attempt_id.as_ref() == Some(attempt_id)
                    && let Some(slot) = foreground_slot_for_event(
                        &mut attempt.foreground,
                        tool_call_id,
                        self.tool_occurrence.as_ref(),
                    )
                    && matches!(&slot.state, ForegroundToolState::Assembled { .. })
                {
                    slot.state = ForegroundToolState::Running {
                        arguments: arguments_of(&slot.state),
                        progress: None,
                    };
                }
                true
            }
            RuntimeEvent::ToolExecutionProgress {
                tool_call_id,
                tool_id: _,
                execution_id,
                progress,
            } => {
                if execution_id.is_some() {
                    return false;
                }
                if let Some(attempt) = self.snapshot.attempt.as_mut()
                    && attempt.attempt_id.as_ref() == Some(attempt_id)
                    && let Some(slot) = foreground_slot_for_event(
                        &mut attempt.foreground,
                        tool_call_id,
                        self.tool_occurrence.as_ref(),
                    )
                    && let ForegroundToolState::Running { arguments, .. } = &slot.state
                {
                    slot.state = ForegroundToolState::Running {
                        arguments: arguments.clone(),
                        progress: Some(progress.clone()),
                    };
                }
                true
            }
            RuntimeEvent::ToolExecutionDeadlineFired { .. }
            | RuntimeEvent::ToolExecutionCancellationRequested { .. }
            | RuntimeEvent::ToolExecutionSettlementObserved { .. }
            | RuntimeEvent::ToolExecutionSettlementControlFailed { .. } => false,
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id,
                tool_id: _,
                result,
            } => {
                self.settle_foreground(attempt_id, tool_call_id, None, result)
                    != ForegroundSettlement::AlreadySettled
            }
            RuntimeEvent::ToolExecutionFailed {
                tool_call_id,
                tool_id: _,
                error,
            } => {
                let result = ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Failed {
                        error: error.clone(),
                    },
                    content: Vec::new(),
                    duration_ms: 0,
                    exit_code: None,
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                };
                self.settle_foreground(attempt_id, tool_call_id, None, &result)
                    != ForegroundSettlement::AlreadySettled
            }
            RuntimeEvent::CompactionStarted { .. }
            | RuntimeEvent::CompactionOperationUpdated { .. }
            | RuntimeEvent::CompactionChunkAccepted { .. }
            | RuntimeEvent::CompactionSkipped { .. }
            | RuntimeEvent::CompactionCancelled { .. }
            | RuntimeEvent::CompactionCompleted { .. }
            | RuntimeEvent::CompactionFailed { .. } => {
                self.fold_compaction_event(Some(attempt_id), event)
            }
            RuntimeEvent::BackgroundExecutionCommitted { .. }
            | RuntimeEvent::BackgroundTerminalPublished { .. }
            | RuntimeEvent::AgentActivationAdmission { .. }
            | RuntimeEvent::SubagentOwnershipCommitted { .. }
            | RuntimeEvent::SubagentTerminalPublished { .. }
            | RuntimeEvent::SubagentTerminalSettled { .. }
            | RuntimeEvent::SubagentPhysicalSettlementProven { .. } => false,
            RuntimeEvent::InteractionRequested { .. } | RuntimeEvent::InteractionSettled { .. } => {
                false
            }
            RuntimeEvent::Goal { .. } => false,
            RuntimeEvent::HookStopBoundary { .. }
            | RuntimeEvent::HookRunStarted { .. }
            | RuntimeEvent::HookRunSettled { .. }
            | RuntimeEvent::ConfigurationApplied { .. } => false,
            RuntimeEvent::WorkflowDeliveryCommitted { .. }
            | RuntimeEvent::WorkflowStarted { .. }
            | RuntimeEvent::WorkflowBlockStarted { .. }
            | RuntimeEvent::WorkflowBlockSettled { .. }
            | RuntimeEvent::WorkflowLoopIterationAdmitted { .. }
            | RuntimeEvent::WorkflowLoopIterationSettled { .. }
            | RuntimeEvent::WorkflowLoopExited { .. }
            | RuntimeEvent::NativeToolInvocation { .. }
            | RuntimeEvent::WorkflowNodeStarted { .. }
            | RuntimeEvent::WorkflowNodeInputRecorded { .. }
            | RuntimeEvent::WorkflowNodeOutputRecorded { .. }
            | RuntimeEvent::WorkflowNodeWaiting { .. }
            | RuntimeEvent::WorkflowNodeSettled { .. }
            | RuntimeEvent::WorkflowAgentAdmitted { .. }
            | RuntimeEvent::WorkflowAgentOutputCommitted { .. }
            | RuntimeEvent::WorkflowBranchSelected { .. }
            | RuntimeEvent::WorkflowCompleted { .. }
            | RuntimeEvent::WorkflowFailed { .. }
            | RuntimeEvent::WorkflowCancelled { .. } => false,
        }
    }

    pub(super) fn tool_display_occurrence(
        &self,
    ) -> Option<crate::observation::tool::RuntimeClientToolOccurrence> {
        let native = self.tool_occurrence.as_ref()?;
        Some(crate::observation::tool::RuntimeClientToolOccurrence {
            locator: crate::observation::content::CanonicalContentLocator::ByLedgerPosition {
                position: native.ledger_position,
            },
            block_index: native.block_index,
        })
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn fold_compaction_event(
        &mut self,
        attempt_id: Option<&AttemptId>,
        event: &RuntimeEvent,
    ) -> bool {
        match event {
            RuntimeEvent::CompactionOperationUpdated { status } => {
                if attempt_id.is_some() || status.validate().is_err() {
                    return false;
                }
                let operations = &mut self.snapshot.context.compaction_operations;
                if let Some(existing) = operations.iter_mut().find(|entry| {
                    entry.status.operation_id == status.operation_id
                        && entry.status.admission_generation == status.admission_generation
                }) {
                    use crate::context::operation::CompactionOperationPhase as Phase;
                    if existing.status.phase.is_terminal()
                        || status.accepted_fragments < existing.status.accepted_fragments
                        || matches!(existing.status.phase, Phase::Ready)
                            && matches!(status.phase, Phase::Generating | Phase::Retrying)
                        || existing.status.triggering_attempt_id != status.triggering_attempt_id
                        || existing.status == *status
                    {
                        return false;
                    }
                    existing.status = status.clone();
                    existing.live = !status.phase.is_terminal();
                } else {
                    if operations.iter().any(|entry| {
                        entry.status.admission_generation >= status.admission_generation
                            || entry.status.operation_id == status.operation_id
                    }) {
                        return false;
                    }
                    if operations.len() == 2 {
                        operations.remove(0);
                    }
                    operations.push(super::super::snapshot::RuntimeClientCompactionOperation {
                        status: status.clone(),
                        live: !status.phase.is_terminal(),
                    });
                }
                true
            }
            RuntimeEvent::CompactionStarted { operation_id, mode } => {
                if *mode == crate::context::operation::CompactionMode::Proactive {
                    return false;
                }
                if self.snapshot.context.compaction_in_progress
                    && self
                        .snapshot
                        .context
                        .compaction_progress
                        .as_ref()
                        .is_some_and(|progress| &progress.operation_id == operation_id)
                {
                    return false;
                }
                self.snapshot.context.compaction_progress =
                    Some(super::super::snapshot::RuntimeClientCompactionProgress {
                        operation_id: operation_id.clone(),
                        mode: *mode,
                        accepted_fragments: 0,
                        source_manifest: None,
                        generation: None,
                    });
                self.snapshot.context.compaction_error = None;
                self.snapshot.context.compaction_in_progress = true;
                true
            }
            RuntimeEvent::CompactionChunkAccepted {
                operation_id,
                accepted_fragments,
                source_manifest,
                generation,
            } => {
                let context = &mut *self.snapshot.context;
                let Some(progress) = &mut context.compaction_progress else {
                    return false;
                };
                if !context.compaction_in_progress
                    || &progress.operation_id != operation_id
                    || crate::durable::auxiliary::validate_compaction_advance(
                        progress.accepted_fragments,
                        progress.source_manifest.as_ref(),
                        *accepted_fragments,
                        source_manifest,
                    )
                    .is_err()
                {
                    return false;
                }
                progress.accepted_fragments = *accepted_fragments;
                progress.source_manifest = Some(source_manifest.clone());
                progress.generation.clone_from(generation);
                true
            }
            RuntimeEvent::CompactionSkipped { operation_id } => {
                if self
                    .snapshot
                    .context
                    .compaction_progress
                    .as_ref()
                    .is_some_and(|progress| &progress.operation_id != operation_id)
                {
                    return false;
                }
                self.snapshot.context.compaction_progress = None;
                self.snapshot.context.compaction_error = None;
                self.snapshot.context.compaction_in_progress = false;
                true
            }
            RuntimeEvent::CompactionCancelled { operation_id } => {
                if self
                    .snapshot
                    .context
                    .compaction_progress
                    .as_ref()
                    .is_some_and(|progress| &progress.operation_id != operation_id)
                {
                    return false;
                }
                self.snapshot.context.compaction_progress = None;
                self.snapshot.context.compaction_error = None;
                self.snapshot.context.compaction_in_progress = false;
                true
            }
            RuntimeEvent::CompactionFailed {
                operation_id,
                error,
            } => {
                if self
                    .snapshot
                    .context
                    .compaction_progress
                    .as_ref()
                    .is_some_and(|progress| &progress.operation_id != operation_id)
                {
                    return false;
                }
                self.snapshot.context.compaction_progress = None;
                self.snapshot.context.compaction_error = Some(error.clone());
                self.snapshot.context.compaction_in_progress = false;
                true
            }
            #[cfg(test)]
            RuntimeEvent::CompactionCompleted {
                operation_id,
                generation,
                checkpoint_id,
                activation_id,
                tokens_before,
                estimated_tokens_after,
                occupancy,
                ..
            } => self.fold_compaction_completed(
                &RuntimeClientCompactionView {
                    operation_id: operation_id.clone(),
                    generation: *generation,
                    checkpoint_id: checkpoint_id.clone(),
                    activation_id: *activation_id,
                    tokens_before: *tokens_before,
                    estimated_tokens_after: *estimated_tokens_after,
                },
                occupancy
                    .as_ref()
                    .map(|value| {
                        crate::observation::occupancy::RuntimeClientContextOccupancy::from_native(
                            value, None,
                        )
                    })
                    .as_ref(),
            ),
            _ => unreachable!("only compaction events enter the compaction fold"),
        }
    }

    pub(super) fn fold_compaction_reading(
        &mut self,
        reading: &crate::durable::observation::OccupancyObservation,
    ) -> bool {
        self.snapshot.context.projection_head = Some(reading.projection_head.clone());
        self.fold_compaction_completed(&reading.compaction, reading.value.as_ref())
    }

    pub(super) fn fold_compaction_completed(
        &mut self,
        compaction: &RuntimeClientCompactionView,
        occupancy: Option<&crate::observation::occupancy::RuntimeClientContextOccupancy>,
    ) -> bool {
        if self
            .snapshot
            .context
            .compaction_progress
            .as_ref()
            .is_some_and(|progress| progress.operation_id == compaction.operation_id)
        {
            self.snapshot.context.compaction_in_progress = false;
            self.snapshot.context.compaction_progress = None;
        }
        if self
            .snapshot
            .context
            .latest_compaction
            .as_ref()
            .is_some_and(|latest| {
                latest.operation_id == compaction.operation_id
                    && latest.generation == compaction.generation
            })
        {
            return false;
        }
        self.snapshot.context.compaction_error = None;
        self.snapshot.context.occupancy = occupancy.cloned();
        self.snapshot.context.compaction_count = self
            .snapshot
            .context
            .compaction_count
            .checked_add(1)
            .expect("Runtime Client compaction count cannot overflow");
        self.snapshot.context.latest_compaction = Some(compaction.clone());
        true
    }

    pub(super) fn settle_attempt(
        &mut self,
        attempt_id: &AttemptId,
        outcome: RuntimeClientOutcome,
    ) -> bool {
        if let Some(attempt) = self.snapshot.attempt.as_mut()
            && attempt.attempt_id.as_ref() == Some(attempt_id)
        {
            attempt.phase = RuntimeClientAttemptPhase::Settled { outcome };
            self.snapshot.context.compaction_in_progress = false;
            self.snapshot.context.compaction_progress = None;
        }
        true
    }

    pub(super) fn ensure_attempt(&mut self, attempt_id: &AttemptId) {
        if self
            .snapshot
            .attempt
            .as_ref()
            .is_none_or(|attempt| attempt.attempt_id.as_ref() != Some(attempt_id))
        {
            let model = self.frozen_attempt_model(attempt_id);
            self.snapshot.attempt = (Some(RuntimeClientAttempt {
                attempt_id: Some(attempt_id.clone()),
                attempt_id_source: None,
                phase: RuntimeClientAttemptPhase::Running,
                turn: 0,
                last_usage: None,
                in_flight: None,
                foreground: Vec::new(),
                model,
                execution_settings: None,
            }))
            .into();
        }
    }

    pub(super) fn frozen_execution_settings(
        &self,
        attempt_id: &AttemptId,
    ) -> Option<super::super::settings::AdmittedSettings> {
        self.snapshot
            .attempt
            .as_ref()
            .filter(|attempt| attempt.attempt_id.as_ref() == Some(attempt_id))
            .and_then(|attempt| attempt.execution_settings.owned())
    }

    pub(super) fn frozen_attempt_model(
        &self,
        attempt_id: &AttemptId,
    ) -> Option<Box<AttemptModelView>> {
        match self
            .snapshot
            .attempt
            .as_ref()
            .filter(|attempt| attempt.attempt_id.as_ref() == Some(attempt_id))
        {
            Some(attempt) => attempt.model.owned(),
            None => None,
        }
    }

    pub(super) fn install_todo_head(&mut self, todos: &crate::durable::NativeTodoObservation) {
        self.snapshot.todos = (Some(todos.snapshot.clone())).into();
        self.source_frontiers.insert(
            "todos.todos".into(),
            crate::observation::cut::CollectionFrontier {
                domain: "todos.todos".into(),
                revision: todos.source_ledger_position,
                total: todos.total,
                loaded: todos.loaded,
                next_offset: todos.next_offset,
            },
        );
    }
}

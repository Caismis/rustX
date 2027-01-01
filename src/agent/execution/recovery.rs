use super::compaction::{CompactionInput, CompactionNeed, CompactionOutcome};
use super::request::{FrozenLogicalInput, PreparedModelTurn};
use super::start::StartedModelTurn;
use super::terminal::Terminal;
use super::{AgentExecution, MAX_SEMANTIC_CORRECTIVE_GENERATIONS_PER_LOGICAL_STEP};
use crate::context::engine::EstimateCorrection;
use rustx_events::types::{AttemptFailure, ModelRetryRecovery};
use rustx_host::assembly::ModelEventAssembler;
use rustx_model::context::error::{ContextError, ContextErrorKind};
use rustx_model::error::{ModelError, ModelErrorKind};
use rustx_model::generation::GenerationFailure;
use rustx_session::work::Rebuild;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SemanticGenerationAnomaly {
    MalformedToolProposal,
    Degenerated,
    BudgetExceeded,
}

impl SemanticGenerationAnomaly {
    pub(super) fn classify(error: &ModelError) -> Option<Self> {
        match error.kind {
            ModelErrorKind::MalformedToolProposal => Some(Self::MalformedToolProposal),
            ModelErrorKind::GenerationDegenerated => Some(Self::Degenerated),
            ModelErrorKind::GenerationBudgetExceeded => Some(Self::BudgetExceeded),
            _ => None,
        }
    }

    pub(super) const fn instruction(self) -> &'static str {
        match self {
            Self::MalformedToolProposal => {
                "The previous response did not produce a structurally valid tool call \
                 and was discarded. Regenerate this step: to call a tool, emit one \
                 structured tool call with a declared tool name and complete JSON \
                 arguments; otherwise answer without calling a tool."
            }
            Self::Degenerated => {
                "The previous response repeated itself and was discarded before it \
                 was used. Regenerate this step: answer once, directly, and do not \
                 restate the same sentence or the same reasoning again."
            }
            Self::BudgetExceeded => {
                "The previous response did not finish within this step's generation \
                 budget and was discarded. Regenerate this step: think briefly, then \
                 answer completely and concisely within the limit."
            }
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct SemanticGenerationRecovery {
    pub(super) corrective_generations: u32,
    pub(super) pending_hint: Option<CorrectiveHint>,
}

#[derive(Debug, Clone)]
pub(super) struct CorrectiveHint {
    pub(super) anomaly: SemanticGenerationAnomaly,
    pub(super) reason: String,
}

impl SemanticGenerationRecovery {
    /// Authorizes the corrective generation of one semantic anomaly, if the
    /// step's budget still allows it, and takes ownership of its hint.
    ///
    /// The reason is already bounded at its construction boundary: a
    /// malformed-proposal diagnostic is bounded by the model layer (see
    /// [`rustx_model::error::MAX_MALFORMED_TOOL_PROPOSAL_MESSAGE_BYTES`]) and a
    /// generation-safety diagnostic is rendered from a typed all-numeric
    /// fact and can never carry provider output at all. There is one owner
    /// of each bound, and it is not this loop.
    pub(super) fn authorize(&mut self, anomaly: SemanticGenerationAnomaly, reason: String) -> bool {
        if self.corrective_generations >= MAX_SEMANTIC_CORRECTIVE_GENERATIONS_PER_LOGICAL_STEP {
            return false;
        }
        self.corrective_generations += 1;
        self.pending_hint = Some(CorrectiveHint { anomaly, reason });
        true
    }

    pub(super) const fn pending_hint(&self) -> Option<&CorrectiveHint> {
        self.pending_hint.as_ref()
    }

    pub(super) fn resolve(&mut self) {
        self.pending_hint = None;
    }
}

impl FrozenLogicalInput {
    pub(super) fn next_retry_number(&self) -> u32 {
        self.snapshot
            .identity
            .retry_number
            .checked_add(1)
            .expect("actual request ordinal cannot overflow")
    }
}

impl AgentExecution<'_> {
    pub(super) async fn resume_request(
        &mut self,
        retry: rustx_session::claim::GenerationResume,
    ) -> Result<StartedModelTurn, Terminal> {
        use rustx_session::claim::GenerationAction;
        use rustx_session::work::DeferredPoll;

        if let GenerationAction::Stop(handle) = retry.action {
            if self.validate_recovered_binding(&retry.snapshot).is_ok() {
                self.logical_step.deferred = Some(DeferredPoll::Fetching(handle));
            }
            return Err(Terminal::Cancelled {
                reason: rustx_transcript::runtime::types::CancellationReason::UserRequested,
            });
        }
        self.validate_recovered_binding(&retry.snapshot)?;
        self.logical_step.max_retries = retry.snapshot.max_retries.unwrap_or(0);
        self.logical_step.transient_retries = retry.snapshot.transient_retries;
        self.logical_step.overflow_retries = retry.snapshot.overflow_retries;
        self.logical_step
            .frozen_workflow_feedback
            .clone_from(&retry.snapshot.workflow_feedback);
        self.logical_step.context_ids = retry
            .snapshot
            .contributions
            .iter()
            .map(|entry| entry.message_id.clone())
            .collect();
        self.logical_step.accepted_context = Some(crate::context::AcceptedContext::from_request(
            &retry.snapshot,
        ));
        if let Some(error) = retry.correction {
            let Some(anomaly) = SemanticGenerationAnomaly::classify(&error) else {
                return Err(self.durable_failure_terminal(
                    "restore corrective instruction",
                    &"invalid correction source",
                ));
            };
            self.logical_step
                .semantic_recovery
                .authorize(anomaly, error.message);
        }
        match retry.action {
            GenerationAction::Rebuild { stage, poll } => {
                self.logical_step.deferred = poll.map(DeferredPoll::Fetching);
                let input = self.restore_frozen_input(*retry.snapshot)?;
                self.measurements.last_request_estimated_input = Some(input.estimated_input);
                self.logical_step.current_input = Some(Box::new(input));
                self.rebuild_request(stage).await
            }
            GenerationAction::Stop(_) => unreachable!("user stop already settled"),
            GenerationAction::Cancel(handle) => {
                self.logical_step.deferred = Some(DeferredPoll::Fetching(handle));
                Err(Terminal::Failed {
                    failure: AttemptFailure::Runtime {
                        error: rustx_transcript::runtime::types::RuntimeError::RestartInterrupted {
                            message:
                                "Interrupted while fetching a deferred answer. No retries remain."
                                    .into(),
                        },
                    },
                })
            }
            GenerationAction::Poll { handle, due_ms } => {
                self.logical_step.deferred = Some(DeferredPoll::Waiting { handle, due_ms });
                let input = self.restore_frozen_input(*retry.snapshot)?;
                let started = self.install_input(input, None);
                Ok(started)
            }
            GenerationAction::Retry { wait, poll } => {
                self.logical_step.deferred = poll.map(DeferredPoll::Fetching);
                self.wait_for_provider(wait.due_ms).await?;
                let input = self.restore_frozen_input(*retry.snapshot)?;
                self.logical_step.transient_retries += 1;
                let retry_number = input.next_retry_number();
                self.logical_step.current_input = Some(Box::new(input));
                self.retry_frozen_model_turn(retry_number, wait.delay_ms)
            }
        }
    }

    pub(super) async fn wait_for_provider(&self, due_ms: i64) -> Result<(), Terminal> {
        wait_for_due(
            due_ms,
            || chrono::Utc::now().timestamp_millis(),
            |remaining| {
                self.wait_for_retry_backoff(
                    self.monotonic_clock.now_millis().saturating_add(remaining),
                )
            },
        )
        .await?;
        if self.cancellation.is_cancelled() {
            return Err(self.cancelled_terminal());
        }
        Ok(())
    }

    pub(super) fn retry_frozen_model_turn(
        &mut self,
        request_ordinal: u32,
        retry_delay_ms: u64,
    ) -> Result<StartedModelTurn, Terminal> {
        let input = *self.logical_step.current_input.take().ok_or_else(|| {
            Self::context_failure_terminal(&ContextError::new(
                ContextErrorKind::Internal,
                "retry has no current frozen input",
            ))
        })?;
        let mut snapshot = input.snapshot;
        snapshot.identity.retry_number = request_ordinal;
        snapshot.retry_delay_ms = Some(retry_delay_ms);
        snapshot.request_id = snapshot.identity.request_id();
        snapshot.provisional_message_id = snapshot.identity.provisional_message_id();
        snapshot
            .tool_associations
            .rebind_request(&snapshot.request_id);
        snapshot.request_context_ids.clear();
        let prepared = PreparedModelTurn {
            #[cfg(feature = "issue-387-profile")]
            adapter_input_profile: input.adapter_input_profile,
            context: rustx_session::working_set::PreparedCanonicalBatch::default(),
            snapshot,
            request: input.request,
            anchor: input.anchor,
            request_identity: input.request_identity,
            estimated_input: input.estimated_input,
        };
        let started = self
            .start_model_turn(prepared)?
            .expect("a retry has no staged inbound admission");
        Ok(started)
    }

    async fn start_recovered_model_turn(
        &mut self,
        request_ordinal: u32,
    ) -> Result<StartedModelTurn, Terminal> {
        loop {
            let context = self.pending_context()?;
            let selected = self.select_turn_input(&context)?;
            let staged = self.stage_model_turn(request_ordinal, selected).await?;
            let prepared = self.finalize_model_turn(context, staged)?;
            if let Some(started) = self.start_model_turn(prepared)? {
                return Ok(started);
            }
            let mut accepted = self
                .logical_step
                .accepted_context
                .clone()
                .expect("staged recovery context");
            self.context_runtime
                .assembly
                .restore_status(&mut accepted, self.conversation.snapshot())
                .map_err(|error| {
                    Self::context_failure_terminal(&ContextError::new(
                        ContextErrorKind::CannotFit,
                        error.to_string(),
                    ))
                })?;
            self.stage_accepted_context(&mut accepted);
            self.install_compaction_context(accepted);
        }
    }

    pub(super) async fn rebuild_request(
        &mut self,
        stage: Rebuild<Box<ModelError>>,
    ) -> Result<StartedModelTurn, Terminal> {
        self.cancel_deferred().await;
        if self.cancellation.is_cancelled() {
            return Err(self.cancelled_terminal());
        }
        let input = self
            .logical_step
            .current_input
            .as_ref()
            .expect("retry owns a frozen request");
        let retry_number = input.next_retry_number();
        let failed_request_id = input.snapshot.request_id.clone();
        if !matches!(stage, Rebuild::Corrective) {
            self.logical_step.overflow_retries += 1;
            let scheduled = matches!(stage, Rebuild::Prepared);
            if let Rebuild::Compact(error) = stage {
                self.compact_overflow(&error).await?;
            } else {
                let (context, _) = self
                    .prepare_compacted_context(true)
                    .map_err(|error| Self::context_failure_terminal(&error))?;
                self.install_compaction_context(context);
            }
            if self.cancellation.is_cancelled() {
                return Err(self.cancelled_terminal());
            }
            if !scheduled {
                self.advance_turn(rustx_session::TurnStep::Retry {
                    failed_request_id,
                    retry_number,
                    retry_delay_ms: None,
                    recovery: ModelRetryRecovery::ContextOverflowCompact,
                    retry_index: self.logical_step.overflow_retries,
                    retry_max: super::MAX_CONTEXT_OVERFLOW_RETRIES_PER_MODEL_TURN,
                });
                if let Some(terminal) = self.durable_failure_terminal_from_state() {
                    return Err(terminal);
                }
            }
        }
        self.start_recovered_model_turn(retry_number).await
    }

    async fn compact_overflow(&mut self, overflow_error: &ModelError) -> Result<(), Terminal> {
        let (estimated_input, request) = self
            .logical_step
            .current_input
            .as_ref()
            .map(|input| (input.estimated_input, input.request.input().clone()))
            .ok_or_else(|| {
                Self::context_failure_terminal(&ContextError::new(
                    ContextErrorKind::Internal,
                    "overflow recovery has no frozen primary request",
                ))
            })?;
        let must_cover = self.continuation_owner.clone();
        let fresh = self.pending_fresh_inbound.clone();
        let estimate_correction = self
            .measurements
            .last_request_estimated_input
            .and_then(|estimated| {
                overflow_error
                    .context_overflow
                    .and_then(|report| report.reported_input_tokens)
                    .and_then(|observed| EstimateCorrection::new(estimated, observed))
            })
            .unwrap_or(EstimateCorrection::UNQUANTIFIED);
        let compaction_input = CompactionInput {
            request: &request,
            estimated_input,
        };
        self.logical_step.deferred_compaction = None;
        let joined = self
            .wait_for_background_compaction(&compaction_input, Some(estimate_correction))
            .await?;
        if !joined {
            match self
                .perform_bounded_compaction(
                    must_cover.as_ref(),
                    fresh.as_ref(),
                    &compaction_input,
                    Some(overflow_error),
                    Some(estimate_correction),
                    CompactionNeed::Mandatory,
                )
                .await
            {
                Ok(CompactionOutcome::Committed) => {}
                Ok(CompactionOutcome::Deferred) => {
                    return Err(Self::context_failure_terminal(&ContextError::new(
                        ContextErrorKind::Internal,
                        "mandatory overflow compaction was unexpectedly deferred",
                    )));
                }
                Ok(CompactionOutcome::Retry) => unreachable!("bounded compaction consumes retries"),
                Err(terminal) => return Err(terminal),
            }
        }
        Ok(())
    }

    pub(super) fn settle_generation_anomaly(
        &mut self,
        assembler: &ModelEventAssembler,
        failure: GenerationFailure,
    ) -> Result<super::stream::StreamTerminal, Terminal> {
        let result =
            self.settle_model_request_failure(assembler, ModelError::generation_failure(failure))?;
        #[cfg(test)]
        if let Some(pause) = self
            .pauses
            .generation_anomaly_pause
            .lock()
            .expect("generation anomaly pause lock")
            .as_ref()
        {
            pause.park();
        }
        Ok(result)
    }

    /// Waits for a retry deadline in the runtime-owned monotonic clock. The
    /// deadline is captured by the caller before the schedule commits, so the
    /// durable `ModelRetryScheduled` and the backoff deadline are one atomic
    /// fact. The cancellation branch is intentionally biased so an already
    /// observable cancellation wins before the clock can authorize another
    /// request.
    pub(super) async fn wait_for_retry_backoff(&self, deadline_ms: u64) -> Result<(), Terminal> {
        let expiry = self.logical_step.activation.as_ref().map(|budget| {
            let remaining = (budget.expires_at - chrono::Utc::now())
                .to_std()
                .unwrap_or_default();
            self.monotonic_clock
                .now_millis()
                .saturating_add(u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX))
        });
        let wake = expiry.map_or(deadline_ms, |due| due.min(deadline_ms));
        tokio::select! {
            biased;
            () = self.cancellation.cancelled() => Err(self.cancelled_terminal()),
            () = self.monotonic_clock.wait_until_millis(wake) => {
                if Some(wake) == expiry {
                    Err(Terminal::Cancelled {reason: rustx_transcript::runtime::types::CancellationReason::SubagentExecutionDeadlineExceeded})
                } else {
                    Ok(())
                }
            },
        }
    }
}

async fn wait_for_due<E, F: Future<Output = Result<(), E>>>(
    due_ms: i64,
    mut now: impl FnMut() -> i64,
    mut sleep: impl FnMut(u64) -> F,
) -> Result<(), E> {
    loop {
        let sample = now();
        let rustx_kernel::Wake::SleepUntil(at) =
            rustx_kernel::wake(false, false, Some(due_ms), sample)
        else {
            return Ok(());
        };
        sleep(at.abs_diff(sample)).await?;
    }
}

#[cfg(test)]
mod tests;

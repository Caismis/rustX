use super::compaction::{CompactionInput, CompactionNeed, CompactionOutcome};
use super::request::PreparedModelTurn;
use super::stream::ModelInvocation;
use super::terminal::Terminal;
use super::{
    AgentExecution, MAX_MODEL_RETRY_DELAY_MS, MAX_SEMANTIC_CORRECTIVE_GENERATIONS_PER_LOGICAL_STEP,
};
use crate::context::engine::EstimateCorrection;
use crate::context::error::{ContextError, ContextErrorKind};
use crate::events::types::{AttemptFailure, ModelRetryRecovery, RuntimeEvent};
use crate::model::assembly::ModelEventAssembler;
use crate::model::error::{ModelError, ModelErrorKind};
use crate::model::generation::GenerationFailure;
use crate::runtime::identity::RequestId;

#[cfg(verus_only)]
use vstd::prelude::*;

#[cfg_attr(verus_only, verus_spec(next => ensures
    next.is_some() == (used < limit),
    next.is_some() ==> next.unwrap() == used + 1 && next.unwrap() <= limit,
))]
pub(super) fn retry_index(used: u32, limit: u32) -> Option<u32> {
    if used < limit { Some(used + 1) } else { None }
}

#[must_use]
pub(super) fn transient_retry_delay_ms(retry_count: u32, retry_after_ms: Option<u64>) -> u64 {
    retry_after_ms.map_or_else(
        || {
            2_000_u64
                .saturating_mul(1_u64 << retry_count.saturating_sub(1).min(2))
                .min(MAX_MODEL_RETRY_DELAY_MS)
        },
        |hint| hint.min(MAX_MODEL_RETRY_DELAY_MS),
    )
}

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
    corrective_generations: u32,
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
    /// [`crate::model::MAX_MALFORMED_TOOL_PROPOSAL_MESSAGE_BYTES`]) and a
    /// generation-safety diagnostic is rendered from a typed all-numeric
    /// fact and can never carry provider output at all. There is one owner
    /// of each bound, and it is not this loop.
    pub(super) fn authorize(&mut self, anomaly: SemanticGenerationAnomaly, reason: String) -> bool {
        let Some(next) = retry_index(
            self.corrective_generations,
            MAX_SEMANTIC_CORRECTIVE_GENERATIONS_PER_LOGICAL_STEP,
        ) else {
            return false;
        };
        self.corrective_generations = next;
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

impl AgentExecution<'_> {
    pub(super) async fn retry_frozen_model_turn(
        &mut self,
        request_ordinal: u32,
        retry_delay_ms: u64,
        next_request_ordinal: &mut u32,
    ) -> Result<ModelInvocation, Terminal> {
        let input = *self
            .logical_step
            .current_input
            .as_ref()
            .ok_or_else(|| {
                Self::context_failure_terminal(&ContextError::new(
                    ContextErrorKind::Internal,
                    "retry has no current frozen input",
                ))
            })?
            .clone();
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
            context: Vec::new(),
            snapshot,
            request: input.request,
            anchor: input.anchor,
            request_identity: input.request_identity,
            estimated_input: input.estimated_input,
        };
        let started = self
            .start_actual_model_request(prepared, next_request_ordinal)?
            .expect("a retry has no staged inbound admission");
        self.consume_invocation(started).await
    }

    async fn start_recovered_model_turn(
        &mut self,
        request_ordinal: u32,
        next_request_ordinal: &mut u32,
    ) -> Result<ModelInvocation, Terminal> {
        loop {
            let context = self.pending_context()?;
            let staged = self.stage_model_turn(request_ordinal, &context)?;
            let prepared = self.finalize_model_turn(&context, staged)?;
            if let Some(started) =
                self.start_actual_model_request(prepared, next_request_ordinal)?
            {
                return self.consume_invocation(started).await;
            }
            let mut accepted = self
                .logical_step
                .accepted_context
                .clone()
                .expect("staged recovery context");
            self.context_runtime
                .assembly
                .restore_status(&mut accepted, self.conversation.freeze_active_surface())
                .map_err(|error| {
                    Self::context_failure_terminal(&ContextError::new(
                        ContextErrorKind::CannotFit,
                        error.to_string(),
                    ))
                })?;
            self.stage_accepted_context(&mut accepted)
                .map_err(|error| {
                    Self::context_failure_terminal(&ContextError::new(
                        ContextErrorKind::Internal,
                        error.to_string(),
                    ))
                })?;
            self.install_compaction_context(accepted);
        }
    }

    /// The first actual request of the corrective generation authorized by
    /// one semantic generation anomaly.
    ///
    /// The failed physical generation is noncanonical and is discarded
    /// whole: its assembler, its provisional Assistant identity, its
    /// provisional content, and any provider continuation state it carried
    /// are dropped with the failed [`ModelInvocation`], so no rejected
    /// Assistant message, orphan canonical `ToolCall`, `ToolResult`, or
    /// provider continuation fragment can survive into the next request. The
    /// only thing that crosses into the corrective generation is one bounded
    /// provider-independent corrective hint, already installed on the
    /// step-owned [`SemanticGenerationRecovery`] by the caller.
    ///
    /// This is one actual request of the *same* logical step, not a new
    /// semantic decision: it reuses the frozen accepted context, freezes its
    /// own Request Snapshot, and passes through the same
    /// cancellation-vs-start arbitration as every other model request.
    /// Cancellation observable before it begins wins, so a remaining budget
    /// never authorizes another provider request after cancellation.
    ///
    /// If this request fails transiently, or overflows the context window,
    /// the ordinary recovery paths produce further actual requests of this
    /// same corrective generation. They do not re-enter this function and
    /// they do not touch the recovery state, so each of them carries the
    /// identical corrective hint.
    pub(super) async fn regenerate_after_semantic_anomaly(
        &mut self,
        failed_request_id: &RequestId,
        retry_number: u32,
        next_request_ordinal: &mut u32,
    ) -> Result<ModelInvocation, Terminal> {
        if self.cancellation.is_cancelled() {
            return Err(self.cancelled_terminal());
        }
        if let Err(error) = self.abort_publication() {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            });
        }
        if self.cancellation.is_cancelled() {
            return Err(self.cancelled_terminal());
        }
        self.emit(RuntimeEvent::ModelRetryScheduled {
            failed_request_id: failed_request_id.clone(),
            retry_number,
            retry_delay_ms: None,
            recovery: ModelRetryRecovery::CorrectiveGeneration,
            retry_index: self.logical_step.semantic_recovery.corrective_generations,
            retry_max: MAX_SEMANTIC_CORRECTIVE_GENERATIONS_PER_LOGICAL_STEP,
        });
        if let Some(terminal) = self.durable_failure_terminal_from_state() {
            return Err(terminal);
        }
        self.refresh_recall_pointers().await;
        self.start_recovered_model_turn(retry_number, next_request_ordinal)
            .await
    }

    pub(super) async fn retry_after_overflow(
        &mut self,
        overflow_error: &ModelError,
        failed_request_id: &RequestId,
        retry_number: u32,
        next_request_ordinal: &mut u32,
    ) -> Result<ModelInvocation, Terminal> {
        if self.cancellation.is_cancelled() {
            return Err(Terminal::Cancelled {
                reason: self.cancellation.reason(),
            });
        }
        if let Err(error) = self.abort_publication() {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            });
        }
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
        if self.cancellation.is_cancelled() {
            return Err(Terminal::Cancelled {
                reason: self.cancellation.reason(),
            });
        }
        self.emit(RuntimeEvent::ModelRetryScheduled {
            failed_request_id: failed_request_id.clone(),
            retry_number,
            retry_delay_ms: None,
            recovery: ModelRetryRecovery::ContextOverflowCompact,
            retry_index: 1,
            retry_max: super::MAX_CONTEXT_OVERFLOW_RETRIES_PER_MODEL_TURN,
        });
        if let Some(terminal) = self.durable_failure_terminal_from_state() {
            return Err(terminal);
        }
        self.refresh_recall_pointers().await;
        self.start_recovered_model_turn(retry_number, next_request_ordinal)
            .await
    }

    pub(super) fn settle_generation_anomaly(
        &mut self,
        assembler: &ModelEventAssembler,
        failure: GenerationFailure,
    ) -> Result<ModelError, Terminal> {
        let error = ModelError::generation_failure(failure);
        self.settle_model_request_failure(assembler, &error)?;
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
        Ok(error)
    }

    pub(super) fn schedule_transient_retry(
        &mut self,
        failed_request_id: RequestId,
        retry_number: u32,
        retry_delay_ms: u64,
        retry_index: u32,
    ) -> Result<(), Terminal> {
        if let Err(error) = self.abort_publication() {
            return Err(Terminal::Failed {
                failure: AttemptFailure::Runtime { error },
            });
        }
        if self.cancellation.is_cancelled() {
            return Err(self.cancelled_terminal());
        }
        self.emit(RuntimeEvent::ModelRetryScheduled {
            failed_request_id,
            retry_number,
            retry_delay_ms: Some(retry_delay_ms),
            recovery: ModelRetryRecovery::TransientBackoff,
            retry_index,
            retry_max: super::MAX_TRANSIENT_MODEL_RETRIES_PER_LOGICAL_STEP,
        });
        if let Some(terminal) = self.durable_failure_terminal_from_state() {
            return Err(terminal);
        }
        Ok(())
    }

    /// Waits for a retry deadline in the runtime-owned monotonic clock. The
    /// deadline is captured by the caller before the schedule commits, so the
    /// durable `ModelRetryScheduled` and the backoff deadline are one atomic
    /// fact. The cancellation branch is intentionally biased so an already
    /// observable cancellation wins before the clock can authorize another
    /// request.
    pub(super) async fn wait_for_retry_backoff(&self, deadline_ms: u64) -> Result<(), Terminal> {
        #[cfg(test)]
        if let Some(pause) = self
            .pauses
            .retry_backoff_pause
            .lock()
            .expect("retry backoff pause lock")
            .as_ref()
        {
            pause.park();
        }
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
                    Err(Terminal::Cancelled {reason: crate::runtime::types::CancellationReason::SubagentExecutionDeadlineExceeded})
                } else {
                    Ok(())
                }
            },
        }
    }
}

#[cfg(test)]
mod tests;

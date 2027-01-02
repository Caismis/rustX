//! The one context-compaction execution pipeline.
//!
//! Automatic compaction inside an [`AgentExecution`](crate::agent::AgentExecution)
//! and idle manual compaction owned by the conversation runtime share this
//! implementation. Planning, summary generation, exact post-summary fit
//! validation, the atomic durable commit, and installation into the hot
//! [`WorkingSet`] therefore cannot drift between the two entry points.

use chrono::Utc;
use rustx_model::context::checkpoint::{CheckpointCandidate, CheckpointItem, CheckpointMessage};
use rustx_model::projected::{
    CanonicalMessageRef, CheckpointSourceRef, DerivedModelMessage, FrozenModelInput,
    ProjectedMessage, SemanticTransformation,
};

use crate::context::ContextRuntime;
use crate::context::engine::CompactionConstraints;

/// The exact prepared request is the viability check. Keep only a positive
/// arithmetic floor so small summary windows can still be repartitioned.
const MIN_SUMMARY_INPUT_LIMIT: u64 = 1;
use rustx_host::tokens::ProviderObservedInput;
use rustx_model::context::error::{ContextError, ContextErrorKind};
use rustx_session::working_set::WorkingSet;

use crate::runtime::identity::{AttemptId, ConversationId, TurnId};
use rustx_events::types::RuntimeEventEnvelope;
use rustx_transcript::runtime::cancellation::CancellationSignal;
use rustx_transcript::tools::types::ModelToolDefinition;

mod install;
pub(crate) use install::{
    ActivationOutcome, ActivationPreview, CurrentInstallation, activate_generated,
    preview_generated,
};

#[derive(Debug, Clone)]
#[allow(clippy::struct_field_names)]
pub(crate) struct CompactionAttribution {
    pub(crate) operation_id: crate::runtime::identity::CompactionOperationId,
    pub(crate) attempt_id: Option<AttemptId>,
    pub(crate) turn_id: Option<TurnId>,
}

impl Default for CompactionAttribution {
    fn default() -> Self {
        Self {
            operation_id: crate::runtime::identity::CompactionOperationId::new(
                uuid::Uuid::now_v7().to_string(),
            ),
            attempt_id: None,
            turn_id: None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct ExecutedCompaction {
    pub(crate) newly_committed: bool,
    pub(crate) persisted_event: RuntimeEventEnvelope,
    #[cfg(test)]
    pub(crate) carryover_level: Option<rustx_model::input::CarryoverDetailLevel>,
}

#[derive(Debug)]
pub(crate) enum CompactionExecutionError {
    Context(ContextError),
    Durable(String),
    HeadChanged,
    Committed {
        completed: Box<ExecutedCompaction>,
        error: String,
    },
}

impl From<ContextError> for CompactionExecutionError {
    fn from(error: ContextError) -> Self {
        Self::Context(error)
    }
}

struct FrozenConstraints {
    focus: Option<String>,
    must_cover_through: Option<crate::runtime::identity::MessageId>,
    fresh_inbound: Option<crate::runtime::inbound::FreshInboundTurn>,
    protected_context_ids: Vec<crate::runtime::identity::MessageId>,
    staged_request_context: Vec<rustx_transcript::message::types::MessageBlock>,
    carryover: Option<rustx_model::input::RenderedUnresolvedOutputCarryover>,
    carryover_fallbacks: Vec<super::engine::CompactionCarryover>,
    carryover_anchor: Option<rustx_model::input::RequestOnlyInsertionAnchor>,
    estimate_correction: Option<super::engine::EstimateCorrection>,
    request_feedback: Option<rustx_model::input::RequestOnlyModelContext>,
}

impl FrozenConstraints {
    fn capture(value: &CompactionConstraints<'_>) -> Self {
        Self {
            focus: value.focus.map(str::to_owned),
            must_cover_through: value.must_cover_through.cloned(),
            fresh_inbound: value.fresh_inbound.cloned(),
            protected_context_ids: value.protected_context_ids.to_vec(),
            staged_request_context: value.staged_request_context.to_vec(),
            carryover: value.carryover.cloned(),
            carryover_fallbacks: value.carryover_fallbacks.to_vec(),
            carryover_anchor: value.carryover_anchor.cloned(),
            estimate_correction: value.estimate_correction,
            request_feedback: value.request_feedback.cloned(),
        }
    }

    fn view(&self, next_carryover: usize) -> CompactionConstraints<'_> {
        let carryover = if next_carryover == 0 {
            self.carryover.as_ref()
        } else {
            self.carryover_fallbacks[next_carryover - 1].value.as_ref()
        };
        CompactionConstraints {
            focus: self.focus.as_deref(),
            must_cover_through: self.must_cover_through.as_ref(),
            fresh_inbound: self.fresh_inbound.as_ref(),
            protected_context_ids: &self.protected_context_ids,
            staged_request_context: &self.staged_request_context,
            carryover,
            carryover_fallbacks: &self.carryover_fallbacks,
            carryover_anchor: if next_carryover > 0 && carryover.is_none() {
                None
            } else {
                self.carryover_anchor.as_ref()
            },
            estimate_correction: self.estimate_correction,
            request_feedback: self.request_feedback.as_ref(),
        }
    }
}

#[derive(Default)]
struct SummaryProvenance {
    sources: rustx_model::projected::SourceRefs<CanonicalMessageRef>,
    checkpoint_sources: rustx_model::projected::SourceRefs<CheckpointSourceRef>,
    includes_previous_summary: bool,
}

impl SummaryProvenance {
    fn collect(
        messages: &rustx_model::selected_input::SelectedInputManifest,
        retired_count: usize,
        conversation_id: &ConversationId,
        previous: Option<(&crate::runtime::identity::CheckpointId, &str)>,
    ) -> Result<Self, CompactionExecutionError> {
        let mut result = Self::default();
        let failure = |e: std::io::Error| CompactionExecutionError::Durable(e.to_string());
        let index = rustx_session::compaction_coverage::SummarySources::new().map_err(failure)?;
        for message in messages.iter().take(retired_count) {
            match message {
                FrozenModelInput::Original(source) => {
                    index.original(source).map_err(failure)?;
                }
                FrozenModelInput::Derived(derived) => {
                    if derived
                        .transformations
                        .contains(&SemanticTransformation::Summary)
                    {
                        result.includes_previous_summary = true;
                    } else {
                        for source in derived.sources.try_iter() {
                            let source = &source.map_err(failure)?;
                            index.original(source).map_err(failure)?;
                        }
                        for source in derived.checkpoint_sources.try_iter() {
                            let source = &source.map_err(failure)?;
                            index.parent(source).map_err(failure)?;
                        }
                    }
                }
                FrozenModelInput::RequestOnly(_) => {
                    return Err(CompactionExecutionError::Durable(
                        "core-owned input entered historical compaction".into(),
                    ));
                }
            }
        }
        let owner = previous
            .filter(|_| result.includes_previous_summary)
            .map(|(id, digest)| CheckpointSourceRef {
                conversation_id: conversation_id.clone(),
                checkpoint_id: id.clone(),
                content_digest: digest.to_owned(),
            });
        if let Some(source) = &owner {
            index.parent(source).map_err(failure)?;
        }
        result.sources = index.originals().map_err(failure)?;
        result.checkpoint_sources = index.parents().map_err(failure)?;
        Ok(result)
    }
}

struct CapturedSource {
    code_mode: Option<rustx_transcript::context::code_mode::CodeModeDirectory>,
    history: rustx_session::projection::HistoricalModelInput,
    cut: rustx_model::context::resources::ResourceReadCut,
    retired_count: usize,
    attribution: CompactionAttribution,
    engine: super::engine::ContextEngine,
    projection: super::projection::ContextProjection,
    direct: rustx_session::DirectDeclarations,
    effective_system_prompt: String,
    constraints: FrozenConstraints,
    budgets: rustx_model::context::engine::CompactionBudgets,
    primary_model: String,
    maximum_summary_output: u32,
    history_guidance: rustx_declarations::capabilities::selection::SourceExposure,
}

pub(crate) struct CapturedCompaction {
    source: CapturedSource,
    budget: super::compaction_budget::CompactionBudget,
    prepared: Box<dyn super::summarizer::PreparedSummary>,
    chunks: super::chunks::ChunkPlan,
    next_carryover: usize,
    carryover_level: Option<rustx_model::input::CarryoverDetailLevel>,
}

#[allow(dead_code)]
impl CapturedCompaction {
    pub(crate) fn source_history(&self) -> &rustx_session::projection::HistoricalModelInput {
        &self.source.history
    }

    pub(crate) fn source_cut(&self) -> &rustx_model::context::resources::ResourceReadCut {
        &self.source.cut
    }

    pub(crate) fn source_checkpoint(
        &self,
    ) -> Option<&rustx_session::projection::CheckpointEvidence> {
        self.source.history.evidence.as_deref()
    }

    pub(crate) fn retired_count(&self) -> usize {
        self.source.retired_count
    }
}

pub(crate) struct GeneratedCompaction {
    source: CapturedSource,
    captured_candidate: CheckpointCandidate,
    summary: super::summarizer::SummaryGeneration,
    completed_coverage: super::chunks::CompletedSourceCoverage,
    after_projection: super::projection::ContextProjection,
    after: u64,
    carryover_level: Option<rustx_model::input::CarryoverDetailLevel>,
}

#[allow(dead_code)]
impl GeneratedCompaction {
    pub(crate) fn source_history(&self) -> &rustx_session::projection::HistoricalModelInput {
        &self.source.history
    }

    pub(crate) fn source_cut(&self) -> &rustx_model::context::resources::ResourceReadCut {
        &self.source.cut
    }

    pub(crate) fn retired_count(&self) -> usize {
        self.source.retired_count
    }

    pub(crate) fn source_checkpoint(
        &self,
    ) -> Option<&rustx_session::projection::CheckpointEvidence> {
        self.source.history.evidence.as_deref()
    }

    pub(crate) fn completed_coverage(&self) -> &super::chunks::CompletedSourceCoverage {
        &self.completed_coverage
    }

    pub(crate) fn captured_candidate(&self) -> &CheckpointCandidate {
        &self.captured_candidate
    }

    pub(crate) fn generated_summary(&self) -> &DerivedModelMessage {
        match &self
            .captured_candidate
            .items
            .first()
            .expect("generated summary")
            .message
        {
            CheckpointMessage::Derived(summary) => summary,
            CheckpointMessage::Original(_) => unreachable!("generated Summary is Derived"),
        }
    }

    pub(crate) fn summary_generation(&self) -> &super::summarizer::SummaryGeneration {
        &self.summary
    }
}

#[cfg(target_os = "linux")]
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_compaction(
    conversation: &mut WorkingSet,
    context: &ContextRuntime,
    conversation_id: &ConversationId,
    store: &rustx_session::Session,
    tools: &[ModelToolDefinition],
    observed: Option<&ProviderObservedInput>,
    effective_system_prompt: &str,
    constraints: &CompactionConstraints<'_>,
    cancellation: &CancellationSignal,
    attribution: CompactionAttribution,
) -> Result<ExecutedCompaction, CompactionExecutionError> {
    let budget = super::compaction_budget::CompactionBudget::new(
        attribution.operation_id.clone(),
        context.monotonic_clock.clone(),
    );
    budget.check(cancellation)?;
    let append = |event| -> Result<(), CompactionExecutionError> {
        store
            .advance_compaction(rustx_events::types::RuntimeEventEnvelope {
                tool_occurrence: None,
                observation: None,
                event_id: crate::runtime::identity::EventId::new(""),
                sequence: 0,
                conversation_id: conversation_id.clone(),
                attempt_id: attribution.attempt_id.clone(),
                turn_id: attribution.turn_id.clone(),
                timestamp: Utc::now(),
                event,
            })
            .map(|_| ())
            .map_err(resource_failure)
    };
    append(rustx_events::types::RuntimeEvent::CompactionStarted {
        operation_id: attribution.operation_id.clone(),
        mode: rustx_events::context::operation::CompactionMode::Blocking,
    })?;
    let operation = context
        .summarizer
        .operation(budget.clone(), cancellation.child())?;
    let result = execute_compaction_in_operation(
        conversation,
        context,
        conversation_id,
        store,
        tools,
        observed,
        effective_system_prompt,
        constraints,
        cancellation,
        attribution.clone(),
        operation.as_ref(),
        None,
    )
    .await;
    operation.close().await;
    if let Err(CompactionExecutionError::Context(error)) = &result {
        if error.kind == ContextErrorKind::NoEligibleHistory {
            append(rustx_events::types::RuntimeEvent::CompactionSkipped {
                operation_id: attribution.operation_id.clone(),
            })?;
        } else if error.kind == ContextErrorKind::Cancelled {
            append(rustx_events::types::RuntimeEvent::CompactionCancelled {
                operation_id: attribution.operation_id.clone(),
            })?;
        } else {
            append(rustx_events::types::RuntimeEvent::CompactionFailed {
                operation_id: attribution.operation_id.clone(),
                error: error.message.clone(),
            })?;
        }
    }
    result
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) async fn execute_compaction_in_operation(
    conversation: &mut WorkingSet,
    context: &ContextRuntime,
    conversation_id: &ConversationId,
    store: &rustx_session::Session,
    tools: &[ModelToolDefinition],
    observed: Option<&ProviderObservedInput>,
    effective_system_prompt: &str,
    constraints: &CompactionConstraints<'_>,
    cancellation: &CancellationSignal,
    attribution: CompactionAttribution,
    operation: &dyn super::summarizer::SummaryOperation,
    progress: Option<&(dyn Fn(RuntimeEventEnvelope) + Send + Sync)>,
) -> Result<ExecutedCompaction, CompactionExecutionError> {
    let budget = operation.budget();
    if budget.operation_id() != &attribution.operation_id {
        return Err(ContextError::new(
            ContextErrorKind::AuxiliaryNotStarted,
            "Summary operation belongs to another Compaction",
        )
        .into());
    }
    budget.check(cancellation)?;
    let owner = store
        .projection_owner(attribution.attempt_id.as_ref())
        .map_err(resource_failure)?;
    let captured = capture_compaction(
        context,
        conversation.revision(),
        conversation_id,
        store,
        tools,
        observed,
        effective_system_prompt,
        constraints,
        cancellation,
        attribution,
        operation,
    )
    .await?;
    let publish_progress = |envelope| -> Result<(), CompactionExecutionError> {
        let persisted = store
            .advance_compaction(envelope)
            .map_err(resource_failure)?;
        if let Some(progress) = progress {
            progress(persisted);
        }
        Ok(())
    };
    let generated = generate_compaction(
        captured,
        store,
        operation,
        cancellation,
        &publish_progress,
        &|| Ok(()),
    )
    .await?;
    activate_blocking_generated(
        conversation,
        store,
        operation,
        cancellation,
        owner,
        generated,
    )
}

pub(crate) fn activate_blocking_generated(
    conversation: &mut WorkingSet,
    store: &rustx_session::Session,
    operation: &dyn super::summarizer::SummaryOperation,
    cancellation: &CancellationSignal,
    owner: rustx_session::projection::ProjectionOwner,
    generated: GeneratedCompaction,
) -> Result<ExecutedCompaction, CompactionExecutionError> {
    let prefix_proof = super::coverage::seal(&generated, true)?;
    operation.budget().check(cancellation)?;
    let grant = operation.authorize_commit()?;
    let GeneratedCompaction {
        source,
        mut captured_candidate,
        after_projection,
        after,
        carryover_level,
        ..
    } = generated;
    captured_candidate.prefix_coverage = Some(prefix_proof.record().clone());
    let input = rustx_session::projection::ProjectionCommitInput {
        code_mode: source.code_mode,
        grant,
        operation_id: source.attribution.operation_id,
        candidate: captured_candidate,
        owner,
        prefix_proof: Some(prefix_proof),
        tokens_before: source.projection.estimated_input,
        estimated_tokens_after: after_projection.estimated_input.input_tokens,
        occupancy: Some(crate::context::occupancy::estimate(
            after,
            source.engine.config().context_window_tokens,
            &source.primary_model,
            &source.effective_system_prompt,
            &source.direct.tools,
        )),
        direct: source.direct,
        turn_id: source.attribution.turn_id,
        timestamp: Utc::now(),
    };
    commit_compaction(conversation, store, input, carryover_level)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) async fn capture_compaction(
    context: &ContextRuntime,
    revision: rustx_session::working_set::SurfaceRevision,
    conversation_id: &ConversationId,
    store: &rustx_session::Session,
    tools: &[ModelToolDefinition],
    observed: Option<&ProviderObservedInput>,
    effective_system_prompt: &str,
    constraints: &CompactionConstraints<'_>,
    cancellation: &CancellationSignal,
    attribution: CompactionAttribution,
    operation: &dyn super::summarizer::SummaryOperation,
) -> Result<CapturedCompaction, CompactionExecutionError> {
    #[cfg(test)]
    let capture_started = std::time::Instant::now();
    let budget = operation.budget();
    if budget.operation_id() != &attribution.operation_id {
        return Err(ContextError::new(
            ContextErrorKind::AuxiliaryNotStarted,
            "Summary operation belongs to another Compaction",
        )
        .into());
    }
    budget.check(cancellation)?;
    let prepared = operation.prepare()?;
    let (history, cut) = store.auxiliary_history().map_err(resource_failure)?;
    if &cut.conversation_id != conversation_id
        || history.cut.ledger != cut.ledger
        || history.cut.activation != cut.projection_activation
        || history.evidence.as_ref().map(|p| &p.checkpoint_id) != history.cut.checkpoint_id.as_ref()
    {
        return Err(CompactionExecutionError::Durable(
            "compaction capture is not a consistent complete historical boundary".into(),
        ));
    }
    let complete = super::engine::assemble_context_input(
        &history.messages,
        constraints.staged_request_context,
        constraints.carryover,
        constraints.carryover_anchor,
        constraints.request_feedback,
    )
    .map_err(|e| ContextError::new(ContextErrorKind::MalformedHistory, e))?;
    let mut engine = context.engine.clone();
    engine
        .prepare_media(&history.messages, &complete, cancellation)
        .await?;
    let projection = engine.build_projection_input(
        revision,
        history.messages.clone(),
        tools,
        observed,
        effective_system_prompt,
    );
    let mut budgets = context.compaction_budgets;
    budgets.summary_input_limit = budget.summary_input_limit(budgets.summary_input_limit);
    let constraints = FrozenConstraints::capture(constraints);
    let mut active_constraints = constraints.view(0);
    let mut next_carryover = 0;
    let mut carryover_level = None;
    let retired_count = loop {
        match super::planning::summary_prefix(
            &engine,
            &projection.messages,
            effective_system_prompt,
            tools,
            budgets,
            &active_constraints,
            cancellation,
        )
        .await
        {
            Ok(count) => break count,
            Err(error)
                if matches!(
                    error.kind,
                    ContextErrorKind::CannotFit | ContextErrorKind::SearchIncomplete
                ) =>
            {
                let Some(level) = advance_carryover(
                    &mut active_constraints,
                    &mut next_carryover,
                    &budget,
                    cancellation,
                )?
                else {
                    return Err(error.into());
                };
                carryover_level = Some(level);
            }
            Err(error) => return Err(error.into()),
        }
    };
    let chunks = engine.summary_chunks(
        &history.messages,
        &projection.messages,
        retired_count,
        &cut,
        cancellation,
    )?;
    budget.admit_work(chunks.planned_bound())?;
    #[cfg(test)]
    eprintln!(
        "compaction {:?} capture and planning {:?}",
        attribution.operation_id,
        capture_started.elapsed()
    );
    Ok(CapturedCompaction {
        source: CapturedSource {
            code_mode: context.native_system.code_mode.clone(),
            history,
            cut,
            retired_count,
            attribution,
            engine,
            projection,
            direct: rustx_session::DirectDeclarations {
                mode: context.native_system.tool_mode,
                tools: tools.to_vec(),
            },
            effective_system_prompt: effective_system_prompt.to_owned(),
            constraints,
            budgets,
            primary_model: context.primary_model.clone(),
            maximum_summary_output: context.maximum_summary_output,
            history_guidance: context.native_system.history_guidance,
        },
        budget,
        prepared,
        chunks,
        next_carryover,
        carryover_level,
    })
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn generate_compaction(
    captured: CapturedCompaction,
    store: &rustx_session::Session,
    operation: &dyn super::summarizer::SummaryOperation,
    cancellation: &CancellationSignal,
    progress: &(dyn Fn(RuntimeEventEnvelope) -> Result<(), CompactionExecutionError> + Send + Sync),
    before_call: &(dyn Fn() -> Result<(), ContextError> + Send + Sync),
) -> Result<GeneratedCompaction, CompactionExecutionError> {
    let CapturedCompaction {
        source,
        budget,
        prepared,
        mut chunks,
        mut next_carryover,
        mut carryover_level,
    } = captured;
    if !budget.same_operation(&operation.budget()) {
        return Err(ContextError::new(
            ContextErrorKind::AuxiliaryNotStarted,
            "Summary generator does not own the captured operation",
        )
        .into());
    }
    budget.check(cancellation)?;
    let mut prepared = Some(prepared);
    let resources = super::resources::CompactionResources::at_cut(
        store,
        source.cut.clone(),
        super::resources::ResourceLimits::default(),
    )
    .map_err(resource_failure)?;
    let history = &source.history;
    let previous = &history.evidence;
    let retired_count = source.retired_count;
    let history_guidance = source.history_guidance;
    let base_carried_over_ids =
        verified_prior_cue_refs(store, &history.messages, retired_count, history.cut.ledger)?;
    chunks.configure_retrieval_cues(base_carried_over_ids, history_guidance);
    let attribution = &source.attribution;
    let conversation_id = &source.cut.conversation_id;
    let engine = &source.engine;
    let projection = &source.projection;
    let tools = source.direct.tools.as_slice();
    let effective_system_prompt = source.effective_system_prompt.as_str();
    let constraints = source.constraints.view(next_carryover);
    let mut active_constraints = source.constraints.view(next_carryover);
    let mut budgets = source.budgets;
    let monotone = engine.supports_monotone_summary(&projection.messages);
    let mut summary: Option<super::summarizer::SummaryGeneration> = None;
    let mut reductions = 0u8;
    let mut accepted_fragments = 0u32;
    let mut output_budget = budgets.summary_output_budget;
    let output_ceiling = |budgets: rustx_model::context::engine::CompactionBudgets| {
        source.maximum_summary_output.min(
            budgets.summary_output_budget.saturating_add(
                u32::try_from(
                    budgets
                        .summary_input_limit
                        .saturating_sub(MIN_SUMMARY_INPUT_LIMIT),
                )
                .unwrap_or(u32::MAX),
            ),
        )
    };
    while !chunks.is_complete() {
        budget.check_start(cancellation)?;
        let estimate = |request: &super::summarizer::SummaryRequest| -> Result<u64, ContextError> {
            operation.preview(request).map(|native| {
                native.map_or_else(
                    || engine.estimate_model_input(&request.model_input().messages.into(), "", &[]),
                    |request| engine.estimate_frozen_request(&request),
                )
            })
        };
        let current_input_limit = summary_input_limit(budgets, output_budget);
        let request = match chunks.next(
            summary.as_ref(),
            constraints.focus,
            Some(output_budget),
            current_input_limit,
            monotone,
            estimate,
        ) {
            Ok(request) => request,
            Err(error)
                if error.kind == ContextErrorKind::CannotFit
                    && summary.is_some()
                    && reductions < 3 =>
            {
                budget.charge_recovery(cancellation)?;
                let previous = summary.as_ref().expect("checked accepted summary");
                let reduction = super::summarizer::SummaryRequest {
                    previous: Some(super::chunks::SummaryCarryover {
                        text: previous.text.clone(),
                        generation: previous.generation.clone(),
                        validated_refs: previous.validated_refs.clone(),
                    }),
                    focus: constraints.focus.map(str::to_owned),
                    output_tokens: Some(output_budget),
                    cue_provenance: super::summary_content::SummaryCueProvenance {
                        chunk_refs: std::collections::BTreeMap::new(),
                        carried_over_ids: chunks.carried_over_ids().clone(),
                    },
                    history_guidance,
                    ..Default::default()
                };
                let reduced = reduce_summary(
                    reduction,
                    operation,
                    engine,
                    budgets,
                    &mut output_budget,
                    output_ceiling(budgets),
                    resources.cut(),
                    cancellation,
                    before_call,
                )
                .await?;
                if reduced.text == previous.text {
                    return Err(ContextError::new(
                        ContextErrorKind::NoProgress,
                        "rolling Summary reduction returned unchanged text; no new fragment capacity was created",
                    )
                    .into());
                }
                chunks.add_carried_over_refs(&reduced.validated_refs);
                summary = Some(reduced);
                reductions += 1;
                continue;
            }
            Err(error) if error.kind == ContextErrorKind::CannotFit => {
                let overhead = super::summarizer::SummaryRequest {
                    previous: summary
                        .as_ref()
                        .map(|value| super::chunks::SummaryCarryover {
                            text: value.text.clone(),
                            generation: value.generation.clone(),
                            validated_refs: value.validated_refs.clone(),
                        }),
                    focus: constraints.focus.map(str::to_owned),
                    output_tokens: Some(output_budget),
                    cue_provenance: super::summary_content::SummaryCueProvenance {
                        chunk_refs: std::collections::BTreeMap::new(),
                        carried_over_ids: chunks.carried_over_ids().clone(),
                    },
                    history_guidance,
                    ..Default::default()
                };
                let overhead_estimate = estimate(&overhead)?;
                return Err(ContextError::new(
                    ContextErrorKind::CannotFit,
                    format!("summary input capacity: {}; request without the next source estimate={overhead_estimate}, summary input limit estimate={current_input_limit}; these estimates are not provider usage", error.message),
                ).into());
            }
            Err(error) => return Err(error.into()),
        };
        let next_fragment = accepted_fragments.checked_add(1).ok_or_else(|| {
            ContextError::new(
                ContextErrorKind::CompactionBudgetExceeded,
                "compaction fragment ordinal exceeds u32",
            )
        })?;
        before_call()?;
        let call = match prepared.take() {
            Some(call) => call,
            None => operation.prepare()?,
        };
        match call
            .summarize(request.clone(), Some(resources.cut().clone()))
            .await
        {
            Ok(accepted) if !accepted.text.trim().is_empty() => {
                chunks.accept(&request)?;
                chunks.add_carried_over_refs(&accepted.validated_refs);
                if accepted.generation.is_some() {
                    accepted_fragments = next_fragment;
                    progress(rustx_events::types::RuntimeEventEnvelope {
                        tool_occurrence: None,
                        observation: None,
                        event_id: crate::runtime::identity::EventId::new(""),
                        sequence: 0,
                        conversation_id: conversation_id.clone(),
                        attempt_id: attribution.attempt_id.clone(),
                        turn_id: attribution.turn_id.clone(),
                        timestamp: Utc::now(),
                        event: rustx_events::types::RuntimeEvent::CompactionChunkAccepted {
                            operation_id: attribution.operation_id.clone(),
                            accepted_fragments,
                            source_manifest: request
                                .fragment
                                .as_ref()
                                .and_then(|fragment| {
                                    rustx_model::auxiliary::AuxiliarySourceManifest::new(
                                        &fragment.ranges,
                                    )
                                })
                                .expect("accepted fragment has source coverage"),
                            generation: accepted.generation.clone(),
                        },
                    })?;
                }
                summary = Some(accepted);
            }
            Ok(_) => {
                return Err(ContextError::new(
                    ContextErrorKind::SummaryFailed,
                    "summary generation produced no complete accepted content",
                )
                .into());
            }
            Err(error) if error.kind == ContextErrorKind::SummaryFormatChanged => {}
            Err(error)
                if error.kind == ContextErrorKind::SummaryOutputExhausted
                    && output_budget < output_ceiling(budgets) =>
            {
                budget.charge_recovery(cancellation)?;
                output_budget = output_budget.saturating_mul(2).min(output_ceiling(budgets));
            }
            Err(error)
                if error.kind == ContextErrorKind::SummaryInputTooLarge
                    && current_input_limit > MIN_SUMMARY_INPUT_LIMIT =>
            {
                let rejected_estimate = estimate(&request)?;
                if rejected_estimate <= MIN_SUMMARY_INPUT_LIMIT {
                    return Err(ContextError::new(
                        ContextErrorKind::SummaryInputTooLarge,
                        "the rejected Summary request has no smaller positive input estimate",
                    )
                    .into());
                }
                let additional_output =
                    u64::from(output_budget.saturating_sub(budgets.summary_output_budget));
                budget.charge_recovery(cancellation)?;
                budgets.summary_input_limit = budget.shrink_summary_input_limit(
                    budgets.summary_input_limit,
                    additional_output,
                    MIN_SUMMARY_INPUT_LIMIT,
                    rejected_estimate - 1,
                    cancellation,
                )?;
            }
            Err(error) if error.kind == ContextErrorKind::SummaryInputTooLarge => {
                return Err(ContextError::new(
                    ContextErrorKind::SummaryInputTooLarge,
                    format!("summary input capacity: provider rejected the complete request at summary input limit estimate={current_input_limit}; no smaller positive input limit remains: {}", error.message),
                ).into());
            }
            Err(error) => return Err(error.into()),
        }
    }
    let completed_coverage = chunks.completed_coverage()?;
    if usize::try_from(completed_coverage.source_count()).ok() != Some(retired_count) {
        return Err(ContextError::new(
            ContextErrorKind::Internal,
            "completed Summary coverage disagrees with the captured source",
        )
        .into());
    }
    let mut summary = summary.ok_or_else(|| {
        ContextError::new(
            ContextErrorKind::NoProgress,
            "there is no eligible historical material to summarize",
        )
    })?;
    let SummaryProvenance {
        sources,
        checkpoint_sources,
        includes_previous_summary,
    } = SummaryProvenance::collect(
        &history.input_manifest,
        retired_count,
        conversation_id,
        previous
            .as_ref()
            .map(|p| (&p.checkpoint_id, p.fingerprint.as_str())),
    )?;
    let mut metadata = previous
        .as_ref()
        .filter(|_| includes_previous_summary)
        .and_then(|p| p.summary_metadata.clone())
        .unwrap_or_else(rustx_transcript::message::types::CompactionSummaryMetadata::empty);
    for reference in sources.try_iter() {
        let reference = &reference.map_err(|e| CompactionExecutionError::Durable(e.to_string()))?;
        budget.check(cancellation)?;
        let dependency = resources
            .dependency(reference, true)
            .map_err(resource_failure)?;
        if dependency.reference != *reference {
            return Err(CompactionExecutionError::Durable(
                "retired metadata source changed".into(),
            ));
        }
        let message = dependency.body.ok_or_else(|| {
            CompactionExecutionError::Durable("retired metadata source missing".into())
        })?;
        let physical = rustx_model::context::compaction_metadata::retired_span_metadata(
            std::slice::from_ref(&message),
        );
        if !physical.read_files().is_empty() || !physical.modified_files().is_empty() {
            metadata = rustx_transcript::message::types::CompactionSummaryMetadata::accumulate(
                [&metadata, &physical],
                [],
                [],
            );
        }
    }
    let history_before = engine.estimate_model_input(&projection.messages, "", &[]);
    let derived = DerivedModelMessage {
        message: ProjectedMessage::User {
            content: Vec::new(),
            source: rustx_transcript::message::types::UserSource::Runtime,
            kind: rustx_model::projected::ProjectedUserKind::CompactionContext,
            timestamp: None,
        },
        sources,
        checkpoint_sources,
        transformations: vec![SemanticTransformation::Summary],
    };
    let checkpoint_id =
        crate::runtime::identity::CheckpointId::new(uuid::Uuid::now_v7().to_string());
    let mut items = rustx_model::context::checkpoint::CheckpointItems::default();
    items
        .push(CheckpointItem {
            message: CheckpointMessage::Derived(Box::new(derived)),
            call_sources: Vec::new(),
            result_call: None,
        })
        .map_err(|e| CompactionExecutionError::Durable(e.to_string()))?;
    for occurrence in history.retained_items(retired_count) {
        let mut item = occurrence.map_err(resource_failure)?;
        if let Some(call) = &mut item.result_call {
            call.message.checkpoint_id = checkpoint_id.clone();
            call.message.item_index = call
                .message
                .item_index
                .checked_sub(u32::try_from(retired_count).map_err(|_| {
                    CompactionExecutionError::Durable("checkpoint occurrence overflow".into())
                })?)
                .and_then(|n| n.checked_add(1))
                .ok_or_else(|| {
                    CompactionExecutionError::Durable("retained result crosses retired call".into())
                })?;
        }
        items
            .push(item)
            .map_err(|e| CompactionExecutionError::Durable(e.to_string()))?;
    }
    let mut candidate = CheckpointCandidate {
        checkpoint_id,
        expected_head: history.cut.checkpoint_id.clone(),
        read_cut: resources.cut().clone(),
        base_frontier: history.cut.ledger,
        prefix_coverage: None,
        items,
        summary_metadata: Some(metadata.clone()),
        summary_generation: None,
    };
    let (after_projection, after) = loop {
        let CheckpointMessage::Derived(derived) = &mut candidate
            .items
            .first_mut()
            .expect("generated summary")
            .message
        else {
            unreachable!("generated Summary is Derived")
        };
        let ProjectedMessage::User { content, .. } = &mut derived.message else {
            unreachable!("generated Summary is user context")
        };
        *content = vec![rustx_transcript::message::types::UserContentBlock::Text(
            rustx_transcript::message::content::TextBlock {
                text: rustx_model::context::compaction_metadata::render_summary_text(
                    &summary.text,
                    &metadata,
                ),
            },
        )];
        candidate.summary_generation = summary.generation.clone();
        let compiled = rustx_model::context::checkpoint::compile_checkpoint(
            &candidate,
            |source, body_required| {
                resources
                    .dependency(source, body_required)
                    .map_err(resource_failure)
            },
        )?;
        let after_projection = engine.build_projection_input(
            projection.surface_revision,
            compiled.messages,
            tools,
            None,
            effective_system_prompt,
        );
        let mut after = engine.estimate_with_staged_context_and_carryover(
            &after_projection,
            active_constraints.staged_request_context,
            tools,
            active_constraints.carryover,
            active_constraints.carryover_anchor,
            active_constraints.request_feedback,
        );
        let mut limit = engine.admissible_input_limit(budgets.primary_output_budget)?;
        if let Some(correction) = active_constraints.estimate_correction {
            limit = correction.apply(limit);
        }
        while after > limit {
            let Some(level) = advance_carryover(
                &mut active_constraints,
                &mut next_carryover,
                &budget,
                cancellation,
            )?
            else {
                break;
            };
            carryover_level = Some(level);
            after = engine.estimate_with_staged_context_and_carryover(
                &after_projection,
                active_constraints.staged_request_context,
                tools,
                active_constraints.carryover,
                active_constraints.carryover_anchor,
                active_constraints.request_feedback,
            );
        }
        let history_after = engine.estimate_model_input(&after_projection.messages, "", &[]);
        if after <= limit && history_after < history_before {
            break (after_projection, after);
        }
        if reductions >= 3 {
            if after > limit {
                return Err(ContextError::new(
                    ContextErrorKind::CannotFit,
                    format!("final Summary plus protected/fixed request input still exceeds primary admission after bounded reductions; {}",
                        super::planning::primary_fit_evidence(engine, &after_projection.messages, effective_system_prompt, tools, &active_constraints, after, limit)),
                ).into());
            }
            return Err(ContextError::new(
                ContextErrorKind::NoProgress,
                format!("no historical progress after bounded Summary reductions: historical input estimate before={history_before}, after={history_after}; these estimates are not provider usage"),
            ).into());
        }
        budget.charge_recovery(cancellation)?;
        let reduction = super::summarizer::SummaryRequest {
            previous: Some(super::chunks::SummaryCarryover {
                text: summary.text.clone(),
                generation: summary.generation.clone(),
                validated_refs: summary.validated_refs.clone(),
            }),
            focus: active_constraints.focus.map(str::to_owned),
            output_tokens: Some(output_budget),
            cue_provenance: super::summary_content::SummaryCueProvenance {
                chunk_refs: std::collections::BTreeMap::new(),
                carried_over_ids: chunks.carried_over_ids().clone(),
            },
            history_guidance,
            ..Default::default()
        };
        let reduced = reduce_summary(
            reduction,
            operation,
            engine,
            budgets,
            &mut output_budget,
            output_ceiling(budgets),
            resources.cut(),
            cancellation,
            before_call,
        )
        .await?;
        if reduced.text == summary.text {
            return Err(ContextError::new(
                ContextErrorKind::NoProgress,
                "final Summary reduction returned unchanged text; no historical progress was made",
            )
            .into());
        }
        chunks.add_carried_over_refs(&reduced.validated_refs);
        summary = reduced;
        reductions += 1;
    };
    budget.check(cancellation)?;
    Ok(GeneratedCompaction {
        source,
        captured_candidate: candidate,
        summary,
        completed_coverage,
        after_projection,
        after,
        carryover_level,
    })
}

pub(crate) fn commit_compaction(
    conversation: &mut WorkingSet,
    store: &rustx_session::Session,
    input: rustx_session::projection::ProjectionCommitInput,
    carryover_level: Option<rustx_model::input::CarryoverDetailLevel>,
) -> Result<ExecutedCompaction, CompactionExecutionError> {
    #[cfg(test)]
    let install_started = std::time::Instant::now();
    let fingerprint = input.candidate.fingerprint();
    let owner_for_install = input.owner.clone();
    let operation_id = input.operation_id.clone();
    let receipt = match store.commit_projection(input) {
        Ok(receipt) => receipt,
        Err(error) => match store.projection_receipt(&operation_id, &fingerprint) {
            Ok(Some(mut receipt)) => {
                receipt.newly_committed = true;
                receipt
            }
            Ok(None) => {
                return Err(match error {
                    rustx_session::StoreError::ProjectionHeadChanged => {
                        CompactionExecutionError::HeadChanged
                    }
                    error => CompactionExecutionError::Durable(error.to_string()),
                });
            }
            Err(lookup) => {
                return Err(CompactionExecutionError::Durable(format!(
                    "uncertain checkpoint commit: {error}; lookup: {lookup}"
                )));
            }
        },
    };
    #[cfg(not(test))]
    let _ = carryover_level;
    let completed = ExecutedCompaction {
        newly_committed: receipt.newly_committed,
        persisted_event: receipt.completed,
        #[cfg(test)]
        carryover_level,
    };
    let reload_current = || -> Result<WorkingSet, String> {
        if store
            .projection_owner(owner_for_install.attempt_id.as_ref())
            .map_err(|e| e.to_string())?
            != owner_for_install
        {
            return Err("execution ownership changed before current-head installation".into());
        }
        let current = store.projected_history().map_err(|e| e.to_string())?;
        WorkingSet::from_projected_head(
            current.messages,
            rustx_session::working_set::SurfaceRevision::new(current.cut.ledger.0),
            current.cut.activation.0,
        )
    };
    let installed = reload_current().or_else(|_| reload_current());
    match installed {
        Ok(current) => {
            *conversation = current;
            #[cfg(test)]
            eprintln!(
                "compaction {operation_id:?} durable commit and hot installation {:?}",
                install_started.elapsed()
            );
            Ok(completed)
        }
        Err(error) => Err(CompactionExecutionError::Committed {
            completed: Box::new(completed),
            error,
        }),
    }
}

fn verified_prior_cue_refs(
    store: &rustx_session::Session,
    messages: &rustx_model::selected_input::SelectedModelInput,
    retired_count: usize,
    ledger_cut: rustx_model::context::resources::LedgerFrontier,
) -> Result<std::collections::BTreeSet<crate::runtime::identity::MessageId>, CompactionExecutionError>
{
    let mut candidates = std::collections::BTreeSet::new();
    for lease in messages.try_shared_iter().take(retired_count) {
        let message = lease.map_err(|_| {
            CompactionExecutionError::Context(ContextError::new(
                ContextErrorKind::Internal,
                "cannot read retired summary message for cue provenance",
            ))
        })?;
        let rustx_model::input::ModelInputMessage::Derived(derived) = message.as_ref() else {
            continue;
        };
        if !derived
            .transformations
            .contains(&SemanticTransformation::Summary)
        {
            continue;
        }
        let ProjectedMessage::User { content, .. } = &derived.message else {
            continue;
        };
        for block in content {
            if let rustx_transcript::message::types::UserContentBlock::Text(text) = block {
                candidates.extend(super::summary_content::extract_candidate_cue_refs(
                    &text.text,
                ));
            }
        }
    }
    if candidates.is_empty() {
        return Ok(std::collections::BTreeSet::new());
    }
    let scope = store
        .capture_history_scope()
        .map_err(resource_failure)?
        .clip_readable_end_ordinal(ledger_cut.0);
    let ids: Vec<_> = candidates.into_iter().collect();
    let resolved = store
        .resolve_history_ordinals(&scope, &ids)
        .map_err(resource_failure)?;
    Ok(resolved.into_keys().collect())
}

fn summary_input_limit(
    budgets: rustx_model::context::engine::CompactionBudgets,
    output_budget: u32,
) -> u64 {
    budgets.summary_input_limit.saturating_sub(u64::from(
        output_budget.saturating_sub(budgets.summary_output_budget),
    ))
}

#[allow(clippy::too_many_arguments)]
async fn reduce_summary(
    mut request: super::summarizer::SummaryRequest,
    operation: &dyn super::summarizer::SummaryOperation,
    engine: &super::ContextEngine,
    budgets: rustx_model::context::engine::CompactionBudgets,
    output_budget: &mut u32,
    output_ceiling: u32,
    cut: &rustx_model::context::resources::ResourceReadCut,
    cancellation: &CancellationSignal,
    before_call: &(dyn Fn() -> Result<(), ContextError> + Send + Sync),
) -> Result<super::summarizer::SummaryGeneration, ContextError> {
    let budget = operation.budget();
    loop {
        budget.check_start(cancellation)?;
        request.output_tokens = Some(*output_budget);
        let limit = summary_input_limit(budgets, *output_budget);
        let estimate = operation.preview(&request)?.map_or_else(
            || engine.estimate_model_input(&request.model_input().messages.into(), "", &[]),
            |preview| engine.estimate_frozen_request(&preview),
        );
        if estimate > limit {
            return Err(ContextError::new(
                ContextErrorKind::CannotFit,
                format!(
                    "summary input capacity: Summary reduction request estimate={estimate}, summary input limit estimate={limit}; no source was discarded; estimates are not provider usage"
                ),
            ));
        }
        before_call()?;
        match operation
            .prepare()?
            .summarize(request.clone(), Some(cut.clone()))
            .await
        {
            Err(error) if error.kind == ContextErrorKind::SummaryFormatChanged => {}
            Err(error)
                if error.kind == ContextErrorKind::SummaryOutputExhausted
                    && *output_budget < output_ceiling =>
            {
                budget.charge_recovery(cancellation)?;
                *output_budget = output_budget.saturating_mul(2).min(output_ceiling);
            }
            Ok(summary) if summary.text.trim().is_empty() => {
                return Err(ContextError::new(
                    ContextErrorKind::SummaryFailed,
                    "Summary reduction returned empty content",
                ));
            }
            result => return result,
        }
    }
}

fn advance_carryover<'a>(
    constraints: &mut CompactionConstraints<'a>,
    next: &mut usize,
    budget: &super::compaction_budget::CompactionBudget,
    cancellation: &CancellationSignal,
) -> Result<Option<rustx_model::input::CarryoverDetailLevel>, ContextError> {
    let alternatives: &'a [super::engine::CompactionCarryover] = constraints.carryover_fallbacks;
    let Some(alternative) = alternatives.get(*next) else {
        return Ok(None);
    };
    let valid_level = alternative.level != rustx_model::input::CarryoverDetailLevel::Full
        && (*next == 0 || alternatives[*next - 1].level < alternative.level);
    let valid_value = match (constraints.carryover, &alternative.value, alternative.level) {
        (Some(_), None, rustx_model::input::CarryoverDetailLevel::Omitted) => true,
        (Some(current), Some(value), level)
            if level != rustx_model::input::CarryoverDetailLevel::Omitted =>
        {
            current.degraded(level) == *value
        }
        _ => false,
    };
    if !valid_level || !valid_value {
        return Err(ContextError::new(
            ContextErrorKind::InvalidConfiguration,
            "carryover alternatives must be frozen, ordered degradations of the admitted value",
        ));
    }
    budget.charge_recovery(cancellation)?;
    *next += 1;
    constraints.carryover = alternative.value.as_ref();
    if constraints.carryover.is_none() {
        constraints.carryover_anchor = None;
    }
    Ok(Some(alternative.level))
}

impl From<rustx_model::context::checkpoint::CheckpointError> for CompactionExecutionError {
    fn from(error: rustx_model::context::checkpoint::CheckpointError) -> Self {
        match error {
            rustx_model::context::checkpoint::CheckpointError::Invalid(message) => {
                ContextError::new(ContextErrorKind::MalformedHistory, message).into()
            }
            rustx_model::context::checkpoint::CheckpointError::Capacity(message) => {
                ContextError::new(ContextErrorKind::CannotFit, message).into()
            }
        }
    }
}

pub(crate) fn resource_failure(error: rustx_session::StoreError) -> CompactionExecutionError {
    match error {
        rustx_session::StoreError::ResourceBoundExceeded(message) => {
            ContextError::new(ContextErrorKind::CannotFit, message).into()
        }
        error => CompactionExecutionError::Durable(error.to_string()),
    }
}

#[cfg(test)]
mod provenance_tests;

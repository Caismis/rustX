//! Native context readings: a provider-measured request or the deterministic
//! rebuilt context committed by compaction. Neither uses browser-visible history.

#[cfg(test)]
use rustx_events::types::RuntimeEvent;
#[cfg(test)]
use rustx_session::StoreError;
#[cfg(test)]
use rustx_session::context_resources::measure;
#[cfg(test)]
use rustx_session::presentation::{FactQuery, FactScope};

use rustx_transcript::context::occupancy::{ContextBreakdown, ContextOccupancy};

#[cfg(test)]
pub(crate) fn read(
    store: &rustx_session::Session,
    through: u64,
) -> Result<Option<ContextOccupancy>, StoreError> {
    let events = store.read_presentation_events(&FactQuery {
        scope: FactScope::ContextReading,
        kinds: vec![
            "model_request_completed",
            "model_request_failed",
            "compaction_completed",
        ],
        before: None,
        after: 0,
        ascending: false,
        through,
        limit: 1,
    })?;
    match events.first().map(|event| &event.event) {
        Some(
            RuntimeEvent::ModelRequestCompleted {
                owner: rustx_model::snapshot::ModelRequestOwner::Agent { .. },
                request_id,
                usage: Some(usage),
                ..
            }
            | RuntimeEvent::ModelRequestFailed {
                owner: rustx_model::snapshot::ModelRequestOwner::Agent { .. },
                request_id,
                usage: Some(usage),
                ..
            },
        ) => measure(usage, &store.load_request_snapshot(request_id)?),
        Some(RuntimeEvent::CompactionCompleted { occupancy, .. }) => Ok(occupancy.clone()),
        None => store.load_inherited_occupancy(),
        Some(_) => Err(StoreError::InvalidReference(
            "context reading index returned non-primary Journal evidence".into(),
        )),
    }
}

pub(crate) fn estimate(
    input_tokens: u64,
    context_window_tokens: u64,
    model: &str,
    system: &str,
    tools: &[rustx_transcript::tools::types::ModelToolDefinition],
) -> ContextOccupancy {
    use rustx_host::tokens::TokenEstimator as _;
    let estimator = rustx_host::tokens::DefaultTokenEstimator;
    let base = estimator.estimate_input(&[], "", &[]);
    let system_tokens = estimator
        .estimate_input(&[], system, &[])
        .saturating_sub(base);
    let tool_tokens = estimator
        .estimate_input(&[], "", tools)
        .saturating_sub(base);
    ContextOccupancy {
        estimated: true,
        input_tokens,
        context_window_tokens,
        model: model.to_owned(),
        breakdown: ContextBreakdown {
            system_tokens,
            tool_tokens,
            message_tokens: input_tokens.saturating_sub(system_tokens.saturating_add(tool_tokens)),
        },
    }
}

#[cfg(test)]
pub(crate) fn inherit(
    turns: &[rustx_session::reading::TurnReadingProvenance],
    canonical: &[rustx_transcript::message::types::MessageBlock],
    projections: &[rustx_session::projection::ProjectionCheckpoint],
) -> Option<ContextOccupancy> {
    let turn = turns.iter().rev().find(|turn| {
        turn.execution
            .as_ref()
            .is_some_and(|execution| execution.model_requests > 0)
    });
    if let Some(checkpoint) = projections.last() {
        let last_turn_position = turn.and_then(|turn| {
            turn.process_message_ids
                .iter()
                .filter_map(|id| {
                    canonical
                        .iter()
                        .position(|message| message.id() == id)
                        .map(|i| i as u64 + 1)
                })
                .max()
        });
        if last_turn_position
            .is_none_or(|position| position <= checkpoint.candidate.base_frontier.0)
        {
            return checkpoint.occupancy.clone();
        }
    }
    turn.and_then(|turn| turn.execution.as_ref())
        .and_then(|execution| execution.occupancy.clone())
}

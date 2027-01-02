#[cfg(test)]
use super::MessageId;
use super::{Arc, ConversationObservation};

pub(super) fn source_value<T>(value: T) -> Arc<super::super::domain::SourceValue<T>> {
    Arc::new(super::super::domain::SourceValue::new(Arc::new(value)))
}
pub(super) fn prepare_display_sources(observation: &ConversationObservation) {
    match observation {
        ConversationObservation::Published { observation, .. }
        | ConversationObservation::CollectionProof { observation, .. }
        | ConversationObservation::ToolOccurrenceProof { observation, .. } => {
            prepare_display_sources(observation);
        }
        ConversationObservation::ObservationBatch(values)
        | ConversationObservation::JournalBatch {
            observations: values,
            ..
        } => {
            for value in values {
                prepare_display_sources(value);
            }
        }
        ConversationObservation::Resources { model, display, .. } => {
            model.prepare();
            display.prepare();
        }
        ConversationObservation::SessionModelChanged { model } => model.prepare(),
        _ => {}
    }
}
pub(super) fn native_actor_transition(observation: &ConversationObservation) -> bool {
    match observation {
        ConversationObservation::Published { observation, .. } => {
            native_actor_transition(observation)
        }
        ConversationObservation::AttemptAdmitted { .. }
        | ConversationObservation::CanonicalCommitted { .. }
        | ConversationObservation::SessionModelChanged { .. }
        | ConversationObservation::Capability { .. }
        | ConversationObservation::Resources { .. }
        | ConversationObservation::GoalChanged(_)
        | ConversationObservation::Workflow(_)
        | ConversationObservation::PendingHead { .. }
        | ConversationObservation::InteractionPending { .. }
        | ConversationObservation::InteractionSettled { .. }
        | ConversationObservation::Shutdown => true,
        #[cfg(test)]
        ConversationObservation::InteractionRemoved { .. } => true,
        ConversationObservation::CollectionProof {
            owner, observation, ..
        } => {
            matches!(
                (*owner, observation.as_ref()),
                ("agents", ConversationObservation::SubagentLifecycle { .. })
                    | ("jobs", ConversationObservation::Background(_))
            )
        }
        ConversationObservation::ObservationBatch(items) => {
            !items.is_empty() && items.iter().all(native_actor_transition)
        }
        _ => false,
    }
}
pub(super) fn observation_domain_sources(
    observation: &ConversationObservation,
) -> Vec<Arc<super::super::domain::DomainSource>> {
    use super::super::domain::DomainSource;
    match observation {
        ConversationObservation::Published { observation, .. }
        | ConversationObservation::CollectionProof { observation, .. }
        | ConversationObservation::ToolOccurrenceProof { observation, .. } => {
            observation_domain_sources(observation)
        }
        ConversationObservation::ObservationBatch(observations)
        | ConversationObservation::JournalBatch { observations, .. } => observations
            .iter()
            .flat_map(observation_domain_sources)
            .collect(),
        ConversationObservation::GoalChanged(view) => {
            vec![Arc::new(DomainSource::Goal(source_value(view.clone())))]
        }
        ConversationObservation::AttemptAdmitted { model, .. } => vec![Arc::new(
            DomainSource::AttemptModel(source_value(model.clone())),
        )],
        ConversationObservation::SessionModelChanged { model } => {
            vec![Arc::new(DomainSource::Model(source_value(model.clone())))]
        }
        ConversationObservation::Capability { source } => vec![Arc::new(DomainSource::Capability(
            source_value(source.clone()),
        ))],
        ConversationObservation::Resources {
            model,
            capability,
            display,
            ..
        } => vec![
            Arc::new(DomainSource::Resources(source_value(display.clone()))),
            Arc::new(DomainSource::Model(source_value(model.clone()))),
            Arc::new(DomainSource::Capability(source_value(capability.clone()))),
            Arc::new(DomainSource::Catalog(source_value(model.catalog_source()))),
        ],
        _ => Vec::new(),
    }
}
#[cfg(test)]
pub(super) fn observation_terminal_positions(
    store: &rustx_session::SessionReader,
    observation: &ConversationObservation,
    through: Option<u64>,
) -> Vec<(
    crate::runtime::identity::AttemptId,
    rustx_transcript::durable::canonical::TranscriptCursor,
)> {
    match observation {
        ConversationObservation::Published {
            journal_sequence,
            observation,
        } => observation_terminal_positions(store, observation, Some(*journal_sequence)),
        ConversationObservation::JournalBatch {
            observations,
            through,
        } => observations
            .iter()
            .flat_map(|observation| observation_terminal_positions(store, observation, *through))
            .take(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS)
            .collect(),
        #[cfg(test)]
        ConversationObservation::Event { attempt_id, event }
            if super::super::projection::views::is_attempt_terminal(event) =>
        {
            through
                .and_then(|through| store.observation_attempt_summary(attempt_id, through).ok())
                .and_then(|summary| summary.terminal_event_id)
                .and_then(|identity| store.event_transcript_cursor(&identity).ok().flatten())
                .map(|cursor| (attempt_id.clone(), cursor))
                .into_iter()
                .collect()
        }
        _ => Vec::new(),
    }
}
#[cfg(test)]
pub(super) fn observation_headers(
    store: &rustx_session::SessionReader,
    observation: &ConversationObservation,
) -> Vec<(
    MessageId,
    rustx_session::observation::MessageHeader,
    Option<rustx_session::working_set::SurfaceRevision>,
)> {
    observation
        .facts()
        .flat_map(|fact| match fact {
            ConversationObservation::Committed { block, .. } => store
                .message_header(block.id())
                .ok()
                .flatten()
                .map(|header| {
                    let revision = store.message_append_revision(block.id()).ok().flatten();
                    (block.id().clone(), header, revision)
                })
                .into_iter()
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .take(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS)
        .collect()
}

//! Historical model projections, separate from the native execution Trace.
use crate::context::checkpoint::ProjectionActivationId;
use crate::observation::head::RuntimeClientProjectionHeadView;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectionPage {
    pub records: Vec<RuntimeClientProjectionHeadView>,
    pub next_activation: Option<ProjectionActivationId>,
}
pub(crate) fn page(
    store: &dyn crate::durable::ConversationStore,
    through: u64,
    after: ProjectionActivationId,
    limit: usize,
) -> Result<ProjectionPage, crate::durable::ConversationStoreError> {
    let page = store.projection_timeline_at_journal_cut(through, after, limit)?;
    Ok(ProjectionPage {
        records: page
            .records
            .into_iter()
            .map(|checkpoint| {
                store.observation_projection_activation(checkpoint.activation.activation)
            })
            .collect::<Result<_, _>>()?,
        next_activation: page.next_activation,
    })
}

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
    use crate::observation::trace::bounds::{TRACE_PAGE_BYTES, encoded_len};
    let timeline = store.projection_timeline_at_journal_cut(through, after, limit)?;
    let mut records: Vec<RuntimeClientProjectionHeadView> = Vec::new();
    let mut bytes = 2usize;
    let mut next_activation = timeline.next_activation;
    for checkpoint in timeline.records {
        let detail = store.observation_projection_activation(checkpoint.activation.activation)?;
        bytes = bytes
            .saturating_add(encoded_len(&detail))
            .saturating_add(usize::from(!records.is_empty()));
        if bytes > TRACE_PAGE_BYTES
            && let Some(last) = records.last()
        {
            next_activation = Some(last.activation_id);
            break;
        }
        records.push(detail);
    }
    Ok(ProjectionPage {
        records,
        next_activation,
    })
}

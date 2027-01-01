//! Child inspection sockets have no command vocabulary.
pub(crate) mod socket;
use super::agent_observation::physical_read;
use super::{
    InspectionAnswer, InspectionQuery, InspectionReply, RuntimeAttachment, ViewError, ViewHost,
};
use std::sync::{Arc, Weak};

pub(crate) struct Inspection(Arc<RuntimeAttachment>);
pub(crate) struct InspectionRetirement(Weak<RuntimeAttachment>);

impl InspectionRetirement {
    pub(crate) fn is_alive(&self) -> bool {
        self.0.strong_count() != 0
    }
    pub(crate) fn retire(&self) {
        if let Some(attachment) = self.0.upgrade() {
            attachment.detach();
        }
    }
}
impl Inspection {
    pub(crate) fn open(host: &ViewHost) -> Result<Self, ViewError> {
        Ok(Self(Arc::new(host.attach_read_only()?)))
    }
    pub(crate) fn retirement(&self) -> InspectionRetirement {
        InspectionRetirement(Arc::downgrade(&self.0))
    }
    pub(crate) async fn answer(&self, query: InspectionQuery) -> InspectionReply {
        let id = query.id();
        match self.read(query).await {
            Ok(result) => InspectionReply {
                id,
                result: Some(result),
                error: None,
            },
            Err(error) => InspectionReply {
                id,
                result: None,
                error: Some(error),
            },
        }
    }
    async fn read(&self, query: InspectionQuery) -> Result<InspectionAnswer, ViewError> {
        let inner = self.0.read_authority()?;
        match query {
            InspectionQuery::Identity { .. } => {
                Ok(inner.inspection_identity(self.0.attachment_id().clone()))
            }
            InspectionQuery::TraceLocateTool { locator, .. } => inner
                .trace_locate_tool(locator)
                .await
                .map(|location| InspectionAnswer::TraceToolLocation { location }),
            InspectionQuery::TraceLocateWorkflow { run_id, .. } => inner
                .trace_locate_workflow(run_id)
                .await
                .map(|location| InspectionAnswer::TraceWorkflowLocation { location }),
            InspectionQuery::ObserveView { after_cursor, .. } => inner
                .observe_view(self.0.attachment_id(), after_cursor)
                .await
                .map(|view| InspectionAnswer::CurrentView { view }),
            InspectionQuery::InteractionPageGet {
                interaction,
                path,
                offset,
                limit,
                ..
            } => inner
                .interaction_fields_async(&interaction, &path, offset, limit)
                .await
                .map(InspectionAnswer::InteractionFields),
            InspectionQuery::InteractionValueRead {
                interaction,
                path,
                offset,
                max_bytes,
                ..
            } => inner
                .interaction_value_read_async(&interaction, &path, (offset, max_bytes))
                .await
                .map(InspectionAnswer::InteractionValueChunk),
            InspectionQuery::CheckpointGet { .. } => {
                // Source repair waits for the projection worker. Keep the executor
                // free to run it, even with a single Tokio worker.
                physical_read(inner.reserve_inspection()?, move || inner.checkpoint())
                    .await
                    .map(|checkpoint| InspectionAnswer::Checkpoint {
                        checkpoint: Box::new(checkpoint),
                    })
            }
            InspectionQuery::TracePageGet {
                before,
                limit,
                records,
                ..
            } => physical_read(inner.reserve_inspection()?, move || {
                inner.trace_page(before, limit, records)
            })
            .await
            .map(InspectionAnswer::TracePage),
            InspectionQuery::ContentRead {
                content_ref,
                offset,
                max_bytes,
                ..
            } => physical_read(inner.reserve_inspection()?, move || {
                inner.content_read(&content_ref, offset, max_bytes)
            })
            .await
            .map(|chunk| InspectionAnswer::ContentChunk { chunk }),
            InspectionQuery::CheckpointPageGet {
                cut,
                domain,
                offset,
                limit,
                ..
            } => physical_read(inner.reserve_inspection()?, move || {
                inner.checkpoint_page(&cut, &domain, offset, limit)
            })
            .await
            .map(|page| InspectionAnswer::CheckpointPage { page }),
            InspectionQuery::WorkflowTraceNode { cut, instance, .. } => {
                physical_read(inner.reserve_inspection()?, move || {
                    inner.workflow_trace_node(&cut, &instance)
                })
                .await
                .map(|node| InspectionAnswer::WorkflowTraceNode { node })
            }
            InspectionQuery::CheckpointValueRead {
                cut,
                domain,
                item_offset,
                path,
                offset,
                max_bytes,
                ..
            } => physical_read(inner.reserve_inspection()?, move || {
                inner.checkpoint_value_read(&cut, &domain, item_offset, &path, offset, max_bytes)
            })
            .await
            .map(|chunk| InspectionAnswer::CheckpointValueChunk { chunk }),
        }
    }
}

#[cfg(test)]
mod retirement_tests;

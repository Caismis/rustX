use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{TRACE_PAGE_LIMIT, TraceProjection};

use crate::durable::ConversationStoreError;
use crate::observation::trace::{TraceCursor, TracePage};
use crate::runtime::identity::{ToolCallId, ToolId};

/// Native occurrence identity owns navigation; optional inline IDs are checks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceToolLocator {
    pub occurrence: crate::observation::tool::RuntimeClientToolOccurrence,
    pub call_id: Option<ToolCallId>,
    pub tool_id: Option<ToolId>,
}

/// A contiguous native history window ending at the selected execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceToolLocation {
    pub record_id: String,
    pub page: TracePage,
}

/// A native history window containing one exact Workflow run's admitted start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceWorkflowLocation {
    pub record_id: String,
    pub page: TracePage,
}

impl TraceProjection<'_> {
    pub(crate) fn locate_workflow_at(
        &self,
        run_id: &crate::runtime::workflow::WorkflowRunId,
        cut: &crate::durable::observation::ObservationReadCut,
    ) -> Result<Option<TraceWorkflowLocation>, ConversationStoreError> {
        if cut != self.cut()? {
            return Err(ConversationStoreError::InvalidReference(
                "Workflow locator requires the captured source cut".into(),
            ));
        }
        let Some(sequence) = self
            .store
            .observation_workflow_trace_sequence(cut, run_id)?
        else {
            return Ok(None);
        };
        let record_id = TraceCursor::at(sequence).0;
        let end = TraceCursor::at(sequence.checked_add(1).ok_or_else(|| {
            ConversationStoreError::InvalidReference("Trace cursor exhausted".into())
        })?);
        let page = self.page(Some(&end), TRACE_PAGE_LIMIT)?;
        if !page.records.iter().any(|record| record.id == record_id) {
            return Err(ConversationStoreError::InvalidReference(
                "original Workflow Trace record is unavailable".into(),
            ));
        }
        Ok(Some(TraceWorkflowLocation { record_id, page }))
    }

    pub(crate) fn locate_workflow(
        &self,
        run_id: &crate::runtime::workflow::WorkflowRunId,
    ) -> Result<Option<TraceWorkflowLocation>, ConversationStoreError> {
        self.locate_workflow_at(run_id, self.cut()?)
    }

    pub(crate) fn history_tool_page(
        &self,
        locator: &TraceToolLocator,
    ) -> Result<TracePage, ConversationStoreError> {
        use crate::observation::content::CanonicalContentLocator;
        let cut = self.cut()?;
        let position = match &locator.occurrence.locator {
            CanonicalContentLocator::ByMessageId { message_id }
                if message_id.as_str().len() <= 256 =>
            {
                self.store.message_ledger_position(message_id)?
            }
            CanonicalContentLocator::ByLedgerPosition { position } => Some(*position),
            _ => {
                return Err(ConversationStoreError::InvalidReference(
                    "invalid historical Tool locator".into(),
                ));
            }
        };
        let Some(position) = position.filter(|p| (1..=cut.ledger_through).contains(p)) else {
            return Ok(TracePage::default());
        };
        let Some(sequence) = self.store.observation_tool_trace_sequence(
            cut,
            position,
            locator.occurrence.block_index,
        )?
        else {
            return Ok(TracePage::default());
        };
        if self.tool_position(locator, cut)? != Some(position) {
            return Ok(TracePage::default());
        }
        Ok(self.tool_location(sequence)?.page)
    }

    fn tool_position(
        &self,
        locator: &TraceToolLocator,
        cut: &crate::durable::observation::ObservationReadCut,
    ) -> Result<Option<u64>, ConversationStoreError> {
        if locator
            .call_id
            .as_ref()
            .is_some_and(|id| id.as_str().len() > 256)
            || locator
                .tool_id
                .as_ref()
                .is_some_and(|id| id.as_str().len() > 256)
            || matches!(&locator.occurrence.locator,crate::observation::content::CanonicalContentLocator::ByMessageId {message_id} if message_id.as_str().len()>256)
            || cut != self.cut()?
        {
            return Err(ConversationStoreError::InvalidReference(
                "invalid Tool occurrence read evidence".into(),
            ));
        }
        let page = self.store.tool_association_headers_by_locator(
            cut,
            &locator.occurrence.locator,
            u64::from(locator.occurrence.block_index.get()),
            1,
        )?;
        let Some(header) = page
            .headers
            .first()
            .filter(|header| header.block_index == locator.occurrence.block_index)
        else {
            return Ok(None);
        };
        if locator
            .call_id
            .as_ref()
            .is_some_and(|id| header.call_id.as_ref() != Some(id))
            || locator
                .tool_id
                .as_ref()
                .is_some_and(|id| header.tool_id.as_ref() != Some(id))
        {
            return Ok(None);
        }
        let crate::observation::content::CanonicalContentLocator::ByLedgerPosition { position } =
            page.locator
        else {
            return Err(ConversationStoreError::InvalidReference(
                "Tool occurrence has no native canonical position".into(),
            ));
        };
        Ok(Some(position))
    }

    pub(crate) fn locate_tool_at(
        &self,
        locator: &TraceToolLocator,
        cut: &crate::durable::observation::ObservationReadCut,
    ) -> Result<Option<TraceToolLocation>, ConversationStoreError> {
        let Some(position) = self.tool_position(locator, cut)? else {
            return Ok(None);
        };
        let Some(sequence) = self.store.observation_tool_trace_sequence(
            cut,
            position,
            locator.occurrence.block_index,
        )?
        else {
            return Ok(None);
        };
        self.tool_location(sequence).map(Some)
    }

    fn tool_location(&self, sequence: u64) -> Result<TraceToolLocation, ConversationStoreError> {
        let cursor = TraceCursor::at(sequence);
        let end = TraceCursor::at(sequence.checked_add(1).ok_or_else(|| {
            ConversationStoreError::InvalidReference("Trace cursor exhausted".into())
        })?);
        let page = self.page(Some(&end), TRACE_PAGE_LIMIT)?;
        if page
            .records
            .last()
            .is_none_or(|record| record.id != cursor.0)
        {
            return Err(ConversationStoreError::InvalidReference(
                "original Tool Trace record is unavailable".into(),
            ));
        }
        Ok(TraceToolLocation {
            record_id: cursor.0,
            page,
        })
    }

    /// Locates a canonical occurrence at the complete cut captured by `new`.
    /// A J-only `through` projection requires explicit `locate_tool_at` evidence.
    /// # Errors
    /// Invalid identities and durable read failures are explicit errors.
    pub fn locate_tool(
        &self,
        locator: &TraceToolLocator,
    ) -> Result<Option<TraceToolLocation>, ConversationStoreError> {
        let cut = self.source_cut.as_ref().ok_or_else(|| {
            ConversationStoreError::InvalidReference(
                "Tool occurrence requires complete native source cut".into(),
            )
        })?;
        self.locate_tool_at(locator, cut)
    }
}

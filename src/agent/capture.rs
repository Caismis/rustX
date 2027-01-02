//! In-crate tests can pause execution and inspect installed content.
use crate::runtime::identity::{AttemptId, ToolCallId, ToolId};
use rustx_events::types::RuntimeEvent;
use rustx_session::stream::{PublicationFrame, PublicationStreamStart};
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::tools::types::ToolProgress;

use super::AgentStatusObservation;

pub(crate) trait ExecutionCapture: Sync {
    fn observe_event(
        &self,
        attempt_id: &AttemptId,
        event: &RuntimeEvent,
        _journal_sequence: u64,
        tool_occurrence: Option<&rustx_events::types::ToolObservationOccurrence>,
        _receipt: Option<&rustx_session::observation::NativeObservationBatch>,
    );

    fn observe_committed(
        &self,
        attempt_id: &AttemptId,
        block: &MessageBlock,
        receipt: &rustx_session::TranscriptCommitReceipt,
    );

    fn observe_status(
        &self,
        observation: &AgentStatusObservation,
        source: Option<&rustx_session::StatusObservationSource>,
    );

    fn observe_contribution_status(
        &self,
        contribution: &rustx_model::context::contribution::ContributionStart,
        attempt: &AttemptId,
        turn: u32,
        source: Option<&rustx_session::StatusObservationSource>,
    ) {
        if let Some(rustx_model::context::contribution::ContributionPresentation::AgentStatus(
            status,
        )) = &contribution.presentation
        {
            self.observe_status(
                &AgentStatusObservation {
                    attempt_id: attempt.clone(),
                    turn,
                    status_message_id: contribution.message_id.clone(),
                    opportunities: contribution.opportunities.clone(),
                    post_tool_batch_anchor: contribution.post_tool_batch_anchor,
                    status: status.clone(),
                },
                source,
            );
        }
    }

    fn observe_publication_discarded(&self, _start: &PublicationStreamStart) {}

    fn observe_publication_opened(&self, attempt_id: &AttemptId, start: &PublicationStreamStart);

    fn observe_publication(
        &self,
        attempt_id: &AttemptId,
        frame: &PublicationFrame,
        output: &rustx_session::stream::ReleasedOutput,
    );

    fn observe_tool_progress(
        &self,
        _attempt_id: &AttemptId,
        _tool_call_id: &ToolCallId,
        _tool_id: &ToolId,
        _progress: &ToolProgress,
    ) {
    }
}

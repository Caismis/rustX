use super::common::{PublicationObservation, RecordingPublicationObserver};
use rustx::agent::{AgentStatusObservation, ExecutionCapture};
use rustx::runtime::identity::AttemptId;
use rustx_events::types::RuntimeEvent;
use rustx_session::stream::{PublicationFrame, PublicationStreamStart};
use rustx_transcript::message::types::MessageBlock;

impl ExecutionCapture for RecordingPublicationObserver {
    fn observe_event(
        &self,
        _attempt_id: &AttemptId,
        _event: &RuntimeEvent,
        _journal_sequence: u64,
        _tool_occurrence: Option<&rustx_events::types::ToolObservationOccurrence>,
        _receipt: Option<&rustx_session::observation::NativeObservationBatch>,
    ) {
    }

    fn observe_committed(
        &self,
        _attempt_id: &AttemptId,
        block: &MessageBlock,
        _receipt: &rustx_session::TranscriptCommitReceipt,
    ) {
        self.committed
            .lock()
            .expect("canonical notification lock")
            .push(block.clone());
    }

    fn observe_status(
        &self,
        _observation: &AgentStatusObservation,
        _source: Option<&rustx_session::StatusObservationSource>,
    ) {
    }

    fn observe_publication_opened(&self, _attempt_id: &AttemptId, start: &PublicationStreamStart) {
        self.opened
            .lock()
            .expect("publication opened lock")
            .push(start.clone());
        self.trace
            .lock()
            .expect("publication trace lock")
            .push(PublicationObservation::Opened(start.stream_id.clone()));
    }

    fn observe_publication(
        &self,
        _attempt_id: &AttemptId,
        frame: &PublicationFrame,
        _receipt: &rustx_session::stream::ReleasedOutput,
    ) {
        self.frames
            .lock()
            .expect("publication frame lock")
            .push(frame.clone());
        self.frame_count.send_modify(|count| *count += 1);
    }

    fn observe_publication_discarded(&self, start: &PublicationStreamStart) {
        self.trace
            .lock()
            .expect("publication trace lock")
            .push(PublicationObservation::Discarded(start.stream_id.clone()));
    }
}

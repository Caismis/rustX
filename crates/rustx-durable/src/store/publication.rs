//! Store contract for the durable publication plane (Issue #108).

use crate::{CommittedModelTurn, ModelTurnSettlement};
use rustx_publication::{PublicationFrame, PublicationStreamRecord, PublicationStreamStart};
use rustx_types::events::types::RuntimeEventEnvelope;
use rustx_types::message::types::MessageBlock;
use rustx_types::runtime::identity::PublicationStreamId;

use crate::{ConversationStoreError, TranscriptCommitReceipt};

/// The durable publication plane of the conversation Store (Issue #108).
///
/// Publication durability is a plane of its own, separate from provider
/// outcome (P) and canonical conversation acceptance (C). The store is the
/// authority for the ordering `C => U => P` and for the rule that a stream
/// settles exactly once; the Agent Loop may not be the only thing keeping
/// an impossible combination out of durable state.
#[allow(clippy::missing_errors_doc)]
pub trait PublicationStore: Send + Sync + 'static {
    // ---------------------------------------------------------------------
    // The durable publication plane (Issue #108, FND-03).
    //
    // Publication durability is a plane of its own, separate from provider
    // outcome (P) and canonical conversation acceptance (C). The store is the
    // authority for the ordering `C => U => P` and for the rule that a stream
    // settles exactly once; the Agent Loop may not be the only thing keeping
    // an impossible combination out of durable state.
    // ---------------------------------------------------------------------

    /// Opens one publication stream, pinning it to the exact attempt, turn,
    /// request, and provisional message identity that started it.
    ///
    /// Opening is idempotent for the identical start: re-opening the same
    /// stream with the same frozen identities succeeds and changes nothing,
    /// so a retried open cannot fork a stream. Re-opening with different
    /// identities is a [`ConversationStoreError::PublicationViolation`].
    fn open_publication_stream(
        &self,
        start: &PublicationStreamStart,
    ) -> Result<(), ConversationStoreError>;

    // ---------------------------------------------------------------------
    // The durable publication plane (Issue #108, FND-03).
    //
    // Publication durability is a plane of its own, separate from provider
    // outcome (P) and canonical conversation acceptance (C). The store is the
    // authority for the ordering `C => U => P` and for the rule that a stream
    // settles exactly once; the Agent Loop may not be the only thing keeping
    // an impossible combination out of durable state.
    // ---------------------------------------------------------------------

    /// Publishes readable live frames in memory. The flag marks the first frame
    /// held since the last durable write, which starts the persistence deadline.
    fn hold_publication_frames(
        &self,
        start: &PublicationStreamStart,
        frames: &[PublicationFrame],
    ) -> Result<(Vec<rustx_publication::PublicationFrameReceipt>, bool), ConversationStoreError>;
    /// Checkpoints any remaining held prefix under the Conversation writer lock.
    fn persist_held_publication(
        &self,
        start: &PublicationStreamStart,
    ) -> Result<(), ConversationStoreError>;

    /// Seeds a checkpoint directly in store fixtures.
    ///
    /// The first write admits the exact frozen request generation atomically
    /// with its frames. Frames must belong to one unsettled stream and must
    /// continue its sequence without a gap or a repeat. A stream that already committed U accepts no further frames.
    /// The finite receipts are constructed inside this transaction and returned
    /// only after commit; display publication requires no subsequent store read.
    #[cfg(any(test, feature = "test-hooks"))]
    fn stage_publication_frames(
        &self,
        start: &PublicationStreamStart,
        frames: &[PublicationFrame],
    ) -> Result<Vec<rustx_publication::PublicationFrameReceipt>, ConversationStoreError>;
    /// Commits **U**: the final publication frame(s) and the publication
    /// terminal marker in one transaction.
    ///
    /// There is deliberately no "write final frame, publish, then mark
    /// complete" sequence to crash inside. When no visible payload remains,
    /// the caller supplies a single
    /// [`TerminalOnly`](rustx_publication::PublicationPayload::TerminalOnly)
    /// frame, so the terminal transition always has a frame to commit
    /// atomically with its marker.
    ///
    /// The store rejects U without P: the exact request's
    /// [`RuntimeEvent::ModelRequestCompleted`](rustx_types::events::types::RuntimeEvent::ModelRequestCompleted)
    /// must already be durable.
    fn commit_publication_terminal(
        &self,
        start: &PublicationStreamStart,
        frames: &[PublicationFrame],
    ) -> Result<Vec<rustx_publication::PublicationFrameReceipt>, ConversationStoreError>;
    /// Atomically accepts ordinary model output, including provider completion,
    /// final frames and canonical acceptance. No-tool output also commits its
    /// finite inbox adoption or empty-inbox Attempt completion in this boundary.
    /// No prior provider completion is accepted by this operation.
    fn settle_model_turn(
        &self,
        settlement: ModelTurnSettlement<'_>,
    ) -> Result<CommittedModelTurn, ConversationStoreError>;

    /// Commits **C** for a published stream as one compound transition.
    ///
    /// The transition validates that the exact stream is publication-complete
    /// (U committed, still unsettled), appends the canonical Assistant Ledger
    /// fact, advances the Surface, records `AssistantMessageCommitted`, and
    /// clears the stream's publication staging — all in one transaction. The
    /// store rejects C without U, and rejects C for a stream that already
    /// ended as an aborted Assistant.
    /// Workflow-owned preparation retains its separate owner boundary.
    fn commit_canonical_publication(
        &self,
        stream_id: &PublicationStreamId,
        message: &MessageBlock,
        event: RuntimeEventEnvelope,
    ) -> Result<(RuntimeEventEnvelope, TranscriptCommitReceipt), ConversationStoreError>;
    /// Settles a generation as an aborted Assistant. A live writer includes
    /// its held output, while recovery sees the last durable prefix.
    fn abort_publication(
        &self,
        start: &PublicationStreamStart,
        timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<AbortedPublication>, ConversationStoreError> {
        self.settle_interrupted_publication(start, timestamp, None)
            .map(|(partial, _)| partial)
    }

    /// Records the request failure and converts the partial in one transaction.
    fn settle_interrupted_publication(
        &self,
        start: &PublicationStreamStart,
        timestamp: chrono::DateTime<chrono::Utc>,
        failure: Option<RuntimeEventEnvelope>,
    ) -> Result<(Option<AbortedPublication>, Option<RuntimeEventEnvelope>), ConversationStoreError>;

    /// Loads stream generations still open after the last committed transition.
    fn load_unsettled_publication_streams(
        &self,
    ) -> Result<Vec<PublicationStreamRecord>, ConversationStoreError>;
}

pub struct AbortedPublication {
    pub message: MessageBlock,
    pub event: RuntimeEventEnvelope,
    pub receipt: TranscriptCommitReceipt,
}

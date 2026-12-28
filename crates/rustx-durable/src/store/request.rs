//! Store contract for immutable Request Snapshots and the model-turn start transition.

use crate::model::snapshot::ModelRequestOwner;
use crate::model::snapshot::RequestSnapshot;
use chrono::{DateTime, Utc};
use rustx_types::events::types::RuntimeEventEnvelope;
use rustx_types::message::types::MessageBlock;
use rustx_types::model::types::ModelRequest;
use rustx_types::runtime::identity::{AttemptId, MessageId, RequestId};

use crate::{ConversationStoreError, TranscriptCommitReceipt, TranscriptCursor};

/// Authenticated frozen permission facts, without materializing selected history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestPermissionState {
    pub projection_activation: rustx_types::context::checkpoint::ProjectionActivationId,
    pub permission_mode: rustx_types::runtime::types::ApprovalMode,
    pub task_message: Option<MessageId>,
}

/// The durable receipt of one model-turn-start transition.
///
/// The receipt carries the complete start-owned Event Journal sequence in
/// durable order. `NewlyCommitted` is the only disposition that publishes
/// those events through the live observation seam; `IdempotentReplay` is an
/// exact historical verification and must not replay its facts to observers.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelTurnStartCommit {
    /// Native admission evidence installed only after successful transaction commit.
    pub verified_snapshot: Option<Box<RequestSnapshot>>,
    pub status_sources: Vec<StatusObservationSource>,
    /// Commit-owned canonical context descriptors; never reloaded at a later head.
    pub context_receipts: Vec<TranscriptCommitReceipt>,
    /// The `ModelRequestStarted` fact, first in the committed sequence.
    pub started: RuntimeEventEnvelope,
    /// The status emission facts committed immediately after `started`, in
    /// the prepared emission order (which is also durable sequence order).
    pub contribution_emissions: Vec<RuntimeEventEnvelope>,
    /// Whether this call inserted the transition or only verified it.
    pub disposition: ModelTurnStartCommitDisposition,
}

impl ModelTurnStartCommit {
    /// Proves the immutable prepared values are precisely those validated at commit.
    /// This proof does not reload mutable current history after the start frontier.
    #[must_use]
    pub fn accepts_prepared(
        &self,
        snapshot: &RequestSnapshot,
        request: &rustx_types::model::types::ModelRequest,
    ) -> bool {
        self.verified_snapshot
            .as_deref()
            .is_some_and(|verified| verified == snapshot)
            && snapshot.input.messages().same_input(&request.messages)
            && snapshot.invocation == request.invocation
            && snapshot.effective_system_prompt == request.effective_system_prompt
            && snapshot.tool_definitions == request.tools
            && snapshot.images == request.images
            && snapshot.continuation == request.continuation
            && snapshot.continuation_source == request.continuation_source
    }
    /// Returns every start-owned event in exact durable sequence order.
    pub fn events(&self) -> impl Iterator<Item = &RuntimeEventEnvelope> {
        std::iter::once(&self.started).chain(self.contribution_emissions.iter())
    }
}

/// Whether a model-turn-start receipt committed new durable facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelTurnStartCommitDisposition {
    /// The transition was committed by this call.
    NewlyCommitted,
    /// The exact transition was already committed and was verified again.
    IdempotentReplay,
}

/// Exact canonical sources selected by the native model-turn-start transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusObservationSource {
    pub contribution_ordinal: u64,
    pub request_id: rustx_types::runtime::identity::RequestId,
    pub locator: rustx_types::observation::content::CanonicalContentLocator,
    pub rendered_ref: Option<rustx_types::observation::content::ContentRef>,
    pub target_locator: Option<rustx_types::observation::content::CanonicalContentLocator>,
    pub target_transcript: Option<TranscriptCursor>,
    pub target_metadata_ref: Option<rustx_types::observation::content::ContentRef>,
}

/// A semantic contribution emission and its journal position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContributionEmissionRecord {
    /// Registration-bound producer namespace.
    pub producer: rustx_types::runtime::identity::ContextContributorIdentity,
    /// Stable semantic reminder identity.
    pub key: String,
    /// Fingerprint of the bounded relevant content that was emitted.
    pub fingerprint: String,
    /// The durable event timestamp.
    pub emitted_at: DateTime<Utc>,
    /// The exact model request start that made the emission visible.
    pub request_id: RequestId,
    /// The exact canonical Agent Status User message referenced by the fact.
    pub canonical_message_id: MessageId,
    /// The store-assigned Todo progress sequence at which the corresponding
    /// model-turn start became durable. This is the reminder's cooldown
    /// origin, not an evaluation coordinate supplied by the caller.
    pub logical_step_origin: u64,
    /// The Event Journal sequence of the emission fact.
    pub event_sequence: u64,
}

/// The read-only bounded suppression-history view used during status
/// preparation.
pub trait ContributionEmissionLookup: Send + Sync {
    /// Reads the latest durable emission for one semantic module/key pair.
    ///
    /// # Errors
    ///
    /// Returns the conversation-store error when the bounded lookup cannot be
    /// completed or its durable row is malformed.
    fn latest_contribution_emission(
        &self,
        producer: &rustx_types::runtime::identity::ContextContributorIdentity,
        key: &str,
    ) -> Result<Option<ContributionEmissionRecord>, ConversationStoreError>;

    /// Reads the current conversation-owned Todo progress sequence through a
    /// bounded projection. One unit is one newly committed first request of a
    /// logical primary model step; overflow retries do not advance it.
    /// Preparation only reads this value, and it never schedules work.
    ///
    /// # Errors
    ///
    /// Returns the conversation-store error when the bounded lookup fails.
    fn current_logical_step_progress(&self) -> Result<u64, ConversationStoreError>;
}

/// A bounded page of immutable Request Snapshots.
#[derive(Debug, Clone, PartialEq)]
pub struct RequestSnapshotPage {
    /// Snapshots ordered by their durable `ModelRequestStarted` sequence.
    pub snapshots: Vec<RequestSnapshot>,
    /// The exclusive cursor for the next page, when this page is non-empty.
    pub next_sequence: Option<u64>,
}

impl<T: RequestStore + ?Sized> ContributionEmissionLookup for T {
    fn latest_contribution_emission(
        &self,
        producer: &rustx_types::runtime::identity::ContextContributorIdentity,
        key: &str,
    ) -> Result<Option<ContributionEmissionRecord>, ConversationStoreError> {
        RequestStore::latest_contribution_emission(self, producer, key)
    }

    fn current_logical_step_progress(&self) -> Result<u64, ConversationStoreError> {
        RequestStore::current_logical_step_progress(self)
    }
}

/// Pending input committed with its consuming request.
pub struct StagedModelAdmission<'a> {
    pub batch: &'a crate::inbound::InboundBatch,
    /// Only a new attempt owns the attempt and turn start events.
    pub start: Option<[RuntimeEventEnvelope; 2]>,
}

/// Placement and lifecycle facts committed before the request or terminal.
pub struct ModelAdmissionCommit {
    pub adopted: crate::AdoptedBatch,
    pub events: Vec<RuntimeEventEnvelope>,
}

pub struct ModelStartCommit {
    pub request: ModelTurnStartCommit,
    pub admission: Option<ModelAdmissionCommit>,
}

/// Child usage is the difference between the durable logical step sequence
/// and its value at ownership commit. Retries never advance that sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivationBudget {
    pub activation: rustx_types::runtime::identity::SubagentId,
    pub expires_at: DateTime<Utc>,
    pub calls: u64,
}

impl ActivationBudget {
    pub const CALL_LIMIT: u64 = 100;

    #[must_use]
    pub fn exhausted(&self) -> bool {
        self.calls >= Self::CALL_LIMIT
    }

    #[must_use]
    pub fn report_only(&self) -> bool {
        self.calls == Self::CALL_LIMIT - 1
    }
}

/// The immutable Request Snapshot domain of the conversation Store: the atomic
/// model-turn start, its frozen request evidence, contribution emissions, and
/// the attempt terminal that replaces pending carryover.
#[allow(clippy::missing_errors_doc)]
pub trait RequestStore: Send + Sync + 'static {
    /// A root conversation has no activation budget.
    fn activation_budget(&self) -> Result<Option<ActivationBudget>, ConversationStoreError>;

    /// A Workflow Agent owns a private conversation for its entire visit.
    /// Only the first premature final answer can claim a corrective turn.
    fn consume_workflow_correction(&self) -> Result<bool, ConversationStoreError>;

    /// Current context only. A fork owns its own request starts and directory.
    fn code_mode_state(&self) -> Result<Option<crate::CodeModeState>, ConversationStoreError>;

    /// Last committed Direct presentation in the active context, including an empty catalog.
    fn direct_declarations(
        &self,
    ) -> Result<Option<crate::DirectDeclarations>, ConversationStoreError>;

    /// Reads the ownership recorded by the exact request-start Journal fact.
    /// Missing or inconsistent ownership for an existing request is an error.
    fn load_request_owner(
        &self,
        request_id: &RequestId,
    ) -> Result<Option<ModelRequestOwner>, ConversationStoreError>;

    /// Bounded native Attempt outline, including immutable copied origins.
    /// Native opening-input ownership for one actual Attempt at a Journal cut.
    fn attempt_prompt(
        &self,
        attempt: &AttemptId,
        through: u64,
    ) -> Result<Option<MessageId>, ConversationStoreError>;
    /// Commits one model-turn start atomically (Issue #12, M9b): the
    /// request-scoped canonical context messages (Ledger append + Surface
    /// advance), the immutable Request Snapshot, and the exact
    /// `ModelRequestStarted` evidence and, when the prepared request carries
    /// Agent Status, the exact canonical status message, emission facts, and
    /// latest-emission projection in **one** transaction.
    ///
    /// This is the one durable request-start transition of every actual
    /// primary model request — the first turn, every tool→model
    /// continuation, every recovered continuation, every transient retry, and
    /// every overflow retry.
    /// A successful commit is the durable fact that the model request
    /// started; a failure commits none of the inputs. When the snapshot names
    /// the pending unresolved-output source for the initial request of its
    /// logical step, this same transaction freezes the exact request-only
    /// representation and anchor and clears the pending pointer. Cancellation
    /// before this commit therefore leaves the pointer untouched; retries do
    /// not re-read or consume it. The Agent Loop
    /// arbitrates cancellation against exactly this commit, so a
    /// `RequestSnapshot` is always evidence of an actually started model
    /// request and request-scoped context never becomes canonical without
    /// its request starting.
    ///
    /// The store validates structure and durability only; it owns no
    /// cancellation policy. A fresh commit returns a typed receipt containing
    /// every newly committed start-owned event in Event Journal sequence
    /// order. An exact retry returns the same events with an
    /// [`ModelTurnStartCommitDisposition::IdempotentReplay`] disposition, so a
    /// live observer can avoid replaying historical facts. A conflicting
    /// retry is rejected.
    fn commit_model_turn_start(
        &self,
        context: &[MessageBlock],
        snapshot: &RequestSnapshot,
        timestamp: DateTime<Utc>,
    ) -> Result<ModelTurnStartCommit, ConversationStoreError> {
        Ok(self
            .commit_model_start_with_admission(context, snapshot, timestamp, None)?
            .expect("an ordinary request has no staged admission to invalidate")
            .request)
    }

    /// Returns `None` if the staged admission must be prepared again.
    fn commit_model_start_with_admission(
        &self,
        context: &[MessageBlock],
        snapshot: &RequestSnapshot,
        timestamp: DateTime<Utc>,
        admission: Option<StagedModelAdmission<'_>>,
    ) -> Result<Option<ModelStartCommit>, ConversationStoreError>;

    /// Records the reached lifecycle facts and captures the unchanged inbox on a pre-dispatch exit.
    fn settle_model_admission(
        &self,
        attempt: RuntimeEventEnvelope,
        turn: Option<RuntimeEventEnvelope>,
        terminal: RuntimeEventEnvelope,
    ) -> Result<
        (
            Vec<RuntimeEventEnvelope>,
            crate::reading::ConversationReadCut,
        ),
        ConversationStoreError,
    >;

    /// Reads the most recent journal emission for the producer and semantic key.
    fn latest_contribution_emission(
        &self,
        producer: &rustx_types::runtime::identity::ContextContributorIdentity,
        key: &str,
    ) -> Result<Option<ContributionEmissionRecord>, ConversationStoreError>;
    /// Reads the bounded Todo progress sequence used by the concrete Todo
    /// reminder policy. It advances only in the fresh logical model-turn
    /// start transaction, never for request-scoped context or Agent Status
    /// appends.
    fn current_logical_step_progress(&self) -> Result<u64, ConversationStoreError>;
    /// Reads the committed request's authenticated permission metadata only.
    /// Selected input and historical tool associations remain deferred to full reads.
    fn load_request_permission_state(
        &self,
        request_id: &RequestId,
    ) -> Result<RequestPermissionState, ConversationStoreError>;
    /// Loads one immutable Request Snapshot on demand.
    fn load_request_snapshot(
        &self,
        request_id: &RequestId,
    ) -> Result<RequestSnapshot, ConversationStoreError>;
    /// Reconstructs a historical provider-neutral request entirely from
    /// durable Request Snapshot, Surface, and Ledger facts.
    fn reconstruct_model_request(
        &self,
        request_id: &RequestId,
    ) -> Result<ModelRequest, ConversationStoreError>;
    /// Reads a bounded page of immutable Request Snapshots in durable request
    /// start order. `after_sequence` is an exclusive Event Journal sequence
    /// cursor; the returned cursor is the last snapshot's start sequence.
    fn read_request_snapshots(
        &self,
        after_sequence: Option<u64>,
        limit: usize,
    ) -> Result<RequestSnapshotPage, ConversationStoreError>;
}

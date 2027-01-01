//! Immutable Request Snapshots and the model-turn start transition.

use crate::model::snapshot::RequestSnapshot;
use chrono::{DateTime, Utc};
use rustx_events::types::RuntimeEventEnvelope;
#[cfg(any(test, feature = "test-hooks"))]
use rustx_transcript::message::types::MessageBlock;

use rustx_identity::MessageId;
use rustx_identity::RequestId;

use {
    crate::{StoreError, TranscriptCommitReceipt},
    rustx_transcript::durable::canonical::TranscriptCursor,
};

/// Authenticated frozen permission facts, without materializing selected history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestPermissionState {
    pub projection_activation: rustx_model::context::checkpoint::ProjectionActivationId,
    pub permission_mode: rustx_declarations::runtime::permission::mode::ExecutionPermissionMode,
    pub task_message: Option<MessageId>,
}

impl From<&crate::model::snapshot::RequestSnapshot> for RequestPermissionState {
    fn from(snapshot: &crate::model::snapshot::RequestSnapshot) -> Self {
        Self {
            projection_activation: snapshot.history_cut.activation,
            permission_mode: snapshot.permission_mode,
            task_message: snapshot.permission_task_message.clone(),
        }
    }
}

/// The durable receipt of one model-turn-start transition.
///
/// The receipt carries the complete start-owned Event Journal sequence in
/// durable order. A duplicate request identity fails admission.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelTurnStartCommit {
    pub status_sources: Vec<StatusObservationSource>,
    /// Commit-owned canonical context descriptors; never reloaded at a later head.
    pub context_receipts: Vec<TranscriptCommitReceipt>,
    /// The `ModelRequestStarted` fact, first in the committed sequence.
    pub started: RuntimeEventEnvelope,
    /// The status emission facts committed immediately after `started`, in
    /// the prepared emission order (which is also durable sequence order).
    pub contribution_emissions: Vec<RuntimeEventEnvelope>,
}

impl ModelTurnStartCommit {
    /// Returns every start-owned event in exact durable sequence order.
    pub fn events(&self) -> impl Iterator<Item = &RuntimeEventEnvelope> {
        std::iter::once(&self.started).chain(self.contribution_emissions.iter())
    }
}

/// Exact canonical sources selected by the native model-turn-start transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusObservationSource {
    pub contribution_ordinal: u64,
    pub request_id: rustx_identity::RequestId,
    pub locator: rustx_observation::content::CanonicalContentLocator,
    pub rendered_ref: Option<rustx_observation::content::ContentRef>,
    pub target_locator: Option<rustx_observation::content::CanonicalContentLocator>,
    pub target_transcript: Option<TranscriptCursor>,
    pub target_metadata_ref: Option<rustx_observation::content::ContentRef>,
}

/// A semantic contribution emission and its journal position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContributionEmissionRecord {
    /// Registration-bound producer namespace.
    pub producer: rustx_identity::ContextContributorIdentity,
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
        producer: &rustx_identity::ContextContributorIdentity,
        key: &str,
    ) -> Result<Option<ContributionEmissionRecord>, StoreError>;

    /// Reads the current conversation-owned Todo progress sequence through a
    /// bounded projection. One unit is one newly committed first request of a
    /// logical primary model step; overflow retries do not advance it.
    /// Preparation only reads this value, and it never schedules work.
    ///
    /// # Errors
    ///
    /// Returns the conversation-store error when the bounded lookup fails.
    fn current_logical_step_progress(&self) -> Result<u64, StoreError>;
}

/// A bounded page of immutable Request Snapshots.
#[derive(Debug, Clone, PartialEq)]
pub struct RequestSnapshotPage {
    /// Snapshots ordered by their durable `ModelRequestStarted` sequence.
    pub snapshots: Vec<RequestSnapshot>,
    /// The exclusive cursor for the next page, when this page is non-empty.
    pub next_sequence: Option<u64>,
}

impl ContributionEmissionLookup for crate::Session {
    fn latest_contribution_emission(
        &self,
        producer: &rustx_identity::ContextContributorIdentity,
        key: &str,
    ) -> Result<Option<ContributionEmissionRecord>, StoreError> {
        crate::Session::latest_contribution_emission(self, producer, key)
    }

    fn current_logical_step_progress(&self) -> Result<u64, StoreError> {
        crate::Session::current_logical_step_progress(self)
    }
}

/// Pending input committed with its consuming request.
pub struct StagedModelAdmission {
    pub batch: std::sync::Arc<crate::PendingBatch>,
    /// Only a new attempt owns the attempt and turn start events.
    pub start: Option<[RuntimeEventEnvelope; 2]>,
}

/// Placement and lifecycle facts committed before the request or terminal.
pub struct ModelAdmissionCommit {
    pub adopted: crate::AdoptedBatch,
    pub events: Vec<RuntimeEventEnvelope>,
}

pub struct ModelStartCommit {
    pub context: crate::working_set::PreparedCanonicalBatch,
    pub snapshot: RequestSnapshot,
    pub request: ModelTurnStartCommit,
    pub admission: Option<ModelAdmissionCommit>,
}

/// Child usage is the difference between the durable logical step sequence
/// and its value at ownership commit. Retries never advance that sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivationBudget {
    pub activation: rustx_identity::SubagentId,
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

#[cfg(any(test, feature = "test-hooks"))]
impl crate::Session {
    fn fixture_request_event(
        &self,
        snapshot: &RequestSnapshot,
        event: rustx_events::types::RuntimeEvent,
    ) -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            conversation_id: self.conversation_id().clone(),
            attempt_id: Some(snapshot.identity.attempt_id.clone()),
            turn_id: Some(snapshot.identity.turn.clone()),
            event_id: rustx_identity::EventId::new(""),
            sequence: 0,
            timestamp: Utc::now(),
            event,
            tool_occurrence: None,
            observation: None,
        }
    }

    pub fn open_request_turn(
        &self,
        snapshot: &RequestSnapshot,
    ) -> Result<[RuntimeEventEnvelope; 2], StoreError> {
        use rustx_events::types::RuntimeEvent;
        let mut attempt = self.fixture_request_event(
            snapshot,
            RuntimeEvent::AttemptStarted {
                attempt_id: snapshot.identity.attempt_id.clone(),
            },
        );
        attempt.turn_id = None;
        let turn = self.fixture_request_event(snapshot, RuntimeEvent::TurnStarted);
        if snapshot.identity.turn.as_str() == "1" {
            return self.commit_attempt_first_turn(attempt, turn);
        }
        Ok([
            self.append_fixture_event(attempt)?,
            self.append_fixture_event(turn)?,
        ])
    }

    pub fn fail_request_for_retry(
        &self,
        snapshot: &RequestSnapshot,
    ) -> Result<[RuntimeEventEnvelope; 2], StoreError> {
        use crate::stream::{AfterFailure, Backoff};
        let result = self.fail_fixture_request(
            snapshot,
            AfterFailure::Backoff(Backoff {
                number: snapshot.identity.retry_number + 1,
                index: snapshot.transient_retries + 1,
                maximum: snapshot.max_retries.unwrap_or(3),
                delay_ms: 0,
            }),
        )?;
        Ok([
            result.failure,
            result.retry.expect("backoff schedules a retry"),
        ])
    }

    pub(crate) fn fail_fixture_request(
        &self,
        snapshot: &RequestSnapshot,
        next: crate::stream::AfterFailure,
    ) -> Result<crate::stream::FailedRequest, StoreError> {
        use rustx_events::types::RuntimeEvent;
        let failure = self.fixture_request_event(
            snapshot,
            RuntimeEvent::ModelRequestFailed {
                owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                    identity: snapshot.identity.clone(),
                },
                request_id: snapshot.request_id.clone(),
                error: rustx_model::error::ModelError::timeout(
                    rustx_model::deadline::ModelTimeoutPhase::ResponseStart,
                ),
                usage: None,
                generation: None,
            },
        );
        let (_, result) = self.settle_interrupted_publication(
            None,
            failure.timestamp,
            Some(crate::stream::FailedRequest::new(failure, next)),
        )?;
        Ok(result.expect("failure supplied"))
    }

    pub fn commit_model_turn_start(
        &self,
        context: &[MessageBlock],
        snapshot: &RequestSnapshot,
        timestamp: DateTime<Utc>,
    ) -> Result<ModelTurnStartCommit, StoreError> {
        Ok(self
            .commit_model_start_with_admission(
                crate::working_set::PreparedCanonicalBatch(context.to_vec()),
                snapshot.clone(),
                timestamp,
                None,
            )?
            .expect("an ordinary request has no staged admission to invalidate")
            .request)
    }
}

/// A single source-owned request before an in-session version boundary.
/// This evidence never confers execution or task authorization.
pub struct LineageRequest {
    pub store: std::sync::Arc<crate::SessionReader>,
    pub header: crate::observation::TraceRequestPredecessorHeader,
    pub through: u64,
    pub permission_mode:
        Option<rustx_declarations::runtime::permission::mode::ExecutionPermissionMode>,
}

/// The catalog and directory that the model saw in the last logical step.
pub struct ToolPresentation {
    pub declarations: crate::DirectDeclarations,
    pub directory: Option<crate::CodeModeState>,
}

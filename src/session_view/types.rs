//! Session view types and bounded child inspection queries.
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::runtime::identity::{AgentId, ConversationId, ToolExecutionId};

use rustx_events::runtime::interaction::InteractionRef;

/// Version of a complete display view within one runtime incarnation.
/// Versions advance monotonically and may skip intermediate publications.
/// Only the projection assigns versions. Exhaustion closes observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[derive(schemars::JsonSchema)]
pub struct ViewCursor(u64);

impl ViewCursor {
    /// Creates a cursor from a raw value.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw cursor value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ViewCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The identity of one session view attachment.
///
/// Distinct from [`ConversationId`], [`crate::runtime::identity::AttemptId`], [`ViewCursor`],
/// and request ids: one attachment is one client session, and reconnecting
/// always receives a new attachment identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[derive(schemars::JsonSchema)]
pub struct AttachmentId(String);

impl AttachmentId {
    /// Creates an attachment identity from a string value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The attachment identity as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AttachmentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A request id scoped to exactly one attachment.
///
/// Request ids do not carry across attachments: a fresh attachment starts
/// a fresh request-id scope. The id is opaque correlation data chosen by
/// the client; the runtime never interprets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(u64);

impl RequestId {
    /// Creates a request id from a raw value.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw request id value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Only read operations supported by the child process inspection socket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub enum InspectionQuery {
    Identity {
        id: RequestId,
    },

    CheckpointGet {
        /// Attachment-scoped request id.
        id: RequestId,
    },

    TracePageGet {
        id: RequestId,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
        records: Vec<crate::observation::trace::TraceCursor>,
    },

    TraceLocateTool {
        id: RequestId,
        locator: super::trace::TraceToolLocator,
    },

    TraceLocateWorkflow {
        id: RequestId,
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
    },

    ObserveView {
        id: RequestId,
        after_cursor: ViewCursor,
    },

    ContentRead {
        id: RequestId,
        content_ref: rustx_observation::content::ContentRef,
        offset: u64,
        max_bytes: u32,
    },

    CheckpointPageGet {
        id: RequestId,
        cut: crate::observation::cut::ViewSources,
        domain: String,
        offset: u64,
        limit: usize,
    },

    WorkflowTraceNode {
        id: RequestId,
        cut: crate::observation::cut::ViewSources,
        instance: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
    },

    CheckpointValueRead {
        id: RequestId,
        cut: crate::observation::cut::ViewSources,
        domain: String,
        item_offset: u64,
        path: Vec<String>,
        offset: u64,
        max_bytes: u32,
    },

    InteractionPageGet {
        id: RequestId,
        interaction: InteractionRef,
        path: Vec<String>,
        offset: u64,
        limit: usize,
    },

    InteractionValueRead {
        id: RequestId,
        interaction: InteractionRef,
        path: Vec<String>,
        offset: u64,
        max_bytes: u32,
    },
}
impl InspectionQuery {
    #[must_use]
    pub fn id(&self) -> RequestId {
        match self {
            Self::Identity { id, .. }
            | Self::CheckpointGet { id, .. }
            | Self::TracePageGet { id, .. }
            | Self::TraceLocateTool { id, .. }
            | Self::TraceLocateWorkflow { id, .. }
            | Self::ObserveView { id, .. }
            | Self::ContentRead { id, .. }
            | Self::CheckpointPageGet { id, .. }
            | Self::WorkflowTraceNode { id, .. }
            | Self::CheckpointValueRead { id, .. }
            | Self::InteractionPageGet { id, .. }
            | Self::InteractionValueRead { id, .. } => *id,
        }
    }
}

/// One child inspection response.
///
/// Exactly one of `result`/`error` is present. The request id is echoed
/// from the corresponding request, so responses correlate correctly even
/// under request pipelining.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectionReply {
    /// The echoed attachment-scoped request id.
    pub id: RequestId,
    /// The method result, when the request succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<InspectionAnswer>,
    /// The typed protocol error, when the request failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ViewError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceRead {
    pub page: crate::observation::trace::TracePage,
    /// Complete input prefix examined, including missing and duplicate interests.
    pub refreshed: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionFields {
    pub interaction: InteractionRef,
    pub path: Vec<String>,
    pub total: u64,
    pub fields: Vec<InteractionFieldItem>,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionValueChunk {
    pub interaction: InteractionRef,
    pub path: Vec<String>,
    pub offset: u64,
    pub bytes_base64: String,
    pub readable_end: u64,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SupervisedJobs {
    pub jobs: Vec<rustx_transcript::tools::background::JobSnapshot>,
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobOutcome {
    pub job_id: ToolExecutionId,
    pub state: rustx_transcript::tools::background::BackgroundLifecycle,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentWait {
    pub agent_id: crate::runtime::identity::AgentId,
    pub activation_id: Option<crate::runtime::identity::SubagentId>,
    pub outcome: Option<crate::runtime::subagent::SubagentState>,
}

/// Only replies to read-only child inspection queries cross the socket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum InspectionAnswer {
    /// Identity of the inspected child and its current activation.
    Identity {
        /// The fresh attachment identity.
        attachment_id: AttachmentId,
        /// The conversation this runtime serves.
        conversation_id: ConversationId,
        /// The agent executed by attempts of this runtime.
        agent_id: AgentId,
        activation_id: Option<crate::runtime::identity::SubagentId>,
        read_only: bool,
    },
    /// One bounded native read cut.
    Checkpoint {
        checkpoint: Box<super::checkpoint::ViewCheckpoint>,
    },
    /// Bounded read-only Trace page of summary records.
    TracePage(TraceRead),
    TraceToolLocation {
        location: Option<super::trace::TraceToolLocation>,
    },
    TraceWorkflowLocation {
        location: Option<super::trace::TraceWorkflowLocation>,
    },
    ContentChunk {
        chunk: rustx_observation::content::ContentChunk,
    },
    CheckpointPage {
        page: super::checkpoint::CheckpointPage,
    },
    WorkflowTraceNode {
        node: Option<rustx_session::observation::WorkflowTraceNode>,
    },
    CheckpointValueChunk {
        chunk: super::checkpoint::CheckpointValueChunk,
    },
    /// Source-owned finite descriptors; key previews never grant read authority.
    InteractionFields(InteractionFields),
    InteractionValueChunk(InteractionValueChunk),

    CurrentView {
        view: Option<std::sync::Arc<super::checkpoint::ViewCheckpoint>>,
    },
}

/// One bounded member descriptor from the immutable pending source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InteractionFieldItem {
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub offset: u64,
    pub key: Option<String>,
    pub key_complete: bool,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub key_bytes: Option<u64>,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub encoded_bytes: u64,
    #[schemars(range(max = 9_007_199_254_740_991_u64))]
    pub children: u64,
    pub value: Option<serde_json::Value>,
    pub deferred: bool,
}

/// Errors reported by native session reads and commands.
///
/// Every protocol-visible failure maps to one category; provider SDK
/// errors and internal synchronization failures are never exposed as
/// protocol structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ViewError {
    /// An input may have committed; reconcile its native correlation before any new submission.
    OutcomeUnknown,
    /// A newer Session binding superseded the model selection's fence.
    ModelSelectionConflict,
    /// The request arrived without an admitted attachment.
    NotAttached,
    /// The request payload is malformed or contradictory.
    InvalidRequest {
        /// Human-readable detail.
        message: String,
    },
    /// No attempt is currently cancellable.
    NoCurrentAttempt,

    /// The interaction was no longer pending. Duplicate, stale, pre-crash,
    /// and post-quiescent responses all use this bounded contract.
    InteractionNotPending {
        /// The stale routed interaction identity.
        interaction: InteractionRef,
    },
    /// The response was typed but invalid for the pending interaction.
    InteractionInvalidResponse {
        /// The bounded validation diagnostic.
        message: String,
    },
    /// The response left the interaction pending map, but its durable settled
    /// fact could not commit (Issue #109). The interaction is settled
    /// fail-closed and the decision granted no authority; the client is told
    /// rather than shown an acceptance the durable audit does not support.
    InteractionAuditFailed {
        /// The routed interaction whose settlement was not durably recorded.
        interaction: InteractionRef,
    },
    /// The runtime has not been activated for an `ApprovalMode` update.
    ApprovalModeInactive,
    /// The runtime's durability authority rejected an `ApprovalMode` update.
    ApprovalModeDurabilityFailed {
        /// The bounded durability diagnostic.
        message: String,
    },
    /// The referenced background execution does not exist in the
    /// authoritative conversation registry.
    UnknownBackgroundExecution {
        /// The referenced execution identity.
        execution_id: ToolExecutionId,
    },
    /// The handle names no Job in the supervision scope.
    UnknownJob {
        job_id: crate::runtime::identity::JobId,
    },
    /// The owner still holds the Job and could not confirm physical settlement.
    JobSettlementUnconfirmed {
        job_id: crate::runtime::identity::JobId,
        message: String,
    },
    /// The supervised Job's owner exhausted terminal publication.
    SupervisedJobPublicationAbandoned {
        job_id: crate::runtime::identity::JobId,
    },
    /// The captured Job owner exhausted terminal publication and cannot make
    /// further lifecycle progress. Its candidate is not a durable terminal.
    JobPublicationAbandoned {
        job_id: ToolExecutionId,
    },
    /// The input frame was provably not written; no input was delivered.
    AgentNotDelivered {
        agent_id: crate::runtime::identity::AgentId,
    },
    /// An input write was attempted, but canonical acceptance was not acknowledged.
    /// Automatic replay could duplicate user guidance.
    AgentDeliveryUnknown {
        agent_id: crate::runtime::identity::AgentId,
    },
    /// Message admission is closed during settlement or activation reservation.
    AgentStopping {
        agent_id: crate::runtime::identity::AgentId,
    },
    /// No autonomous transition can make this Agent available; explicit repair is required.
    AgentSettlement {
        agent_id: crate::runtime::identity::AgentId,
    },
    UnknownAgent {
        agent_id: crate::runtime::identity::AgentId,
    },
    /// The referenced subagent child does not exist in the authoritative
    /// conversation registry (Issue #60).
    UnknownSubagent {
        /// The referenced subagent identity.
        subagent_id: crate::runtime::identity::SubagentId,
    },
    ObservationUnavailable {
        message: String,
    },
    ObservationCapacityExceeded,
    Auxiliary {
        reason: crate::runtime::auxiliary::submission::AuxiliaryFailure,
    },
    ContentSourceUnavailable,
    /// The requested byte range lies outside the authorized source frontier.
    InvalidRange,
    ReadCutExpired,
    /// The runtime is shutting down and no longer admits inbound work.
    RuntimeShutdown,
    /// Direct `turn/steer` was not admitted because the expected Turn is stale or not steerable.
    SteerUnavailable,
    /// The operation is impossible in the current authoritative runtime
    /// state.
    InvalidState {
        /// Human-readable detail.
        message: String,
    },
    /// A model configuration update could not be resolved, or new work was
    /// refused because the Session's published catalog does not admit its
    /// configured selection.
    ///
    /// The request was rejected as a whole: no session state changed and no
    /// model-configuration event was published. The message never carries a
    /// credential.
    InvalidModelConfiguration {
        /// Human-readable detail.
        message: String,
    },
    /// The session view observation stream is exhausted.
    ProjectionExhausted,
    /// A runtime-internal failure prevented the operation; no provider
    /// detail is exposed.
    RuntimeFailure {
        /// Human-readable detail.
        message: String,
    },
}

impl ViewError {
    pub(crate) fn content_read_error(error: rustx_session::StoreError) -> Self {
        let result = match error {
            rustx_session::StoreError::InvalidContentRange => Self::InvalidRange,
            rustx_session::StoreError::ObservationCutExpired => Self::ReadCutExpired,
            _ => Self::ContentSourceUnavailable,
        };
        drop(error);
        result
    }
    pub(crate) fn observation_collection_error(
        error: crate::runtime::identity::ObservationCollectionReadError,
    ) -> Self {
        use crate::runtime::identity::ObservationCollectionReadError;
        match error {
            ObservationCollectionReadError::CutExpired => Self::ReadCutExpired,
            ObservationCollectionReadError::InvalidRequest(message) => Self::InvalidRequest {
                message: message.into(),
            },
            ObservationCollectionReadError::Unavailable(message) => Self::ObservationUnavailable {
                message: message.into(),
            },
        }
    }
    pub(crate) fn observation_read_error(
        error: rustx_session::read_layout::ObservationReadError,
    ) -> Self {
        match error {
            rustx_session::read_layout::ObservationReadError::InvalidRequest(message)
            | rustx_session::read_layout::ObservationReadError::InvalidRange(message) => {
                Self::InvalidRequest {
                    message: message.into(),
                }
            }
            rustx_session::read_layout::ObservationReadError::Unavailable(message) => {
                Self::ObservationUnavailable {
                    message: message.into(),
                }
            }
        }
    }
    pub(crate) fn tool_terminal_unavailable(
        error: crate::observation::tool::ToolTerminalUnavailable,
    ) -> Self {
        Self::ObservationUnavailable {
            message: error.to_string(),
        }
    }
    pub(crate) fn observation_store_error(error: rustx_session::StoreError) -> Self {
        use rustx_session::StoreError;
        let failure = match &error {
            StoreError::ObservationCutExpired => Self::ReadCutExpired,
            StoreError::ObservationCapacityExceeded => Self::ObservationCapacityExceeded,
            StoreError::InvalidContentRange => Self::InvalidRange,
            StoreError::InvalidReference(_) | StoreError::RequestNotFound(_) => {
                Self::ContentSourceUnavailable
            }
            _ => Self::ObservationUnavailable {
                message: "native durable observation source is unavailable".into(),
            },
        };
        drop(error);
        failure
    }
}

pub use crate::session_view::snapshot::{ViewAgent, ViewJob};

#[cfg(test)]
mod tests {
    use super::{
        InspectionAnswer, InspectionQuery, InspectionReply, ViewAgent, ViewCursor, ViewError,
    };
    use chrono::{DateTime, Utc};

    use crate::runtime::identity::{ConversationId, InteractionId, ToolExecutionId};
    use rustx_events::runtime::interaction::InteractionRef;

    #[test]
    fn t14_t18_native_observation_errors_keep_cut_source_and_range_distinct() {
        use rustx_session::StoreError;
        use rustx_session::read_layout::ObservationReadError;
        assert_eq!(
            ViewError::observation_store_error(StoreError::ObservationCutExpired),
            ViewError::ReadCutExpired,
        );
        assert_eq!(
            ViewError::observation_store_error(StoreError::InvalidReference(
                "missing retained source".into()
            )),
            ViewError::ContentSourceUnavailable,
        );
        let failure = ViewError::observation_store_error(StoreError::Storage(
            "large diagnostic".repeat(100_000),
        ));
        assert!(matches!(failure, ViewError::ObservationUnavailable { .. }));
        assert!(serde_json::to_vec(&failure).unwrap().len() < 128);
        assert!(matches!(
            ViewError::observation_store_error(StoreError::InvalidContentRange),
            ViewError::InvalidRange,
        ));
        assert_eq!(
            ViewError::observation_read_error(ObservationReadError::InvalidRequest(
                "range exceeds frontier"
            )),
            ViewError::InvalidRequest {
                message: "range exceeds frontier".into()
            },
        );
        assert_eq!(
            ViewError::observation_read_error(ObservationReadError::Unavailable(
                "layout read failed"
            )),
            ViewError::ObservationUnavailable {
                message: "layout read failed".into()
            },
        );
    }
    #[test]
    fn t14_t18_native_collection_failures_do_not_request_resync() {
        use crate::runtime::identity::ObservationCollectionReadError;
        assert_eq!(
            ViewError::observation_collection_error(ObservationCollectionReadError::CutExpired),
            ViewError::ReadCutExpired
        );
        assert!(matches!(
            ViewError::observation_collection_error(ObservationCollectionReadError::Unavailable(
                "source unavailable"
            )),
            ViewError::ObservationUnavailable { .. }
        ));
        assert!(matches!(
            ViewError::observation_collection_error(
                ObservationCollectionReadError::InvalidRequest("invalid range")
            ),
            ViewError::InvalidRequest { .. }
        ));
    }

    #[test]
    fn retired_session_catalog_wire_is_rejected() {
        use serde_json::json;
        let session = "ses_01900000-0000-7000-8000-000000000001";
        let node = "node_01900000-0000-7000-8000-000000000002";
        for request in [
            json!({"method": "session_list", "id": 1, "offset": 0, "limit": 8}),
            json!({"method": "session_get", "id": 1}),
            json!({"method": "session_tree_get", "id": 1, "node_offset": 0, "history_offset": 0, "limit": 8}),
            json!({"method": "session_name", "id": 1, "name": "A"}),
            json!({"method": "session_new", "id": 1}),
            json!({"method": "session_select", "id": 1, "session_id": session, "node_id": node}),
            json!({"method": "session_clone", "id": 1}),
            json!({"method": "session_fork", "id": 1, "surface_revision": 1, "message_id": "user-a"}),
            json!({"method": "session_tree_branch", "id": 1, "surface_revision": 1, "message_id": "user-a"}),
            json!({"method": "session_delete_preview", "id": 1, "session_id": session}),
            json!({"method": "session_delete", "id": 1, "session_id": session, "expected_target_revision": "a".repeat(64)}),
            json!({"method": "session_delete_recover", "id": 1, "session_id": session}),
        ] {
            assert!(
                serde_json::from_value::<InspectionQuery>(request.clone()).is_err(),
                "{request}"
            );
        }
        for result in [
            json!({"type": "session_list", "sessions": [{"id": session, "updated_at": "2026-09-14T00:00:00Z", "active_node": node}]}),
            json!({"type": "session_deletion", "result": {"status": "deleted", "session_id": session}}),
        ] {
            assert!(
                serde_json::from_value::<InspectionAnswer>(result.clone()).is_err(),
                "{result}"
            );
        }
        for error in [
            json!({"type": "session_failure", "message": "m"}),
            json!({"type": "session_restart_required", "message": "m"}),
        ] {
            assert!(
                serde_json::from_value::<ViewError>(error.clone()).is_err(),
                "{error}"
            );
        }
    }

    #[test]
    fn interrupted_subagent_projection_serializes_as_the_current_wire_state() {
        let subagent = ViewAgent {
            once: false,
            deferred_fields: Vec::new(),
            title: "Explore task".to_owned(),
            activation_id: crate::runtime::identity::SubagentId::new("subagent-1"),
            current_activation: None,
            activation_state: crate::runtime::subagent::SubagentState::Interrupted,
            agent_id: crate::runtime::identity::AgentId::new("agent-child"),
            parent_agent_id: crate::runtime::identity::AgentId::new("agent-parent"),
            child_conversation_id: ConversationId::new("conv_15cf935a-5ce7-72bc-89a4-dbf96abf5352"),
            agent: "conformance".to_owned(),
            definition_digest: "sha256:definition".to_owned(),
            profile_digest: "sha256:profile".to_owned(),
            state: crate::runtime::subagent::AgentState::Inactive,
            detail: Some("child outcome unknown".to_owned()),
            observation: crate::runtime::subagent::SubagentObservation::default(),
            execution_profile: None,
            started_at: DateTime::parse_from_rfc3339("2026-09-02T10:00:00Z")
                .expect("timestamp")
                .with_timezone(&Utc),
            workspace: std::path::PathBuf::from("/workspace/project"),
        };

        let value = serde_json::to_value(&subagent).expect("serialize subagent projection");
        assert_eq!(value["state"], "inactive");
        assert_eq!(value["activation_state"], "interrupted");
        assert_eq!(value["agent"], "conformance");
        assert_eq!(value["definition_digest"], "sha256:definition");
        assert_eq!(value["observation"]["revision"], 0);
        assert_eq!(
            value["observation"]["activity"]["type"],
            "awaiting_activity"
        );
        assert_eq!(value["started_at"], "2026-09-02T10:00:00Z");
        let decoded: ViewAgent =
            serde_json::from_value(value).expect("deserialize subagent projection");
        assert_eq!(decoded, subagent);
    }

    #[test]
    fn unknown_methods_and_fields_are_rejected() {
        let unknown_method = r#"{"method": "future_method", "id": 1}"#;
        assert!(serde_json::from_str::<InspectionQuery>(unknown_method).is_err());
        let interaction_publish =
            r#"{"method": "interaction_publish", "id": 1, "conversation_id": "forged"}"#;
        assert!(
            serde_json::from_str::<InspectionQuery>(interaction_publish).is_err(),
            "child inspection cannot publish an interaction"
        );
        let unknown_field = r#"{"method": "checkpoint_get", "id": 1, "extra": true}"#;
        assert!(serde_json::from_str::<InspectionQuery>(unknown_field).is_err());
    }

    #[test]
    fn child_inspection_accepts_flat_read_answers_only() {
        use serde_json::json;
        let interaction = InteractionRef::new(
            ConversationId::new("conv_01900000-0000-7000-8000-000000000087"),
            InteractionId::new("pending-source"),
        );
        for wire in [
            json!({"type":"trace_page","page":{"read_cut":null,"records":[],"next_cursor":null},"refreshed":0}),
            json!({"type":"interaction_fields", "interaction":interaction, "path":[],
                   "total":0, "fields":[], "next_offset":null}),
            json!({"type":"interaction_value_chunk", "interaction":interaction, "path":[],
                   "offset":0, "bytes_base64":"YQ==", "readable_end":1, "next_offset":null}),
        ] {
            let answer: InspectionAnswer = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(answer).unwrap(), wire);
        }
        for command in [
            "model_set",
            "shutdown_completed",
            "context_compaction_skipped",
        ] {
            assert!(serde_json::from_value::<InspectionAnswer>(json!({"type":command})).is_err());
        }
    }

    #[test]
    fn responses_correlate_request_ids() {
        let response = InspectionReply {
            id: super::RequestId::new(42),
            result: Some(InspectionAnswer::CurrentView { view: None }),
            error: None,
        };
        let value = serde_json::to_value(&response).expect("serialize");
        assert_eq!(value["id"], 42);
        assert!(value.get("error").is_none());
        let decoded: InspectionReply = serde_json::from_value(value).expect("deserialize");
        assert_eq!(decoded, response);
    }

    #[test]
    fn view_timeout_has_no_request_or_event_payload() {
        let result = InspectionAnswer::CurrentView { view: None };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["type"], "current_view");
        assert!(value.get("id").is_none());
        assert!(value.get("event").is_none());
        assert_eq!(
            serde_json::from_value::<InspectionAnswer>(value).unwrap(),
            result
        );
    }
    #[test]
    fn typed_errors_round_trip() {
        let cases = [
            ViewError::NoCurrentAttempt,
            ViewError::InteractionNotPending {
                interaction: InteractionRef::new(
                    ConversationId::new("conv_413055e0-cb3a-7c6d-89b6-b446a98e0ad1"),
                    InteractionId::new("attempt-1-interaction-1"),
                ),
            },
            ViewError::InteractionInvalidResponse {
                message: "bounded".to_owned(),
            },
            ViewError::UnknownBackgroundExecution {
                execution_id: ToolExecutionId::new("exec_215a03ee-2332-70b6-8e2d-634da8066f98"),
            },
            ViewError::ObservationUnavailable {
                message: "store closed".into(),
            },
            ViewError::RuntimeShutdown,
        ];
        for error in cases {
            let value = serde_json::to_value(&error).expect("serialize");
            let decoded: ViewError = serde_json::from_value(value).expect("deserialize");
            assert_eq!(decoded, error);
        }
    }

    #[test]
    fn cursor_is_a_distinct_domain() {
        let cursor = ViewCursor::new(7);
        assert_eq!(cursor.get(), 7);
        assert_eq!(cursor.to_string(), "7");
        let value = serde_json::to_value(cursor).expect("serialize");
        assert_eq!(value, serde_json::json!(7));
    }
}

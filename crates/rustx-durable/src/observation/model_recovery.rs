//! Retry and retained-draft presentation at a native Journal cut.
use chrono::{DateTime, Utc};
use rustx_types::events::types::ModelRetryRecovery;
use rustx_types::model::error::ModelErrorKind;
use rustx_types::runtime::identity::{AttemptId, ConversationId, RequestId, TurnId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::transcript::RuntimeClientTranscriptCursor;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelStepKey {
    pub conversation_id: ConversationId,
    pub attempt_id: AttemptId,
    pub step_id: TurnId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AbortedDraftProvenance {
    Superseded,
    Failed,
    UserCancelled,
    Interrupted,
    Cancelled,
}

/// The cursor identifies either the inline Assistant row or its deferred descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AbortedAssistantDraft {
    pub cursor: RuntimeClientTranscriptCursor,
    pub step: ModelStepKey,
    pub request_id: RequestId,
    /// Pending until a retry schedule or Attempt terminal commits.
    pub provenance: Option<AbortedDraftProvenance>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelRetryState {
    Scheduled,
    Started,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelRetryEntry {
    pub failed_request_id: RequestId,
    pub failure_kind: ModelErrorKind,
    #[schemars(length(max = 256))]
    pub failure_message: String,
    pub scheduled_at: DateTime<Utc>,
    /// The Journal position at which this schedule became durable.
    pub scheduled_sequence: u64,
    pub retry_delay_ms: Option<u64>,
    pub retry_index: u32,
    pub retry_max: u32,
    pub recovery: ModelRetryRecovery,
    pub state: ModelRetryState,
    /// Preserved after closure. Absent when the retry never started.
    pub started_request_id: Option<RequestId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelRetryChain {
    pub step: ModelStepKey,
    pub entries: Vec<ModelRetryEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelRecoveryView {
    pub drafts: Vec<AbortedAssistantDraft>,
    pub chains: Vec<ModelRetryChain>,
}

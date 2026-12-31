//! Frozen lifecycle obligations. A claim is committed before a backend may start.
use crate::ConversationStoreError;
use chrono::{DateTime, Utc};
use rustx_types::events::types::RuntimeEventEnvelope;
use rustx_types::hooks::{HookDisposition, HookOutcome, HookPhase};
use rustx_types::message::types::UserMessageBlock;
use rustx_types::runtime::identity::{AttemptId, ToolCallId, TurnId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FrozenHook {
    pub document: Option<std::path::PathBuf>,
    pub document_revision: Option<String>,
    pub ledger_anchor: Option<rustx_types::runtime::identity::MessageId>,
    pub scoped_rule_id: String,
    pub source_revision: String,
    /// Normalized authored rule; credential bindings remain unresolved references.
    pub authored_rule: Value,
    pub target: Value,
    pub deadline_seconds: rustx_types::Seconds,
    pub tool_call_id: Option<ToolCallId>,
    pub input: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HookOccurrence {
    pub key: String,
    pub phase: HookPhase,
    pub attempt_id: Option<AttemptId>,
    pub turn_id: Option<TurnId>,
    pub phase_budget_seconds: rustx_types::Seconds,
    pub rules: Vec<FrozenHook>,
}

impl HookOccurrence {
    #[must_use]
    pub fn run_id(
        &self,
        conversation: &rustx_types::runtime::identity::ConversationId,
        ordinal: usize,
    ) -> String {
        let identity = serde_json::to_vec(&(conversation.as_str(), &self.key, ordinal))
            .expect("hook identity contains only strings and an ordinal");
        blake3::hash(&identity).to_hex().to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookFence {
    pub occurrence_key: String,
    pub ordinal: usize,
    pub owner_id: String,
    pub claim_epoch: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookClaim {
    pub fence: HookFence,
    pub deadline_seconds: rustx_types::Seconds,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookClaimResult {
    Claimed(HookClaim),
    BudgetExhausted,
    AlreadyClaimed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HookRun {
    pub rule: FrozenHook,
    pub state: HookRunState,
    pub fence: Option<HookFence>,
    pub outcome: Option<HookOutcome>,
    pub disposition: Option<HookDisposition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookRunState {
    Pending,
    DispatchClaimed,
    ResultRecorded,
    Settled,
}

/// Hook effects owned by the same transaction as all canonical sibling results.
pub enum ToolBatchHooks {
    None,
    Live {
        pre: Option<Box<HookOccurrence>>,
        /// Known gate decisions that acquired canonical effect in this batch.
        gates: Vec<(HookFence, HookDisposition)>,
        /// Matched executor-started observers in canonical call order.
        observations: Option<Box<HookOccurrence>>,
        cancelled: bool,
        now: DateTime<Utc>,
    },
    /// The native recovery owner is abandoning the interrupted Attempt.
    Repair(AttemptId),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HookInputAction {
    Submit,
    Queue,
    StartOrSteer { target: Option<AttemptId> },
    Edit { expected: crate::PendingInboundRef },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HookSubmission {
    pub correlation: String,
    pub action: HookInputAction,
    pub content: Vec<rustx_types::message::types::UserContentBlock>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookSubmissionReservation {
    Reserved,
    AlreadyRecorded,
    IneligibleEdit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum HookSubmissionStatus {
    Checking,
    Authorized,
    Accepted,
    Rejected { reason: String },
    Unconsumed,
}

pub use rustx_types::hooks::{StopBoundary, StopBoundaryState};

pub trait HookStore: Send + Sync {
    fn latest_attempt_human(
        &self,
        attempt: &AttemptId,
    ) -> Result<Option<UserMessageBlock>, ConversationStoreError>;
    fn unfinished_request_hook(&self) -> Result<Option<HookOccurrence>, ConversationStoreError>;
    fn unfinished_after_run(&self) -> Result<Option<HookOccurrence>, ConversationStoreError>;
    fn complete_after_stop(
        &self,
        event: RuntimeEventEnvelope,
        plan: Option<&HookOccurrence>,
    ) -> Result<RuntimeEventEnvelope, ConversationStoreError>;
    fn stop_boundary(&self) -> Result<Option<StopBoundary>, ConversationStoreError>;
    fn queue_hook_continuation(
        &self,
        boundary: &StopBoundary,
        gates: &[(HookFence, HookDisposition)],
        reason: &str,
    ) -> Result<StopBoundary, ConversationStoreError>;
    fn reserve_hook_submission(
        &self,
        plan: &HookOccurrence,
        submission: &HookSubmission,
        now: DateTime<Utc>,
    ) -> Result<HookSubmissionReservation, ConversationStoreError>;
    fn record_submission_decision(
        &self,
        key: &str,
        reason: Option<&str>,
        gates: &[(HookFence, HookDisposition)],
    ) -> Result<(), ConversationStoreError>;
    fn displace_submission(
        &self,
        key: &str,
        disposition: HookDisposition,
    ) -> Result<(), ConversationStoreError>;
    fn hook_submission_status(
        &self,
        correlation: &str,
    ) -> Result<Option<HookSubmissionStatus>, ConversationStoreError>;
    fn unfinished_submissions(
        &self,
    ) -> Result<Vec<(String, HookSubmission)>, ConversationStoreError>;
    fn reserve_hook_occurrence(
        &self,
        occurrence: &HookOccurrence,
        runnable_at: Option<DateTime<Utc>>,
    ) -> Result<(), ConversationStoreError>;
    fn start_hook_budget(
        &self,
        key: &str,
        now: DateTime<Utc>,
    ) -> Result<(), ConversationStoreError>;
    fn claim_hook_run(
        &self,
        key: &str,
        ordinal: usize,
        owner: &str,
        now: DateTime<Utc>,
        monotonic_elapsed_ms: u64,
    ) -> Result<HookClaimResult, ConversationStoreError>;
    fn record_hook_result(
        &self,
        fence: &HookFence,
        outcome: &HookOutcome,
        elapsed_ms: u64,
    ) -> Result<(), ConversationStoreError> {
        self.record_hook_evidence(fence, outcome, None, elapsed_ms)
    }
    fn record_hook_evidence(
        &self,
        fence: &HookFence,
        outcome: &HookOutcome,
        evidence: Option<&rustx_types::hooks::HookEvidence>,
        elapsed_ms: u64,
    ) -> Result<(), ConversationStoreError>;
    fn settle_hook_run(
        &self,
        fence: &HookFence,
        disposition: HookDisposition,
    ) -> Result<(), ConversationStoreError>;
    /// Native retirement is serialized with a competing claim or result write.
    /// Pending work is never launched and confirmed evidence survives retirement.
    fn retire_hook_run(
        &self,
        key: &str,
        ordinal: usize,
        disposition: HookDisposition,
    ) -> Result<(), ConversationStoreError>;
    /// Called under exclusive recovery ownership before resuming a surviving decision boundary.
    fn recover_hook_owner(&self, key: &str, owner: &str) -> Result<(), ConversationStoreError>;
    fn read_hook_occurrence(
        &self,
        key: &str,
    ) -> Result<Option<HookOccurrence>, ConversationStoreError>;
    /// Checkpoint recovered elapsed time and anchor subsequent waits to this
    /// writer's monotonic clock before returning the remaining phase budget.
    fn checkpoint_hook_budget(
        &self,
        key: &str,
        now: DateTime<Utc>,
    ) -> Result<u64, ConversationStoreError>;
    fn read_hook_runs(&self, key: &str) -> Result<Vec<HookRun>, ConversationStoreError>;
}

/// Correlates retries of one edit independently of the pending revision and text.
#[must_use]
pub fn edit_correlation(edit_id: &str) -> Option<String> {
    crate::inbox::valid_public_input_id(edit_id).then(|| format!("hook-edit:{edit_id}"))
}

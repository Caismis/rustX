//! Frozen lifecycle obligations. A claim is committed before a backend may start.
use crate::StoreError;
use chrono::{DateTime, Utc};
use rustx_identity::{AttemptId, ToolCallId, TurnId};
use rustx_transcript::hooks::{HookDisposition, HookOutcome, HookPhase};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FrozenHook {
    pub document: Option<std::path::PathBuf>,
    pub document_revision: Option<String>,
    pub ledger_anchor: Option<rustx_identity::MessageId>,
    pub scoped_rule_id: String,
    pub source_revision: String,
    /// Normalized authored rule; credential bindings remain unresolved references.
    pub authored_rule: Value,
    pub target: Value,
    pub deadline_seconds: rustx_execution_protocol::Seconds,
    pub tool_call_id: Option<ToolCallId>,
    pub input: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HookOccurrence {
    pub key: String,
    pub phase: HookPhase,
    pub attempt_id: Option<AttemptId>,
    pub turn_id: Option<TurnId>,
    pub phase_budget_seconds: rustx_execution_protocol::Seconds,
    pub rules: Vec<FrozenHook>,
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
    pub deadline_seconds: rustx_execution_protocol::Seconds,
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
    pub content: Vec<rustx_transcript::message::types::UserContentBlock>,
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

impl crate::Session {
    pub fn record_hook_result(
        &self,
        fence: &HookFence,
        outcome: &HookOutcome,
        elapsed_ms: u64,
    ) -> Result<(), StoreError> {
        self.record_hook_evidence(fence, outcome, None, elapsed_ms)
    }
}

/// Correlates retries of one edit independently of the pending revision and text.
#[must_use]
pub fn edit_correlation(edit_id: &str) -> Option<String> {
    crate::inbox::valid_public_input_id(edit_id).then(|| format!("hook-edit:{edit_id}"))
}

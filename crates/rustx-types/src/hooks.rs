//! Native lifecycle phases and the decisions their external handlers may return.
use serde::{Deserialize, Serialize};

#[derive(
    Clone, Copy, Debug, Deserialize, Serialize, schemars::JsonSchema, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum HookPhase {
    SessionStart,
    UserPromptSubmit,
    BeforeModelRequest,
    PreToolUse,
    PostToolUse,
    Stop,
    AfterRun,
}

#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema, PartialEq, Eq)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub enum HookDecision {
    Allow,
    Deny { reason: String },
    Observe,
    AdditionalContext { text: String },
    ContinueOnce { reason: String },
}

impl HookPhase {
    pub fn accepts(self, decision: &HookDecision) -> bool {
        match self {
            Self::SessionStart | Self::UserPromptSubmit | Self::PreToolUse => {
                matches!(decision, HookDecision::Allow | HookDecision::Deny { .. })
            }
            Self::BeforeModelRequest => matches!(
                decision,
                HookDecision::Observe | HookDecision::AdditionalContext { .. }
            ),
            Self::PostToolUse | Self::AfterRun => matches!(decision, HookDecision::Observe),
            Self::Stop => matches!(
                decision,
                HookDecision::Allow | HookDecision::ContinueOnce { .. }
            ),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum HookOutcome {
    Returned { reply: HookDecision },
    HandlerFailed { detail: String },
    TimedOut,
    OutcomeUnknown,
    PhaseBudgetExhausted,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, schemars::JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HookDisposition {
    Applied,
    Observed,
    Included,
    Omitted,
    Denied,
    PhaseBudgetExhausted,
    SkippedByNativePolicy,
    SkippedAfterDecision,
    SkippedAfterPriorFailure,
    DisplacedByCancellation,
    DisplacedBySteering,
    DisplacedByRecoveryTerminal,
    DisplacedByRevision,
    ObservedBeforeAttemptTerminal,
    RecordedBeforeRecoveryTerminal,
}

#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HookRunIdentity {
    pub ledger_position: Option<u64>,
    pub run_id: String,
    pub phase: HookPhase,
    pub scoped_rule_id: String,
    pub tool_call_id: Option<crate::runtime::identity::ToolCallId>,
}

/// Allowlisted original backend evidence. Binary streams carry an explicit omission.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema, PartialEq)]
#[serde(tag = "backend", rename_all = "snake_case", deny_unknown_fields)]
pub enum HookEvidence {
    Command {
        stdout: HookStream,
        stderr: HookStream,
        exit_code: Option<i32>,
        physical_settlement_proven: bool,
    },
    McpTool {
        arguments: serde_json::Value,
        reply: Option<serde_json::Value>,
        reply_omitted: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema, PartialEq)]
pub struct HookStream {
    pub text: Option<String>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct StopBoundary {
    pub attempt_id: crate::runtime::identity::AttemptId,
    pub turn_id: crate::runtime::identity::TurnId,
    pub key: String,
    pub finish_reason: crate::model::finish::ModelFinishReason,
    pub state: StopBoundaryState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum StopBoundaryState {
    PendingHooks,
    ContinuationQueued { reason: String },
    Spent,
}

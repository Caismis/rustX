//! Durable Goal lifecycle types.
use crate::runtime::identity::{AttemptId, MessageId};
use serde::{Deserialize, Serialize};

/// Exact observation required by every mutation of an existing Goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalRef {
    pub id: String,
    pub revision: u64,
}

/// Durable lifecycle phase. An Active Goal can be disarmed by configuration.
///
/// - `Active`: continuation requires armed pursuit and remaining budget.
/// - `Paused` / `Blocked`: continuation is not authorized.
/// - `Complete`: terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
#[cfg_attr(verus_only, derive(Structural))]
pub enum GoalPhase {
    Active,
    Paused,
    Blocked,
    Complete,
}

/// Durable pursuit authorization. Enabling the extension cannot re-arm a Goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(verus_only, derive(Structural))]
pub enum GoalActivation {
    Armed,
    Disarmed,
}

/// Trusted origin supplied by runtime, never by model arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub enum GoalOrigin {
    HumanAttempt {
        message_id: MessageId,
        attempt_id: AttemptId,
    },
    RuntimeControl,
}

/// Authoritative bounded durable record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct GoalSnapshot {
    pub reference: GoalRef,
    pub objective: String,
    pub phase: GoalPhase,
    pub activation: GoalActivation,
    pub blocked_reason: Option<String>,
    pub autonomous_round_budget: u32,
    pub autonomous_rounds_consumed: u32,
    pub origin: GoalOrigin,
    pub last_round_message_id: Option<MessageId>,
}

#[cfg(verus_only)]
use vstd::prelude::*;

#[cfg(verus_only)]
verus! {
    #[verifier::external_type_specification]
    pub struct VGoalRef(GoalRef);
    #[verifier::external_type_specification]
    pub struct VGoalPhase(GoalPhase);
    #[verifier::external_type_specification]
    pub struct VGoalActivation(GoalActivation);
    #[verifier::external_type_specification]
    pub struct VGoalOrigin(GoalOrigin);
    #[verifier::external_type_specification]
    pub struct VGoalSnapshot(GoalSnapshot);
    #[verifier::external_type_specification]
    pub struct VMessageId(MessageId);
    #[verifier::external_type_specification]
    pub struct VAttemptId(AttemptId);
}

impl GoalSnapshot {
    #[must_use]
    #[cfg_attr(verus_only, verus_spec(ok => ensures
        ok == (self.phase is Active && self.activation is Armed
            && (self.autonomous_round_budget as int) - self.autonomous_rounds_consumed > 0)
    ))]
    pub fn can_continue(&self) -> bool {
        self.phase == GoalPhase::Active
            && self.activation == GoalActivation::Armed
            && self.autonomous_rounds_consumed < self.autonomous_round_budget
    }
}

/// Bounded audit vocabulary; no objective/history and no recovery authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoalFact {
    Written {
        previous: Option<GoalRef>,
        current: GoalRef,
        phase: GoalPhase,
        change: GoalChange,
    },
    RoundAdmitted {
        previous: GoalRef,
        current: GoalRef,
        round: u32,
        message_id: MessageId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GoalChange {
    Create,
    Disarm,
    Pause,
    Resume,
    Block,
    Complete,
    Edit,
    Budget,
}

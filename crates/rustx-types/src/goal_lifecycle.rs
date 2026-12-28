//! Goal durable lifecycle vocabulary: writes, transitions and journal envelopes.

use serde::{Deserialize, Serialize};

use crate::goal::{
    GoalActivation, GoalChange, GoalFact, GoalOrigin, GoalPhase, GoalRef, GoalSnapshot,
};

/// Default number of driver-admitted autonomous rounds.
pub const DEFAULT_ROUND_BUDGET: u32 = 10;
/// UTF-8 byte bound for user task data.
pub const MAX_OBJECTIVE_BYTES: usize = 8192;

/// Shared lifecycle actions. Only a user control can adjust the budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub enum GoalMutation {
    Pause,
    Resume,
    Block { reason: String },
    Complete,
    Edit { objective: String },
    Budget { rounds: u32 },
}

/// Typed Runtime Client control; an existing-state mutation always names its observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub enum GoalControl {
    Show,
    Create {
        objective: String,
        #[serde(default = "default_control_budget")]
        budget: u32,
    },
    Mutate {
        expected: GoalRef,
        mutation: GoalMutation,
    },
}

fn default_control_budget() -> u32 {
    DEFAULT_ROUND_BUDGET
}

/// Semantic refusal, including the bounded current observation for stale CAS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalRejection {
    pub reason: String,
    pub current: Option<GoalSnapshot>,
}

pub type GoalResult = Result<GoalSnapshot, Box<GoalRejection>>;

/// Durable transition inputs; admission is deliberately a separate store seam.
pub enum GoalWrite {
    /// Internal extension disablement, never a model or user command.
    Disarm,
    Create {
        objective: String,
        budget: u32,
        origin: GoalOrigin,
    },
    Mutate {
        expected: GoalRef,
        mutation: GoalMutation,
    },
}

#[must_use]
pub fn reject(reason: &str, current: Option<&GoalSnapshot>) -> Box<GoalRejection> {
    Box::new(GoalRejection {
        reason: reason.to_owned(),
        current: current.cloned(),
    })
}

#[must_use]
pub fn validate_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_OBJECTIVE_BYTES
}

#[cfg(verus_only)]
use vstd::prelude::*;

#[cfg_attr(verus_only, verus_spec(next => ensures
    next.is_some() == (!changed || revision < u64::MAX),
    next.is_some() ==> next.unwrap() == revision + (if changed { 1int } else { 0int }),
))]
fn next_revision(revision: u64, changed: bool) -> Option<u64> {
    if changed {
        revision.checked_add(1)
    } else {
        Some(revision)
    }
}

#[cfg_attr(verus_only, verus_spec(ok => ensures ok == ((limit as int) - consumed > 0)))]
fn can_resume(limit: u32, consumed: u32) -> bool {
    consumed < limit
}

#[cfg_attr(verus_only, verus_spec(ok => ensures ok == (limit != 0 && (limit as int) - consumed >= 0)))]
fn valid_budget(limit: u32, consumed: u32) -> bool {
    limit > 0 && limit >= consumed
}

fn revised(mut goal: GoalSnapshot, current: Option<&GoalSnapshot>) -> GoalResult {
    goal.reference.revision = next_revision(goal.reference.revision, current != Some(&goal))
        .ok_or_else(|| reject("Goal revision exhausted", current))?;
    Ok(goal)
}

/// Pure state machine, called within the durable write transaction.
pub fn transition(current: Option<&GoalSnapshot>, write: GoalWrite) -> GoalResult {
    match write {
        GoalWrite::Disarm => {
            let mut goal = current
                .cloned()
                .ok_or_else(|| reject("No current Goal", current))?;
            goal.activation = GoalActivation::Disarmed;
            Ok(goal)
        }
        GoalWrite::Create {
            objective,
            budget,
            origin,
        } => {
            if current
                .as_ref()
                .is_some_and(|g| g.phase != GoalPhase::Complete)
            {
                return Err(reject(
                    "An unfinished Goal already exists. Edit it or complete it before creating another Goal.",
                    current,
                ));
            }
            if !validate_text(&objective) || budget == 0 {
                return Err(reject(
                    "Objective or autonomous-round budget is out of bounds",
                    current,
                ));
            }
            let revision = current
                .as_ref()
                .map_or(Some(1), |g| next_revision(g.reference.revision, true))
                .ok_or_else(|| reject("Goal revision exhausted", current))?;
            Ok(GoalSnapshot {
                reference: GoalRef {
                    id: format!("goal-{revision}"),
                    revision,
                },
                objective,
                phase: GoalPhase::Active,
                activation: GoalActivation::Armed,
                blocked_reason: None,
                autonomous_round_budget: budget,
                autonomous_rounds_consumed: 0,
                origin,
                last_round_message_id: None,
            })
        }
        GoalWrite::Mutate { expected, mutation } => mutate(current, &expected, mutation),
    }
}

fn mutate(
    current: Option<&GoalSnapshot>,
    expected: &GoalRef,
    mutation: GoalMutation,
) -> GoalResult {
    let Some(mut goal) = current.cloned() else {
        return Err(reject("No current Goal", current));
    };
    if &goal.reference != expected {
        return Err(reject(
            "Stale GoalRef; observe current state before trying again",
            current,
        ));
    }
    if goal.phase == GoalPhase::Complete {
        return if mutation == GoalMutation::Complete {
            Ok(goal)
        } else {
            Err(reject(
                "Complete is terminal. Create a new Goal for new work.",
                current,
            ))
        };
    }
    match mutation {
        GoalMutation::Pause => {
            goal.phase = GoalPhase::Paused;
            goal.activation = GoalActivation::Disarmed;
            goal.blocked_reason = None;
        }
        GoalMutation::Resume => {
            if !can_resume(
                goal.autonomous_round_budget,
                goal.autonomous_rounds_consumed,
            ) {
                return Err(reject(
                    "No autonomous rounds remain. Ask the user to adjust the budget through runtime controls before resuming.",
                    current,
                ));
            }
            goal.phase = GoalPhase::Active;
            goal.activation = GoalActivation::Armed;
            goal.blocked_reason = None;
        }
        GoalMutation::Block { reason } if validate_text(&reason) => {
            goal.phase = GoalPhase::Blocked;
            goal.activation = GoalActivation::Disarmed;
            goal.blocked_reason = Some(reason);
        }
        GoalMutation::Complete => {
            goal.phase = GoalPhase::Complete;
            goal.activation = GoalActivation::Disarmed;
            goal.blocked_reason = None;
        }
        GoalMutation::Edit { objective } if validate_text(&objective) => {
            goal.objective = objective;
        }
        GoalMutation::Budget { rounds }
            if valid_budget(rounds, goal.autonomous_rounds_consumed) =>
        {
            goal.autonomous_round_budget = rounds;
            if rounds == goal.autonomous_rounds_consumed {
                goal.activation = GoalActivation::Disarmed;
            }
        }
        _ => return Err(reject("Invalid Goal transition or value", current)),
    }
    revised(goal, current)
}

impl GoalWrite {
    #[must_use]
    pub fn change(&self) -> GoalChange {
        match self {
            Self::Disarm => GoalChange::Disarm,
            Self::Create { .. } => GoalChange::Create,
            Self::Mutate { mutation, .. } => match mutation {
                GoalMutation::Pause => GoalChange::Pause,
                GoalMutation::Resume => GoalChange::Resume,
                GoalMutation::Block { .. } => GoalChange::Block,
                GoalMutation::Complete => GoalChange::Complete,
                GoalMutation::Edit { .. } => GoalChange::Edit,
                GoalMutation::Budget { .. } => GoalChange::Budget,
            },
        }
    }
}

#[must_use]
pub fn journal_envelope(
    conversation_id: &rustx_identity::ConversationId,
    fact: GoalFact,
) -> crate::events::types::RuntimeEventEnvelope {
    crate::events::types::RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: rustx_identity::EventId::new(""),
        sequence: 0,
        conversation_id: conversation_id.clone(),
        attempt_id: None,
        turn_id: None,
        timestamp: chrono::Utc::now(),
        event: crate::events::types::RuntimeEvent::Goal { fact },
    }
}

/// Durable Goal observation. Reading this view never authorizes work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GoalView {
    pub current: Option<GoalSnapshot>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create(budget: u32) -> GoalResult {
        transition(
            None,
            GoalWrite::Create {
                objective: "Deliver".into(),
                budget,
                origin: GoalOrigin::RuntimeControl,
            },
        )
    }

    #[test]
    fn human_budget_defaults_to_ten_and_accepts_every_positive_u32() {
        let control: GoalControl =
            serde_json::from_str(r#"{"action":"create","objective":"Deliver"}"#).unwrap();
        assert!(matches!(control, GoalControl::Create { budget: 10, .. }));
        assert!(create(0).is_err());
        for budget in [1, 10, 100, 101, 200, u32::MAX] {
            let goal = create(budget).unwrap();
            assert_eq!(goal.autonomous_round_budget, budget);
            assert_eq!(goal.autonomous_rounds_consumed, 0);
        }
    }

    #[test]
    fn objective_and_block_reason_still_enforce_the_utf8_byte_limit() {
        let exact = "🙂".repeat(2048);
        for (text, valid) in [
            (format!("{exact}x"), false),
            (" \n".into(), false),
            (exact, true),
        ] {
            let created = transition(
                None,
                GoalWrite::Create {
                    objective: text.clone(),
                    budget: 200,
                    origin: GoalOrigin::RuntimeControl,
                },
            );
            assert_eq!(created.is_ok(), valid);
            let goal = create(200).unwrap();
            let blocked = transition(
                Some(&goal),
                GoalWrite::Mutate {
                    expected: goal.reference.clone(),
                    mutation: GoalMutation::Block { reason: text },
                },
            );
            assert_eq!(blocked.is_ok(), valid);
        }
    }

    #[test]
    fn every_mutation_checks_both_parts_of_the_observed_reference() {
        let original = create(1).unwrap();
        let current = transition(
            Some(&original),
            GoalWrite::Mutate {
                expected: original.reference.clone(),
                mutation: GoalMutation::Pause,
            },
        )
        .unwrap();
        let mut foreign = current.reference.clone();
        foreign.id.push_str("-other");
        for mutation in [
            GoalMutation::Pause,
            GoalMutation::Resume,
            GoalMutation::Complete,
            GoalMutation::Budget { rounds: 2 },
            GoalMutation::Block {
                reason: "hold".into(),
            },
            GoalMutation::Edit {
                objective: "updated".into(),
            },
        ] {
            let apply = |expected| {
                transition(
                    Some(&current),
                    GoalWrite::Mutate {
                        expected,
                        mutation: mutation.clone(),
                    },
                )
            };
            for stale in [&original.reference, &foreign] {
                let rejection = apply(stale.clone()).expect_err("stale revision or foreign goal");
                assert_eq!(rejection.current.as_ref(), Some(&current));
            }
            let updated = apply(current.reference.clone()).unwrap();
            assert_eq!(updated.reference.id, current.reference.id);
            let changed = !matches!(mutation, GoalMutation::Pause);
            assert_eq!(
                updated.reference.revision,
                current.reference.revision + u64::from(changed)
            );
        }
    }

    #[test]
    fn budget_and_resume_guards_at_consumption_and_revision_limits() {
        for consumed in [0, 1, u32::MAX - 1, u32::MAX] {
            let mut goal = create(u32::MAX).unwrap();
            goal.autonomous_rounds_consumed = consumed;
            for rounds in [
                0,
                1,
                consumed.saturating_sub(1),
                consumed,
                consumed.saturating_add(1),
                u32::MAX,
            ] {
                let result = transition(
                    Some(&goal),
                    GoalWrite::Mutate {
                        expected: goal.reference.clone(),
                        mutation: GoalMutation::Budget { rounds },
                    },
                );
                if rounds == 0 || rounds < consumed {
                    assert_eq!(result.unwrap_err().current.as_ref(), Some(&goal));
                    continue;
                }
                let edited = result.unwrap();
                assert_eq!(edited.autonomous_rounds_consumed, consumed);
                assert_eq!(edited.autonomous_round_budget, rounds);
                assert_eq!(edited.can_continue(), rounds > consumed);
                let resume = transition(
                    Some(&edited),
                    GoalWrite::Mutate {
                        expected: edited.reference.clone(),
                        mutation: GoalMutation::Resume,
                    },
                );
                assert_eq!(resume.is_ok(), rounds > consumed);
            }
        }
        let mut last = create(1).unwrap();
        last.reference.revision = u64::MAX;
        let disarmed = transition(Some(&last), GoalWrite::Disarm).unwrap();
        assert_eq!(disarmed.reference, last.reference);
        assert!(!disarmed.can_continue());
        let edit = |rounds| {
            transition(
                Some(&last),
                GoalWrite::Mutate {
                    expected: last.reference.clone(),
                    mutation: GoalMutation::Budget { rounds },
                },
            )
        };
        assert_eq!(edit(1).unwrap(), last);
        assert_eq!(edit(2).unwrap_err().current, Some(last));
    }

    #[test]
    fn budget_edits_preserve_consumption_across_pause_and_resume() {
        let mut goal = create(200).unwrap();
        goal.autonomous_rounds_consumed = 101;
        let apply = |goal: &GoalSnapshot, mutation| {
            transition(
                Some(goal),
                GoalWrite::Mutate {
                    expected: goal.reference.clone(),
                    mutation,
                },
            )
        };
        for rounds in [0, 100] {
            assert!(apply(&goal, GoalMutation::Budget { rounds }).is_err());
        }
        goal = apply(&goal, GoalMutation::Budget { rounds: 101 }).unwrap();
        assert_eq!(goal.autonomous_round_budget, 101);
        goal = apply(&goal, GoalMutation::Pause).unwrap();
        goal = apply(&goal, GoalMutation::Budget { rounds: 200 }).unwrap();
        goal = apply(&goal, GoalMutation::Resume).unwrap();
        assert_eq!(goal.autonomous_round_budget, 200);
        assert_eq!(goal.autonomous_rounds_consumed, 101);
    }
}

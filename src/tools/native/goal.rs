use rustx_transcript::tools::invocation::ProgrammaticResultContent;
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolExecutionResult, ToolExecutionStatus, ToolInvocation,
    ToolOrigin, ToolReplayPolicy, ToolResultContent,
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use {
    crate::goal::goal_value,
    rustx_events::goal_lifecycle::{DEFAULT_ROUND_BUDGET, GoalMutation, GoalWrite},
    rustx_transcript::goal::{GoalOrigin, GoalRef},
};
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor, ToolRegistration},
    rustx_host::tools::ToolExecutionHandle,
};

pub(crate) const NAMES: [&str; 3] = ["get_goal", "create_goal", "update_goal"];

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetInput {}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateInput {
    objective: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum UpdateInput {
    Edit {
        goal_id: String,
        revision: u64,
        objective: String,
    },
    Pause {
        goal_id: String,
        revision: u64,
    },
    Resume {
        goal_id: String,
        revision: u64,
    },
    Complete {
        goal_id: String,
        revision: u64,
    },
    Blocked {
        goal_id: String,
        revision: u64,
        blocked_reason: String,
    },
}

impl UpdateInput {
    fn into_mutation(self) -> (GoalRef, GoalMutation) {
        let (id, revision, mutation) = match self {
            Self::Edit {
                goal_id,
                revision,
                objective,
            } => (goal_id, revision, GoalMutation::Edit { objective }),
            Self::Pause { goal_id, revision } => (goal_id, revision, GoalMutation::Pause),
            Self::Resume { goal_id, revision } => (goal_id, revision, GoalMutation::Resume),
            Self::Complete { goal_id, revision } => (goal_id, revision, GoalMutation::Complete),
            Self::Blocked {
                goal_id,
                revision,
                blocked_reason,
            } => (
                goal_id,
                revision,
                GoalMutation::Block {
                    reason: blocked_reason,
                },
            ),
        };
        (GoalRef { id, revision }, mutation)
    }
}

pub(crate) fn registrations() -> Vec<ToolRegistration> {
    [
        (NAMES[0], "Read the current Goal, its id and revision, and whether automatic pursuit is armed. Reading never creates or resumes a Goal.", super::registration::input_schema::<GetInput>()),
        (NAMES[1], "Create a persistent cross-turn Goal ONLY when the current Human request explicitly authorizes persistent autonomous pursuit (for example, keep working until the outcome is achieved). The user need not type /goal. Do not create a Goal merely because a task is hard, long, multi-step, uses many Tools, Workflows, or Subagents. Preserve the authorized objective without narrowing or expanding it. Edit an unfinished Goal in place, or complete it before starting another. Only user controls can adjust the budget.", super::registration::input_schema::<CreateInput>()),
        (NAMES[2], "Use the exact goal_id and revision from get_goal. Never automatically retry a conflict. Only edit the objective, pause, or resume automatic pursuit at the current human's request. Resume can re-arm an active Goal and never resets its budget. Mark complete only when achieved, or report a concrete blocked_reason with blocked, on this Goal's own round or at the user's request. Completion is terminal.", super::registration::input_schema::<UpdateInput>()),
    ].into_iter().map(|(name, description, input_schema)| ToolRegistration::plain(ToolDefinition {
        output_schema: Some(serde_json::json!({"type":"object","properties":{
            "goal":{"type":["object","null"],"properties":{
                "id":{"type":"string"},"revision":{"type":"integer"},"objective":{"type":"string"},
                "phase":super::registration::output_schema::<rustx_transcript::goal::GoalPhase>(),"roundsStarted":{"type":"integer"},
                "maxGoalRounds":{"type":"integer"},"blockedReason":{"type":"string"}
            },"required":["id","revision","objective","phase","roundsStarted","maxGoalRounds"]},
            "activation":super::registration::output_schema::<rustx_transcript::goal::GoalActivation>()
        },"required":["goal"]}).into()),
        id: crate::runtime::identity::ToolId::new(format!("native.{name}")),
        name: name.to_owned(), description: description.to_owned(), input_schema,
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }, Arc::new(GoalExecutor(name)))).collect()
}

struct GoalExecutor(&'static str);

impl GoalExecutor {
    fn execute(
        &self,
        arguments: Value,
        context: &ToolExecutionContext<'_>,
    ) -> Result<Value, String> {
        let owner = context
            .goal
            .as_deref()
            .ok_or("Goal is unavailable in this execution context")?;
        if self.0 == "get_goal" {
            serde_json::from_value::<GetInput>(arguments).map_err(|e| e.to_string())?;
            let view = owner.domain.view().map_err(|e| e.to_string())?;
            return Ok(goal_value(view.current.as_ref()));
        }

        let mut human = owner
            .human
            .lock()
            .expect("Goal authorization mutex poisoned");
        let write = match self.0 {
            "create_goal" => {
                let input: CreateInput =
                    serde_json::from_value(arguments).map_err(|e| e.to_string())?;
                let grant = human
                    .as_ref()
                    .filter(|grant| !grant.created)
                    .ok_or("Goal creation requires unused current Human request authorization")?;
                GoalWrite::Create {
                    objective: input.objective,
                    budget: DEFAULT_ROUND_BUDGET,
                    origin: GoalOrigin::HumanAttempt {
                        message_id: grant.message_id.clone(),
                        attempt_id: grant.attempt_id.clone(),
                    },
                }
            }
            "update_goal" => {
                let (expected, mutation) = serde_json::from_value::<UpdateInput>(arguments)
                    .map_err(|e| e.to_string())?
                    .into_mutation();
                let executing = matches!(
                    mutation,
                    GoalMutation::Complete | GoalMutation::Block { .. }
                ) && owner.executor == Some(&expected);
                if human.is_none() && !executing {
                    return Err("Goal update requires a current Human request. Only the exact admitted Goal round may report complete or blocked without one.".into());
                }
                GoalWrite::Mutate { expected, mutation }
            }
            _ => unreachable!("closed Goal command surface"),
        };
        let goal = owner
            .domain
            .write_from_tool(&owner.mailbox, write, &context.cancellation)
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?
            .map_err(|rejection| {
                let mut value = goal_value(rejection.current.as_ref());
                value["reason"] = Value::String(rejection.reason);
                value.to_string()
            })?;
        if self.0 == "create_goal" {
            human.as_mut().expect("validated creation grant").created = true;
        }
        Ok(goal_value(Some(&goal)))
    }
}

impl ToolExecutor for GoalExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let value = match self.execute(invocation.arguments, &context) {
                    Ok(value) => value,
                    Err(error) => return super::support::failed_result(error),
                };
                if let Some(output) = context.programmatic_output {
                    output.publish(
                        None,
                        ProgrammaticResultContent::Complete {
                            structured_content: Some(value.clone()),
                            content: Vec::new(),
                        },
                    );
                }
                ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Success,
                    content: vec![ToolResultContent::Json { value }],
                    duration_ms: 0,
                    exit_code: None,
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
            }),
            cancellation,
        )
    }
    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

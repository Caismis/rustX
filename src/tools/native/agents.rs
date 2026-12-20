use super::input::{decode, default_observation_timeout, positive_timeout};
use super::registration::{NativeToolRegistration, input_schema};
use super::support::{cancelled_result, failed_result, success_json};
use crate::durable::wait::PendingAgentReport;
use crate::runtime::identity::{AgentId, SubagentId};
use crate::runtime::subagent::{
    AgentControlError, AgentState, AgentWaitEvent, AgentWaitResult, SubagentRegistry,
    SubagentSnapshot, SubagentState,
};
use crate::runtime::subagent::{AgentOperation, BoundAgentTarget};
use crate::runtime::types::CancellationReason;
use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolExecutionResult, ToolInvocation, ToolOrigin,
    ToolReplayPolicy,
};
use rustx_execution_protocol::Seconds;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) const NAMES: [&str; 4] = [
    "list_agents",
    "send_message",
    "wait_agent",
    "interrupt_agent",
];
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WaitInput {
    /// Agent name or `/root/<name>` path. Omit to wait for an inbox message,
    /// a completion notice or user input.
    #[serde(default, deserialize_with = "crate::extensions::present_and_not_null")]
    agent_id: Option<String>,
    /// Positive seconds. Defaults to 30. Expiry only releases this wait.
    #[serde(
        default = "default_observation_timeout",
        deserialize_with = "positive_timeout"
    )]
    #[schemars(range(min = 0.001))]
    timeout_seconds: Seconds,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TargetInput {
    /// Agent name or `/root/<name>` path.
    agent_id: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MessageInput {
    /// Agent name or `/root/<name>` path.
    agent_id: String,
    message: String,
}

pub(crate) fn resolve_agent_target(
    prepared: &crate::tools::executor::PreparedInvocation,
    subagent: Option<&crate::runtime::subagent::NativeExecutionContext>,
) -> Result<Option<BoundAgentTarget>, String> {
    if !matches!(prepared.origin, ToolOrigin::Builtin)
        || !NAMES[1..].contains(&prepared.invocation.tool_name.as_str())
    {
        return Ok(None);
    }
    let Some(address) = prepared
        .invocation
        .arguments
        .get("agent_id")
        .and_then(Value::as_str)
    else {
        return Ok(None);
    };
    let registry = subagent
        .and_then(crate::runtime::subagent::NativeExecutionContext::agent_registry)
        .ok_or_else(|| {
            format!(
                "{} requires an admitted Agent context",
                prepared.invocation.tool_name
            )
        })?;
    registry
        .bind_agent(
            address,
            match prepared.invocation.tool_name.as_str() {
                name if name == NAMES[1] => AgentOperation::Message,
                name if name == NAMES[2] => AgentOperation::Wait,
                _ => AgentOperation::Interrupt,
            },
        )
        .map(Some)
        .map_err(|error| error.to_string())
}

fn bound_target(
    bound: Option<&BoundAgentTarget>,
    address: Option<&str>,
) -> Result<Option<BoundAgentTarget>, &'static str> {
    match (address, bound) {
        (None, _) => Ok(None),
        (Some(_), Some(id)) => Ok(Some(id.clone())),
        (Some(_), None) => Err("the Agent target was not bound before authorization"),
    }
}

fn agent_ref(registry: &SubagentRegistry, id: &AgentId) -> Value {
    registry
        .agent_task_name(id)
        .map_or_else(|| json!(id), |name| json!(name))
}

pub(super) fn definitions() -> Vec<ToolDefinition> {
    [
        (NAMES[0], "List all child Agents, newest first, with their current activation, last confirmed result and outstanding Jobs. Use agent_id for controls.", input_schema::<ListInput>(),
            json!({
                "type": "object",
                "properties": {
                    "running": {"type": "integer"},
                    "agents": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "agent_id": {"type": "string"},
                                "agent": {"type": "string"},
                                "status": {"type": "string"},
                                "background_job_ids": {
                                    "type": "array",
                                    "items": {"type": "string"}
                                },
                                "last_result": {
                                    "type": "object",
                                    "properties": {
                                        "activation_id": {"type": "string"},
                                        "status": {"type": "string"},
                                        "summary": {"type": "string"}
                                    }
                                },
                                "activation_id": {"type": "string"},
                                "description": {"type": "string"},
                                "error": {"type": "object"}
                            },
                            "required": ["agent_id", "agent", "status"]
                        }
                    }
                },
                "required": ["running", "agents"]
            })),
        (NAMES[1], "Send a message to a running Agent or resume the same inactive Agent. The receipt confirms durable delivery. activation_started indicates that the message admitted a new activation. The child may still be waiting to read it.", input_schema::<MessageInput>(),
            json!({
                "type": "object",
                "properties": {
                    "agent_id": {"type": "string"},
                    "activation_id": {"type": "string"},
                    "activation_started": {"type": "boolean"}
                },
                "required": ["agent_id", "activation_id", "activation_started"]
            })),
        (NAMES[2], "Wait for the target's exact current or latest activation, or omit agent_id to await inbox messages and completions. A completed wait collects the pending report once. New user input can end either wait. On user_input, return promptly to process the user's request. timeout_seconds defaults to 30 seconds. Expiry leaves the child running.", input_schema::<WaitInput>(),
            json!({
                "type": "object",
                "properties": {
                    "reason": {
                        "enum": ["agent_completed", "no_activation", "message", "user_input", "timed_out"]
                    },
                    "agent_id": {"type": "string"},
                    "activation_id": {"type": "string"},
                    "summary": {"type": "string"},
                    "report": {"type": "string"},
                    "runtime_archive": {"type": "string"},
                    "state": {"type": "string"},
                    "status": {"type": "string"}
                },
                "required": ["reason"]
            })),
        (NAMES[3], "Interrupt the current activation and wait for physical settlement. Handed-off Jobs survive. Manage them separately using the returned background_job_ids.", input_schema::<TargetInput>(),
            json!({
                "type": "object",
                "properties": {
                    "agent_id": {"type": "string"},
                    "activation_id": {
                        "type": ["string", "null"]
                    },
                    "outcome": {
                        "enum": ["already_inactive", "no_activation", "stopped"]
                    },
                    "background_job_ids": {
                        "type": "array",
                        "items": {"type": "string"}
                    }
                },
                "required": ["agent_id", "activation_id", "outcome", "background_job_ids"]
            })),
    ].into_iter().map(|(name, description, input_schema, output_schema)| ToolDefinition {
        output_schema: Some(output_schema.into()),
        id: super::agent_control_tool_id(name),
        name: name.into(),
        description: description.into(),
        input_schema,
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }).collect()
}

pub(super) fn registrations(
    registry: &SubagentRegistry,
    catalog: &crate::runtime::subagent::AgentCatalog,
) -> Vec<NativeToolRegistration> {
    definitions()
        .into_iter()
        .map(|definition| {
            let freeze_permissions = definition.name == NAMES[1];
            let registration =
                NativeToolRegistration::new(definition, Arc::new(AgentExecutor(registry.clone())));
            if freeze_permissions {
                super::freeze_named_agent_permissions(registration, catalog)
            } else {
                registration
            }
        })
        .collect()
}
struct AgentExecutor(SubagentRegistry);
impl ToolExecutor for AgentExecutor {
    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        let caller = context.subagent_context().cloned();
        let bound = context.bound_agent.clone();
        let save = crate::tools::managed_import::BufferedImport::new(&context);
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                if invocation.tool_name == NAMES[0] {
                    let registry = self.0.clone();
                    let list = tokio::task::spawn_blocking(move || {
                        list_agents(&registry, &invocation.arguments)
                    })
                    .await;
                    let value = match list {
                        Ok(Ok(value)) => value,
                        Ok(Err(error)) => return failed_result(error),
                        Err(error) => return failed_result(error.to_string()),
                    };
                    if matches!(
                        invocation.id,
                        crate::tools::types::ToolInvocationId::Programmatic { .. }
                    ) {
                        return success_json(value);
                    }
                    return super::support::render_list(value, save)
                        .await
                        .unwrap_or_else(failed_result);
                }
                if invocation.tool_name == NAMES[1] {
                    let input = match decode::<MessageInput>(NAMES[1], &invocation.arguments) {
                        Ok(input) => input,
                        Err(error) => return failed_result(error),
                    };
                    let Some(caller) = caller else {
                        return failed_result("send_message requires an admitted Agent context");
                    };
                    let target = match bound_target(bound.as_ref(), Some(&input.agent_id)) {
                        Ok(target) => target.expect("an addressed control has a target"),
                        Err(error) => return failed_result(error),
                    };
                    let permissions = crate::runtime::subagent::ActivationPermissions::capture(
                        caller.approval_mode(),
                        caller.resources().capability(),
                    );
                    let input_cancellation = cancellation.child_signal();
                    let origin = crate::runtime::subagent::AgentActivationOrigin::MessageTool {
                        invocation_id: invocation.id,
                    };
                    return tokio::select! {
                        biased;
                        result = self.0.send_message(
                            &target.agent,
                            &input.message,
                            origin,
                            permissions,
                            input_cancellation,
                        ) => match result {
                            Ok(accepted) => success_json(json!({
                                "agent_id": agent_ref(&self.0, &accepted.agent_id),
                                "activation_id": self.0.activation_ref(&accepted.activation_id),
                                "activation_started": accepted.resumed,
                            })),
                            Err(error) => message_error(&error),
                        },
                        () = cancellation.cancelled() => cancelled_result(cancellation.reason()),
                    };
                }
                if invocation.tool_name == NAMES[2] {
                    return observe_agent(&self.0, &invocation, bound.as_ref(), &cancellation)
                        .await;
                }
                let input = match decode::<TargetInput>(NAMES[3], &invocation.arguments) {
                    Ok(input) => input,
                    Err(error) => return failed_result(error),
                };
                let target = match bound_target(bound.as_ref(), Some(&input.agent_id)) {
                    Ok(target) => target.expect("an addressed control has a target"),
                    Err(error) => return failed_result(error),
                };
                tokio::select! {
                    result = self.0.interrupt_bound(target) => match result {
                        Ok(result) => interrupt_result(&self.0, &result),
                        Err(error) => failed_result(error.to_string()),
                    },
                    () = cancellation.cancelled() => cancelled_result(cancellation.reason()),
                }
            }),
            context.cancellation.clone(),
        )
    }
}

async fn observe_agent(
    registry: &SubagentRegistry,
    invocation: &ToolInvocation,
    bound: Option<&BoundAgentTarget>,
    cancellation: &crate::runtime::cancellation::ExecutionCancellation,
) -> ToolExecutionResult {
    let input = match decode::<WaitInput>(NAMES[2], &invocation.arguments) {
        Ok(input) => input,
        Err(error) => return failed_result(error),
    };
    let target = match bound_target(bound, input.agent_id.as_deref()) {
        Ok(target) => target,
        Err(error) => return failed_result(error),
    };
    let target = target.as_ref();
    let timeout = input.timeout_seconds.duration();
    if tokio::time::Instant::now().checked_add(timeout).is_none() {
        return failed_result("wait_agent timeout_seconds exceeds the clock range");
    }
    if let Some(wait) = crate::runtime::wait::NativeWait::current(&invocation.id) {
        return registry
            .observe_agent(target, timeout, wait, cancellation, wait_outcome)
            .await;
    }
    tokio::select! {
        biased;
        () = cancellation.cancelled() => cancelled_result(cancellation.reason()),
        result = registry.wait_bound(target, timeout) => wait_outcome(registry, result, None).0,
    }
}

fn status(state: AgentState) -> &'static str {
    match state {
        AgentState::Admitting => "admitting",
        AgentState::Active => "running",
        AgentState::Stopping => "stopping",
        AgentState::Inactive => "inactive",
        AgentState::Unavailable => "unavailable",
    }
}

fn confirmed_result(registry: &SubagentRegistry, snapshot: &SubagentSnapshot) -> Option<Value> {
    if !snapshot.is_settled() {
        return None;
    }
    let status = match snapshot.state {
        SubagentState::Succeeded => "completed",
        SubagentState::Cancelled
            if snapshot.cancel_reason
                == Some(CancellationReason::SubagentExecutionDeadlineExceeded) =>
        {
            "timed_out"
        }
        SubagentState::Cancelled => "cancelled",
        SubagentState::Failed => "failed",
        SubagentState::TimedOut => "timed_out",
        SubagentState::LimitExceeded => "limit_exceeded",
        _ => return None,
    };
    let mut result = json!({
        "activation_id": registry.activation_ref(&snapshot.subagent_id),
        "status": status,
    });
    if let Some(detail) = &snapshot.detail {
        result["summary"] = detail.chars().take(256).collect::<String>().into();
    }
    Some(result)
}

pub(crate) fn wait_outcome(
    registry: &SubagentRegistry,
    event: Result<AgentWaitEvent, AgentControlError>,
    report: Option<(SubagentId, PendingAgentReport)>,
) -> (ToolExecutionResult, Option<SubagentId>) {
    let event = match event {
        Ok(event) => event,
        Err(error) => return (failed_result(error.to_string()), None),
    };
    let mut value = match event {
        AgentWaitEvent::Completed(snapshot) if snapshot.state == SubagentState::Interrupted => {
            json!({
                "reason":"agent_completed", "status":"interrupted",
                "agent_id":agent_ref(registry, &snapshot.child_agent_id),
                "activation_id":registry.activation_ref(&snapshot.subagent_id),
            })
        }
        AgentWaitEvent::Completed(snapshot) => {
            let Some(mut result) = confirmed_result(registry, &snapshot) else {
                return (
                    failed_result(AgentControlError::Settlement.to_string()),
                    None,
                );
            };
            result["reason"] = "agent_completed".into();
            result["agent_id"] = agent_ref(registry, &snapshot.child_agent_id);
            result
        }
        AgentWaitEvent::NoActivation(agent_id) => {
            json!({"reason":"no_activation", "agent_id":agent_ref(registry, &agent_id)})
        }
        AgentWaitEvent::Message { agent_id, summary } => {
            let mut result = json!({"reason":"message", "summary":summary});
            if let Some(id) = agent_id {
                result["agent_id"] = agent_ref(registry, &id);
            }
            result
        }
        AgentWaitEvent::UserInput(target) => early_wait_result(registry, "user_input", target),
        AgentWaitEvent::TimedOut(target) => early_wait_result(registry, "timed_out", target),
    };
    if let Some((_, PendingAgentReport::Archived { runtime_archive })) = report {
        value["runtime_archive"] = runtime_archive.into();
        value["summary"] = "The child-authored preview remains in the inbox.".into();
    } else if let Some((activation, PendingAgentReport::Inline(report))) = report {
        value["report"] = report.into();
        if value.to_string().len() <= crate::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES {
            return (success_json(value), Some(activation));
        }
        value
            .as_object_mut()
            .expect("wait outcome")
            .remove("report");
        value["summary"] =
            "The full report remains in the inbox for the next model request.".into();
    }
    (success_json(value), None)
}

fn early_wait_result(
    registry: &SubagentRegistry,
    reason: &str,
    target: Option<(AgentId, crate::runtime::identity::SubagentId, AgentState)>,
) -> Value {
    match target {
        Some((agent_id, activation_id, state)) => json!({
            "reason": reason,
            "agent_id": agent_ref(registry, &agent_id),
            "activation_id": registry.activation_ref(&activation_id),
            "state": status(state),
        }),
        None => json!({ "reason": reason }),
    }
}

fn interrupt_result(registry: &SubagentRegistry, result: &AgentWaitResult) -> ToolExecutionResult {
    let Some(agent) = registry.agent_snapshot(&result.agent_id) else {
        return failed_result(AgentControlError::Settlement.to_string());
    };
    let outcome = match (&result.activation_id, &result.outcome) {
        (None, _) => "already_inactive",
        (Some(_), None) => "no_activation",
        (Some(_), Some(snapshot)) if confirmed_result(registry, snapshot).is_some() => "stopped",
        _ => return failed_result(AgentControlError::Settlement.to_string()),
    };
    let jobs = match registry.agent_background_job_ids(
        result
            .activation_id
            .as_ref()
            .filter(|_| result.outcome.is_some())
            .unwrap_or(&agent.latest_activation),
    ) {
        Ok(ids) => ids,
        Err(error) => return failed_result(error.to_string()),
    };
    success_json(json!({
        "agent_id": agent_ref(registry, &result.agent_id),
        "activation_id": result.activation_id.as_ref().map(|id| registry.activation_ref(id)),
        "outcome": outcome,
        "background_job_ids": jobs,
    }))
}

pub(crate) fn list_agents(registry: &SubagentRegistry, arguments: &Value) -> Result<Value, String> {
    decode::<ListInput>(NAMES[0], arguments)?;
    let mut running = 0;
    let mut agents = Vec::new();
    for (agent, activation) in registry.list_agents(usize::MAX).agents {
        let jobs = registry.agent_background_job_ids(&agent.latest_activation);
        let unavailable = agent.state == AgentState::Unavailable || jobs.is_err();
        let jobs = jobs.unwrap_or_default();
        let mut row = json!({
            "agent_id": agent.task_name,
            "agent": agent.agent,
            "status": if unavailable {"unavailable"} else {status(agent.state)},
        });
        if !jobs.is_empty() {
            row["background_job_ids"] = json!(jobs);
        }
        if unavailable {
            row["error"] = json!({"code":"agent_unavailable", "message":AgentControlError::Settlement.to_string()});
        } else if agent.state == AgentState::Active {
            running += 1;
        }
        if !agent.title.is_empty() {
            row["description"] = json!(agent.title);
        }
        if let Some(current) = &agent.current_activation {
            row["activation_id"] = json!(registry.activation_ref(current));
        }
        if let Some(result) = confirmed_result(registry, &activation) {
            row["last_result"] = result;
        }
        agents.push(row);
    }
    Ok(json!({ "running": running, "agents": agents }))
}

fn message_error(error: &AgentControlError) -> crate::tools::types::ToolExecutionResult {
    let delivery = match error {
        AgentControlError::NotDelivered => Some("not_delivered"),
        AgentControlError::DeliveryUnknown => Some("unknown"),
        AgentControlError::Start(crate::runtime::subagent::SubagentStartError::Cancelled) => {
            Some("not_delivered")
        }
        _ => None,
    };
    let mut result = failed_result(error.to_string());
    if let Some(delivery) = delivery {
        result
            .content
            .push(crate::tools::types::ToolResultContent::Json {
                value: serde_json::json!({ "delivery": delivery }),
            });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_has_no_cursor_and_wait_accepts_optional_target_and_positive_seconds() {
        let definitions = definitions();
        let list = jsonschema::validator_for(&definitions[0].input_schema).unwrap();
        assert!(list.is_valid(&json!({})));
        assert!(!list.is_valid(&json!({"cursor":"opaque"})));
        assert!(!list.is_valid(&json!({"limit":1})));
        let wait = jsonschema::validator_for(&definitions[2].input_schema).unwrap();
        for input in [
            json!({}),
            json!({"timeout_seconds":0.001}),
            json!({"timeout_seconds":1.001}),
            json!({"timeout_seconds":0.5}),
            json!({"agent_id":"agent-a"}),
            json!({"agent_id":"agent-a","timeout_seconds":30}),
        ] {
            assert!(wait.is_valid(&input), "{input}");
            assert!(decode::<WaitInput>(NAMES[2], &input).is_ok());
        }
        for input in [
            json!({"timeout_seconds":0}),
            json!({"timeout_ms":1}),
            json!({"timeout_seconds":0.0001}),
            json!({"timeout_seconds":-1}),
            json!({"agent_id":null}),
            json!({"cursor":"opaque"}),
        ] {
            assert!(!wait.is_valid(&input), "{input}");
        }
    }

    #[test]
    fn failed_send_preserves_proven_non_delivery_and_unknown_delivery() {
        for (error, delivery) in [
            (AgentControlError::NotDelivered, "not_delivered"),
            (AgentControlError::DeliveryUnknown, "unknown"),
        ] {
            let result = message_error(&error);
            assert!(matches!(
                result.status,
                crate::tools::types::ToolExecutionStatus::Failed { .. }
            ));
            assert!(
                matches!(&result.content[..], [crate::tools::types::ToolResultContent::Json { value }] if value["delivery"] == delivery)
            );
        }
    }
}

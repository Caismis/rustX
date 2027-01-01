use super::input::decode;
use super::registration::{NativeToolRegistration, input_schema};
use super::support::{failed_result, success_json};
use crate::runtime::identity::{AgentId, SubagentId};
use crate::runtime::subagent::{
    AgentControlError, AgentOperation, AgentState, BoundAgentTarget, SubagentRegistry,
    SubagentSnapshot, SubagentState,
};
use crate::runtime::wait::NativeWait;
use rustx_events::runtime::subagent::{AgentDelivery, ReportMode};
use rustx_session::wait::{DeliveryState, Observation};
use rustx_transcript::runtime::cancellation::ExecutionCancellation;
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::deadline::ToolProgressCapability;
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolExecutionResult, ToolInvocation, ToolOrigin,
    ToolReplayPolicy,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
};

pub(crate) const NAMES: [&str; 4] = ["agent__list", "agent__send", "agent__answer", "agent__stop"];

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    #[serde(default)]
    archived: bool,
    #[serde(default, deserialize_with = "crate::extensions::present_and_not_null")]
    #[schemars(with = "String")]
    cursor: Option<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnswerInput {
    agent_id: String,
    #[serde(default, deserialize_with = "crate::extensions::present_and_not_null")]
    #[schemars(with = "String")]
    activation_id: Option<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TargetInput {
    agent_id: String,
    activation_id: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MessageInput {
    agent_id: String,
    message: String,
    #[serde(default, deserialize_with = "crate::extensions::present_and_not_null")]
    #[schemars(with = "String")]
    activation_id: Option<String>,
    #[serde(default)]
    wait: bool,
}

pub(crate) fn resolve_agent_target(
    prepared: &crate::tools::executor::PreparedInvocation,
    recovery: Option<NativeWait>,
    subagent: Option<&crate::runtime::subagent::NativeExecutionContext>,
) -> Result<Option<BoundAgentTarget>, String> {
    let invocation = &prepared.invocation;
    let name = invocation.tool_name.as_str();
    if !matches!(prepared.origin, ToolOrigin::Builtin) || !NAMES[1..].contains(&name) {
        return Ok(None);
    }
    let registry = subagent
        .and_then(crate::runtime::subagent::NativeExecutionContext::agent_registry)
        .ok_or_else(|| format!("{name} requires an admitted Agent context"))?;
    let args = &invocation.arguments;
    let (address, activation, operation, wait) = match name {
        "agent__send" => {
            let input = decode::<MessageInput>(name, args)?;
            if let Some(wait) = recovery.or_else(|| NativeWait::current(&invocation.id))
                && let Some(record) = wait
                    .store
                    .observation_wait(&wait.owner)
                    .map_err(|e| e.to_string())?
            {
                let Observation::Delegation { activation, .. } = record.subject else {
                    return Err("different observation at this occurrence".into());
                };
                return registry
                    .bind_activation(
                        &input.agent_id,
                        AgentOperation::Wait,
                        Some(&registry.activation_ref(&activation)),
                        false,
                    )
                    .map(Some)
                    .map_err(|e| e.to_string());
            }
            (
                input.agent_id,
                input.activation_id,
                AgentOperation::Message,
                input.wait,
            )
        }
        "agent__answer" => {
            let input = decode::<AnswerInput>(name, args)?;
            (
                input.agent_id,
                input.activation_id,
                AgentOperation::Wait,
                false,
            )
        }
        _ => {
            let input = decode::<TargetInput>(name, args)?;
            (
                input.agent_id,
                Some(input.activation_id),
                AgentOperation::Interrupt,
                false,
            )
        }
    };
    registry
        .bind_activation(&address, operation, activation.as_deref(), wait)
        .map(Some)
        .map_err(|e| e.to_string())
}

pub(super) fn receipt_schema() -> Value {
    json!({"type":"object","properties":{
        "agent_id":{"type":"string"},"activation_id":{"type":"string"},"profile":{"type":"string"},"once":{"type":"boolean"},
        "status":{"enum":["running","stopping","completed","failed","cancelled","timed_out","limit_exceeded","unknown"]},
        "report":{"type":"string"},"message_id":{"type":"string"},"runtime_archive":{"type":"string"},
        "activation_started":{"type":"boolean"},"truncated":{"type":"boolean"},"reason":{"type":"string"},
        "outcome":{"type":"string"},"background_job_ids":{"type":"array","items":{"type":"string"}}
    },"required":["agent_id","activation_id","profile","once","status"]})
}

pub(super) fn definitions() -> Vec<ToolDefinition> {
    [
        (NAMES[0],"List current and resumable tasks. Include archived one-shots with archived. Continue with next_cursor.",input_schema::<ListInput>(),json!({"type":"object","properties":{"agents":{"type":"array","items":receipt_schema()},"next_cursor":{"type":"string"}},"required":["agents"]})),
        (NAMES[1],"Guide an active task or resume an inactive task in its conversation. Use wait only when resuming. One-shots cannot receive follow-ups.", input_schema::<MessageInput>(),receipt_schema()),
        (NAMES[2],"Read an exact activation's answer or the latest state. This leaves notices untouched. Reports arrive automatically. Do not poll.",input_schema::<AnswerInput>(),receipt_schema()),
        (NAMES[3],"Stop this exact activation. Check the outcome and remaining background Jobs.",input_schema::<TargetInput>(),receipt_schema()),
    ].into_iter().map(|(name, description, input_schema, output_schema)| ToolDefinition {
        output_schema: Some(output_schema.into()), id: super::agent_control_tool_id(name), name: name.into(),
        description:description.into(), input_schema, execution_policy:ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never, origin:ToolOrigin::Builtin,
    }).collect()
}

pub(super) fn registrations(
    registry: &SubagentRegistry,
    catalog: &crate::runtime::subagent::AgentCatalog,
) -> Vec<NativeToolRegistration> {
    definitions()
        .into_iter()
        .map(|definition| {
            let freeze = definition.name == NAMES[1];
            let registration =
                NativeToolRegistration::new(definition, Arc::new(AgentExecutor(registry.clone())));
            if freeze {
                super::freeze_named_agent_permissions(registration, catalog)
            } else {
                registration
            }
        })
        .collect()
}

pub(crate) fn delivery(wait: Option<&NativeWait>, mode: ReportMode) -> Option<Box<AgentDelivery>> {
    wait.map(|wait| {
        Box::new(AgentDelivery {
            mode,
            attempt: wait.owner.attempt.clone(),
            direct: wait.owner.direct.clone(),
        })
    })
}

pub(crate) async fn replay(
    registry: &SubagentRegistry,
    wait: Option<&NativeWait>,
    cancellation: &ExecutionCancellation,
) -> Option<ToolExecutionResult> {
    let wait = wait?;
    match wait.store.observation_wait(&wait.owner) {
        Ok(None) => None,
        Ok(Some(record)) => {
            let Observation::Delegation { activation, .. } = record.subject else {
                return Some(failed_result("different observation at this occurrence"));
            };
            Some(accepted(registry, &activation, Some(wait), cancellation).await)
        }
        Err(e) => Some(crate::runtime::wait::failure(cancellation, e)),
    }
}

struct Detach<'a>(Option<&'a NativeWait>);
impl Drop for Detach<'_> {
    fn drop(&mut self) {
        if let Some(wait) = self.0 {
            let _ = wait
                .store
                .detach_delegation(&wait.owner, DeliveryState::Expired);
        }
    }
}

pub(super) async fn accepted(
    registry: &SubagentRegistry,
    id: &SubagentId,
    wait: Option<&NativeWait>,
    cancellation: &ExecutionCancellation,
) -> ToolExecutionResult {
    let mut route = DeliveryState::Dispatched;
    if let Some(wait) = wait {
        let Ok(Some(record)) = wait.store.observation_wait(&wait.owner) else {
            return crate::runtime::wait::failure(cancellation, "missing activation binding");
        };
        let Observation::Delegation {
            activation,
            delivery,
        } = &record.subject
        else {
            return failed_result("not an activation");
        };
        if activation != id {
            return failed_result("mismatched activation");
        }
        route = *delivery;
        if route == DeliveryState::Waiting {
            let mut guard = Detach(Some(wait));
            let _registration = wait.ready();
            let reason = tokio::select! {
                biased;
                ()=cancellation.cancelled()=>Some(DeliveryState::Expired),
                result = registry.wait_for_report(id, crate::runtime::wait::remaining(&record)) => result.err(),
            };
            if let Some(reason) = reason
                && let Err(error) = wait.store.detach_delegation(&wait.owner, reason)
            {
                return crate::runtime::wait::failure(cancellation, error);
            }
            guard.0 = None;
            route = match wait.store.observation_wait(&wait.owner) {
                Ok(Some(rustx_session::wait::ObservationWait {
                    subject: Observation::Delegation { delivery, .. },
                    ..
                })) => delivery,
                _ => return crate::runtime::wait::failure(cancellation, "lost activation binding"),
            };
        }
    }
    let Some(snapshot) = registry.snapshot(id) else {
        return failed_result("Unknown activation");
    };
    let mut value = if route == DeliveryState::Collected {
        match answer(registry, &snapshot.child_agent_id, id).await {
            Ok(v) => v,
            Err(e) => return failed_result(e),
        }
    } else {
        receipt(registry, &snapshot)
    };
    if matches!(
        snapshot.origin,
        rustx_events::runtime::subagent::AgentActivationOrigin::MessageTool { .. }
    ) {
        value["activation_started"] = true.into();
    }
    match route {
        DeliveryState::UserInput => value["reason"] = "user_input".into(),
        DeliveryState::Expired => value["reason"] = "wait_expired".into(),
        DeliveryState::Waiting => {
            return crate::runtime::wait::failure(cancellation, "unconfirmed delivery");
        }
        _ => {}
    }
    success_json(value)
}

fn summary(registry: &SubagentRegistry, snapshot: &SubagentSnapshot) -> Value {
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
        SubagentState::Interrupted => "unknown",
        SubagentState::Stopping | SubagentState::Cancelling => "stopping",
        SubagentState::Running | SubagentState::PublishingTerminal => "running",
    };
    json!({
        "agent_id":registry.agent_task_name(&snapshot.child_agent_id),
        "activation_id":registry.activation_ref(&snapshot.subagent_id),
        "profile":snapshot.agent,"once":snapshot.origin.once(),"status":status,
        "instance_id":snapshot.child_agent_id,"child_conversation_id":snapshot.child_conversation_id,"native_activation_id":snapshot.subagent_id
    })
}

fn receipt(registry: &SubagentRegistry, snapshot: &SubagentSnapshot) -> Value {
    let mut value = summary(registry, snapshot);
    if let Some(detail) = &snapshot.detail {
        value["summary"] = detail.chars().take(256).collect::<String>().into();
    }
    match registry.agent_background_job_ids(&snapshot.subagent_id) {
        Ok(ids) if !ids.is_empty() => value["background_job_ids"] = json!(ids),
        Err(_) => value["error"] = json!({"code":"agent_unavailable"}),
        Ok(_) => {}
    }
    value
}

pub(crate) async fn answer(
    registry: &SubagentRegistry,
    agent: &AgentId,
    id: &SubagentId,
) -> Result<Value, String> {
    let snapshot = registry
        .snapshot(id)
        .filter(|s| &s.child_agent_id == agent && registry.agent_task_name(agent).is_some())
        .ok_or("Unknown activation for this task")?;
    let mut value = receipt(registry, &snapshot);
    if snapshot.state.is_terminal() {
        let answer = registry
            .report_for(id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Answer unavailable. Open the child conversation.")?;
        value["report"] = answer.text.into();
        if let Some(report) = answer.report {
            value["message_id"] = json!(report.source.message_id);
            value["truncated"] = report.archive.is_some().into();
        }
        if let Some(archive) = answer.archive {
            value["runtime_archive"] = archive.into();
        }
    }
    Ok(value)
}

struct AgentExecutor(SubagentRegistry);
impl AgentExecutor {
    async fn stop(
        &self,
        target: &BoundAgentTarget,
        id: &SubagentId,
        cancellation: &ExecutionCancellation,
    ) -> ToolExecutionResult {
        let outcome = tokio::select! {
            result=self.0.interrupt_bound(target.clone())=>result,
            ()=cancellation.cancelled()=>Err(AgentControlError::Settlement),
        };
        if let Err(error @ AgentControlError::Admission(_)) = &outcome {
            return failed_result(error.to_string());
        }
        let Some(snapshot) = self.0.snapshot(id) else {
            return failed_result("Unknown activation");
        };
        let mut value = receipt(&self.0, &snapshot);
        value["outcome"] = if outcome.is_ok() && snapshot.is_settled() {
            "stopped"
        } else if snapshot.state == SubagentState::Cancelling {
            "cancellation_requested"
        } else {
            "pending_settlement"
        }
        .into();
        success_json(value)
    }
}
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
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let name = invocation.tool_name.as_str();
                let args = &invocation.arguments;
                if name == NAMES[0] {
                    let registry = self.0.clone();
                    let arguments = args.clone();
                    return match tokio::task::spawn_blocking(move || {
                        list_agents(&registry, &arguments)
                    })
                    .await
                    {
                        Ok(Ok(v)) => success_json(v),
                        Ok(Err(e)) => failed_result(e),
                        Err(e) => failed_result(e.to_string()),
                    };
                }
                let Some(target) = context.bound_agent.as_ref() else {
                    return failed_result("The Agent was not bound before authorization");
                };
                let Some(id) = target.activation() else {
                    return failed_result("Missing activation");
                };
                if name == NAMES[2] {
                    return answer(&self.0, &target.agent, id)
                        .await
                        .map_or_else(failed_result, success_json);
                }
                if name == NAMES[1] {
                    let input = match decode::<MessageInput>(name, args) {
                        Ok(v) => v,
                        Err(e) => return failed_result(e),
                    };
                    let Some(caller) = context.subagent_context() else {
                        return failed_result("No Agent context");
                    };
                    let wait = NativeWait::current(&invocation.id);
                    if let Some(result) =
                        replay(&self.0, wait.as_ref(), &context.cancellation).await
                    {
                        return result;
                    }
                    let permissions = crate::runtime::subagent::ActivationPermissions::capture(
                        caller.approval_mode(),
                        caller.resources(),
                    );
                    let origin =
                        rustx_events::runtime::subagent::AgentActivationOrigin::MessageTool {
                            invocation_id: invocation.id,
                            delivery: delivery(
                                wait.as_ref(),
                                if input.wait {
                                    ReportMode::Wait
                                } else {
                                    ReportMode::Inbox
                                },
                            ),
                        };
                    let sent = self
                        .0
                        .send_guarded(
                            &target.agent,
                            &input.message,
                            &[],
                            origin,
                            permissions,
                            context.cancellation.child_signal(),
                            Some(target),
                        )
                        .await;
                    return match sent {
                        Ok(sent) if sent.resumed => {
                            accepted(
                                &self.0,
                                &sent.activation_id,
                                wait.as_ref(),
                                &context.cancellation,
                            )
                            .await
                        }
                        Ok(sent) => {
                            let Some(snapshot) = self.0.snapshot(&sent.activation_id) else {
                                return failed_result("Unknown activation");
                            };
                            let mut value = summary(&self.0, &snapshot);
                            value["activation_started"] = false.into();
                            value["message_id"] = json!(sent.message_id);
                            success_json(value)
                        }
                        Err(e) => message_error(&e),
                    };
                }
                self.stop(target, id, &context.cancellation).await
            }),
            cancellation,
        )
    }
}

pub(crate) fn list_agents(registry: &SubagentRegistry, arguments: &Value) -> Result<Value, String> {
    let input = decode::<ListInput>(NAMES[0], arguments)?;
    let before = input
        .cursor
        .map(|c| c.parse::<u64>().map_err(|_| "Invalid cursor"))
        .transpose()?;
    let limit = crate::runtime::subagent::MAX_AGENT_LIST_LIMIT;
    let mut page = registry
        .agent_page(before, input.archived, limit + 1)
        .agents;
    let more = page.len() > limit;
    page.truncate(limit);
    let mut value = json!({"agents":[]});
    if more && let Some((agent, _)) = page.last() {
        value["next_cursor"] = json!(
            registry
                .agent_cursor(&agent.agent_id)
                .map(|n| n.to_string())
        );
    }
    let mut agents = Vec::new();
    for (agent, snapshot) in page {
        let mut row = receipt(registry, &snapshot);
        if agent.state == AgentState::Unavailable {
            row["error"] = json!({"code":"agent_unavailable"});
        }
        if !agent.title.is_empty() {
            row["description"] = json!(agent.title);
        }
        agents.push(row);
    }
    value["agents"] = Value::Array(agents);
    Ok(value)
}

fn message_error(error: &AgentControlError) -> rustx_transcript::tools::types::ToolExecutionResult {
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
            .push(rustx_transcript::tools::types::ToolResultContent::Json {
                value: serde_json::json!({ "delivery": delivery }),
            });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_send_preserves_proven_non_delivery_and_unknown_delivery() {
        for (error, delivery) in [
            (AgentControlError::NotDelivered, "not_delivered"),
            (AgentControlError::DeliveryUnknown, "unknown"),
        ] {
            let result = message_error(&error);
            assert!(matches!(
                result.status,
                rustx_transcript::tools::types::ToolExecutionStatus::Failed { .. }
            ));
            assert!(
                matches!(&result.content[..], [rustx_transcript::tools::types::ToolResultContent::Json { value }] if value["delivery"] == delivery)
            );
        }
    }
}
#[cfg(test)]
pub(crate) use wait_tests::wait_outcome;
#[cfg(test)]
mod wait_tests {
    use super::*;
    use crate::runtime::subagent::AgentWaitEvent;
    use rustx_session::wait::PendingAgentReport;
    fn agent_ref(registry: &SubagentRegistry, id: &AgentId) -> Value {
        registry
            .agent_task_name(id)
            .map_or_else(|| json!(id), |name| json!(name))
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
            if value.to_string().len()
                <= rustx_transcript::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES
            {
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
}

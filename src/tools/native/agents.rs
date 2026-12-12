//! Thin Agent-domain controls. The registry owns activation arbitration.
use super::input::decode;
use super::registration::{NativeToolRegistration, input_schema};
use super::support::{cancelled_result, failed_result, success_json};
use crate::runtime::identity::AgentId;
use crate::runtime::subagent::{AgentControlError, MAX_AGENT_LIST_LIMIT, SubagentRegistry};
use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolExecutionResult, ToolInvocation, ToolOrigin,
    ToolReplayPolicy,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;

pub(crate) const NAMES: [&str; 4] = [
    "list_agents",
    "send_message",
    "wait_agent",
    "interrupt_agent",
];
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    /// Omit to refresh membership, or copy `next_cursor` from the preceding page.
    #[schemars(length(min = 1, max = SubagentRegistry::MAX_AGENT_CURSOR_LEN))]
    cursor: Option<String>,
    /// Number of identities per page. Defaults to the maximum.
    #[schemars(range(min = 1, max = MAX_AGENT_LIST_LIMIT))]
    limit: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TargetInput {
    agent_id: AgentId,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MessageInput {
    agent_id: AgentId,
    message: String,
}

pub(super) fn definitions() -> Vec<ToolDefinition> {
    let list_description = format!(
        "List this conversation's durable child Agents newest-created first, up to {MAX_AGENT_LIST_LIMIT} per page. Pass next_cursor as cursor until null. Membership and matched stay fixed while each page shows current states. Omit cursor to refresh. Active accepts messages; Admitting and Stopping reject new messages transiently; Inactive resumes through send_message. Unavailable requires explicit settlement repair."
    );
    [
        (NAMES[0], list_description.as_str(), input_schema::<ListInput>()),
        (NAMES[1], "Send input to a durable child Agent. The owner atomically admits it to the current activation or starts one activation of the same inactive child conversation. Admitting and Stopping reject new messages transiently. Unavailable requires explicit settlement repair. Success means the child durably accepted the input; do not choose steer versus resume.", input_schema::<MessageInput>()),
        (NAMES[2], "Wait for the reserved or current activation captured by this operation to physically settle. A later resumed activation cannot extend this wait. Inactive returns immediately.", input_schema::<TargetInput>()),
        (NAMES[3], "Interrupt the exact reserved admission or current activation captured by this operation and wait for physical settlement. The durable Agent remains available for later send_message.", input_schema::<TargetInput>()),
    ].into_iter().map(|(name, description, input_schema)| ToolDefinition {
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
            let freeze_permissions = definition.name == NAMES[1]
                || definition.name == crate::tools::native::subagent::SUBAGENT_TOOL_NAME;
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
        // Resume freezes the caller's Attempt mode; delivery to a running
        // Activation keeps that Activation's snapshot.
        let approval_mode = context.subagent_context().map_or(
            crate::runtime::types::ApprovalMode::Plan,
            crate::runtime::subagent::NativeExecutionContext::approval_mode,
        );
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                if invocation.tool_name == NAMES[0] {
                    return list_agents(&self.0, &invocation.arguments);
                }
                if invocation.tool_name == NAMES[1] {
                    let input = match decode::<MessageInput>(NAMES[1], &invocation.arguments) {
                        Ok(input) => input,
                        Err(error) => return failed_result(error),
                    };
                    let input_cancellation = cancellation.child_signal();
                    let origin = crate::runtime::subagent::AgentActivationOrigin::MessageTool {
                        tool_call_id: invocation
                            .id
                            .canonical_call_id()
                            .expect("Agent-owned invocation")
                            .clone(),
                    };
                    return tokio::select! {
                        biased;
                        result = self.0.send_message(
                            &input.agent_id,
                            &input.message,
                            origin,
                            approval_mode,
                            input_cancellation,
                        ) => match result {
                            Ok(accepted) => success_json(serde_json::json!(accepted)),
                            Err(error) => message_error(&error),
                        },
                        () = cancellation.cancelled() => cancelled_result(cancellation.reason()),
                    };
                }
                let input =
                    match decode::<TargetInput>(&invocation.tool_name, &invocation.arguments) {
                        Ok(input) => input,
                        Err(error) => return failed_result(error),
                    };
                let operation = async {
                    if invocation.tool_name == NAMES[3] {
                        self.0.interrupt_agent(&input.agent_id).await
                    } else {
                        self.0.wait_agent(&input.agent_id).await
                    }
                };
                tokio::select! {
                    result = operation => match result {
                        Ok(result) => success_json(serde_json::json!({
                            "agent_id": result.agent_id, "activation_id": result.activation_id,
                            "outcome": result.outcome.map(|snapshot| snapshot.state),
                        })),
                        Err(error) => failed_result(error.to_string()),
                    },
                    () = cancellation.cancelled() => cancelled_result(cancellation.reason()),
                }
            }),
            context.cancellation.clone(),
        )
    }
}

pub(crate) fn list_agents(
    registry: &SubagentRegistry,
    arguments: &serde_json::Value,
) -> ToolExecutionResult {
    let input = match decode::<ListInput>(NAMES[0], arguments) {
        Ok(input) => input,
        Err(error) => return failed_result(error),
    };
    let limit = input.limit.unwrap_or(MAX_AGENT_LIST_LIMIT);
    if !(1..=MAX_AGENT_LIST_LIMIT).contains(&limit) {
        return failed_result(format!(
            "list_agents limit must be 1..={MAX_AGENT_LIST_LIMIT}"
        ));
    }
    let listing = match registry.list_agents_page(limit, input.cursor.as_deref()) {
        Ok(listing) => listing,
        Err(error) => return failed_result(error),
    };
    success_json(serde_json::json!({
        "returned": listing.agents.len(),
        "matched": listing.matched,
        "limit": limit,
        "truncated": listing.next_cursor.is_some(),
        "next_cursor": listing.next_cursor,
        "agents": listing.agents.iter().map(|(agent, _)| agent).collect::<Vec<_>>(),
    }))
}

/// A failed send retains the delivery classification for the caller. Neither
/// branch fabricates acceptance or authorizes automatic replay.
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
    fn list_agents_schema_accepts_continuations_and_enforces_page_size() {
        let definition = definitions().remove(0);
        assert_eq!(definition.name, "list_agents");
        let schema = jsonschema::validator_for(&definition.input_schema).unwrap();
        for input in [
            serde_json::json!({}),
            serde_json::json!({"cursor": "opaque"}),
            serde_json::json!({"limit": 1}),
            serde_json::json!({"cursor": "opaque", "limit": MAX_AGENT_LIST_LIMIT}),
        ] {
            assert!(schema.is_valid(&input), "{input}");
        }
        for input in [
            serde_json::json!({"limit": 0}),
            serde_json::json!({"limit": MAX_AGENT_LIST_LIMIT + 1}),
            serde_json::json!({"cursor": 1}),
            serde_json::json!({"cursor": null}),
            serde_json::json!({"cursor": ""}),
            serde_json::json!({"cursor": "x".repeat(SubagentRegistry::MAX_AGENT_CURSOR_LEN + 1)}),
            serde_json::json!({"offset": 1}),
        ] {
            assert!(!schema.is_valid(&input), "{input}");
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

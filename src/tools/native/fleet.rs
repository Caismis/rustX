use super::registration::input_schema;
use super::support::{failed_result, render_list};
use crate::local_runtime::fleet::{self, BoardRead, FleetAuthority, MemberPost};
use crate::runtime::identity::{AttemptId, ConversationId, ToolId};
use crate::runtime::local_storage::ProductRoot;
use crate::tools::executor::{
    ToolExecutionContext, ToolExecutionHandle, ToolExecutor, ToolRegistry,
};
use crate::tools::runtime::ConversationToolRuntime;
use crate::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolInvocation, ToolInvocationId, ToolOrigin,
    ToolReplayPolicy,
};
use schemars::JsonSchema;
use std::sync::Arc;

pub(crate) const NAMES: [&str; 4] = [
    "fleet_info",
    "fleet_peers",
    "fleet_post",
    "fleet_board_read",
];

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Clone)]
pub(crate) struct FleetBinding {
    pub root: ProductRoot,
    pub session: crate::runtime::identity::SessionId,
    pub changed: Arc<tokio::sync::Notify>,
}

pub(crate) struct FleetTools {
    binding: FleetBinding,
    conversation: ConversationId,
    attempt: AttemptId,
    grant: FleetAuthority,
}

impl FleetTools {
    pub(crate) fn capture(
        role: &crate::runtime::conversation_runtime::ConversationRole,
        runtime: &ConversationToolRuntime,
        attempt: &AttemptId,
    ) -> Result<Option<Self>, String> {
        if !role.is_root() {
            return Ok(None);
        }
        let Some(binding) = runtime.fleet.get() else {
            return Ok(None);
        };
        let conversation = runtime.conversation_id();
        Ok(
            fleet::authority(&binding.root, &binding.session, conversation)?.map(|grant| Self {
                binding: binding.clone(),
                conversation: conversation.clone(),
                attempt: attempt.clone(),
                grant,
            }),
        )
    }

    pub(crate) fn current(&self) -> bool {
        matches!(fleet::authority(&self.binding.root, &self.binding.session, &self.conversation), Ok(Some(grant)) if grant == self.grant)
    }

    pub(crate) fn registry(self: &Arc<Self>, base: &ToolRegistry) -> Result<ToolRegistry, String> {
        let tools = [
            (
                NAMES[0],
                "Get your Fleet, active Run and membership ID.",
                input_schema::<Empty>(),
            ),
            (
                NAMES[1],
                "List all other members. can_send means you can address that membership directly. can_receive means it can address you.",
                input_schema::<Empty>(),
            ),
            (
                NAMES[2],
                "Publish a public Board message. Use members with exact outgoing membership IDs, or all for every outgoing peer. Delivery is asynchronous. Do not wait for a reply.",
                input_schema::<MemberPost>(),
            ),
            (
                NAMES[3],
                "Read public Board history newest first across Runs. Pass the returned before cursor for older posts. History does not delegate work.",
                input_schema::<BoardRead>(),
            ),
        ];
        base.compose(tools.into_iter().map(|(name, description, input_schema)| {
            (
                ToolDefinition {
                    id: ToolId::new(format!("native.{name}")),
                    name: name.into(),
                    description: description.into(),
                    input_schema,
                    output_schema: None,
                    execution_policy: ToolExecutionPolicy::ForegroundOnly,
                    replay_policy: ToolReplayPolicy::Never,
                    origin: ToolOrigin::Builtin,
                },
                self.clone() as Arc<dyn ToolExecutor>,
            )
        }))
        .map_err(|error| error.to_string())
    }

    fn execute(
        &self,
        invocation: ToolInvocation,
        context: &ToolExecutionContext<'_>,
    ) -> Result<serde_json::Value, String> {
        if context.attempt_id != Some(&self.attempt)
            || context.conversation_id != &self.conversation
            || context.cancellation.is_cancelled()
            || !self.current()
        {
            return Err("Fleet collaboration is unavailable for this Attempt".into());
        }
        let occurrence = context
            .canonical_occurrence
            .ok_or("Fleet tools require a canonical Assistant call")?;
        match &invocation.id {
            ToolInvocationId::Agent { .. } => {}
            ToolInvocationId::Programmatic {
                attempt_id, parent, ..
            } if attempt_id == &self.attempt && parent == occurrence => {}
            _ => return Err("Fleet tools require a Root invocation".into()),
        }
        let operation = serde_json::to_string(&(occurrence, &invocation.id))
            .map_err(|error| error.to_string())?;
        let result = fleet::collaborate(
            &self.binding.root,
            &self.grant,
            &operation,
            &invocation.tool_name,
            invocation.arguments,
        )?;
        if invocation.tool_name == "fleet_post" {
            self.binding.changed.notify_one();
        }
        Ok(result)
    }
}

impl ToolExecutor for FleetTools {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                match self.execute(invocation, &context) {
                    Ok(value) => render_list(
                        value,
                        crate::tools::managed_import::BufferedImport::new(&context),
                    )
                    .await
                    .unwrap_or_else(failed_result),
                    Err(error) => failed_result(error),
                }
            }),
            cancellation,
        )
    }
    fn progress_capability(&self) -> crate::tools::deadline::ToolProgressCapability {
        crate::tools::deadline::ToolProgressCapability::None
    }
}

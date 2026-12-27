use super::registration::input_schema;
use super::support::{failed_result, render_list};
use crate::local_runtime::fleet::{self, BoardRead, FleetAuthority, MemberPost};
use crate::local_runtime::session_runtime_manager::{SpawnRequest, SpawnReview};
use crate::runtime::ApprovalMode;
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

mod management;
use management::Manage;
pub(crate) const MANAGE_ID: &str = "native.fleet_manage";
pub(crate) const SPAWN_ID: &str = "native.fleet_spawn";
pub(crate) const NAMES: [&str; 7] = [
    "fleet_info",
    "fleet_peers",
    "fleet_post",
    "fleet_board_read",
    "fleet_task",
    "fleet_manage",
    "fleet_spawn",
];

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Clone)]
pub(crate) struct FleetBinding {
    pub manager: crate::local_runtime::session_runtime_manager::FleetManager,
    pub observer: crate::local_runtime::session_runtime_manager::status::FleetObserver,
    pub root: ProductRoot,
    pub session: crate::runtime::identity::SessionId,
    pub changed: Arc<tokio::sync::Notify>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ReviewedProposal {
    Manage,
    Spawn {
        creator_mode: ApprovalMode,
        review: serde_json::Value,
    },
}

#[derive(Clone)]
pub(crate) struct FleetTools {
    proposal: Option<ReviewedProposal>,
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
        let Some(grant) = fleet::authority(&binding.root, &binding.session, conversation)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            proposal: None,
            binding: binding.clone(),
            conversation: conversation.clone(),
            attempt: attempt.clone(),
            grant,
        }))
    }

    pub(crate) async fn review_spawn(
        &self,
        arguments: &serde_json::Value,
        mode: ApprovalMode,
    ) -> Result<SpawnReview, String> {
        let grant = &self.grant;
        let request =
            serde_json::from_value(arguments.clone()).map_err(|error| error.to_string())?;
        self.binding
            .manager
            .review_spawn(grant, &request, mode)
            .await
    }

    pub(crate) fn for_proposal(&self, proposal: ReviewedProposal) -> Arc<dyn ToolExecutor> {
        Arc::new(Self {
            proposal: Some(proposal),
            ..self.clone()
        })
    }

    pub(crate) fn authority(&self) -> &FleetAuthority {
        &self.grant
    }

    pub(crate) fn current(&self) -> bool {
        matches!(fleet::authority(&self.binding.root, &self.binding.session, &self.conversation), Ok(Some(grant)) if grant == self.grant)
    }

    pub(crate) fn registry(self: &Arc<Self>, base: &ToolRegistry) -> Result<ToolRegistry, String> {
        let tools = [
            (
                NAMES[0],
                "Get your Fleet, revision, active Run and membership ID.",
                input_schema::<Empty>(),
            ),
            (
                NAMES[1],
                "List peers, describe a membership or update your own supplemental description. Claims do not grant permissions. can_send means direct outgoing reachability.",
                input_schema::<fleet::FleetCardRequest>(),
            ),
            (
                NAMES[2],
                "Publish a public Board message. Use members with exact outgoing membership IDs, or all for every outgoing peer. File paths are visible to all members and resolve from your Workspace. Delivery is asynchronous. Do not wait for a reply.",
                input_schema::<MemberPost>(),
            ),
            (
                NAMES[3],
                "Read public Board history newest first across Runs. Pass the returned before cursor for older posts. History does not delegate work.",
                input_schema::<BoardRead>(),
            ),
            (
                NAMES[4],
                "List, inspect or change shared tasks. Use a unique operation_id per change and reuse it only for an identical retry. Review conflicts before changing the revision. Claim pending work for yourself or assign to an outgoing peer. Task changes do not notify anyone. Use fleet_post to request action.",
                input_schema::<fleet::FleetTaskRequest>(),
            ),
            (
                NAMES[5],
                "Propose a change for human approval. Use the latest fleet_info revision and a unique operation_id. Invite an exact Session and Conversation, leave, retire a peer, stop collaboration or change an edge, limit or duties. No Session is interrupted.",
                input_schema::<Manage>(),
            ),
            (
                NAMES[6],
                "Recruit a Root specialist with a name and brief. Reuse an operation_id only for an identical retry. Higher approval modes and extra connections require human approval.",
                input_schema::<SpawnRequest>(),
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

    async fn execute(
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
        if !NAMES.contains(&invocation.tool_name.as_str())
            || invocation.tool_id.as_str().strip_prefix("native.")
                != Some(invocation.tool_name.as_str())
        {
            return Err("Invalid Fleet tool identity".into());
        }
        let occurrence = context
            .canonical_occurrence
            .ok_or("Fleet tools require a canonical Assistant call")?;
        match &invocation.id {
            ToolInvocationId::Programmatic {
                attempt_id, parent, ..
            } if attempt_id == &self.attempt && parent == occurrence => {}
            _ => return Err("Fleet tools require a Root invocation".into()),
        }
        if invocation.tool_id.as_str() == SPAWN_ID {
            let Some(ReviewedProposal::Spawn {
                creator_mode,
                review,
            }) = &self.proposal
            else {
                return Err("Missing Fleet spawn review".into());
            };
            let grant = &self.grant;
            let request =
                serde_json::from_value(invocation.arguments).map_err(|error| error.to_string())?;
            return self
                .binding
                .manager
                .spawn(grant, request, *creator_mode, review.clone())
                .await;
        }
        if invocation.tool_id.as_str() == MANAGE_ID {
            if !matches!(self.proposal, Some(ReviewedProposal::Manage)) {
                return Err("Missing Fleet management review".into());
            }
            // Cancel while queued for the catalog. Once a close intent commits,
            // the delivery driver can finish it even if this call is dropped.
            return tokio::select! {
                biased;
                () = context.cancellation.cancelled() => Err("Fleet operation cancelled".into()),
                outcome = self.manage(&self.grant, invocation.arguments) => outcome,
            };
        }
        let grant = &self.grant;
        let operation = serde_json::to_string(&(occurrence, &invocation.id))
            .map_err(|error| error.to_string())?;
        let catalog = if invocation.tool_name == "fleet_post" {
            Some(self.binding.manager.publication_catalog().await)
        } else {
            None
        };
        if context.cancellation.is_cancelled() {
            return Err("Fleet operation cancelled".into());
        }
        let result = fleet::collaborate(
            fleet::FleetContext {
                root: &self.binding.root,
                catalog: catalog.as_ref(),
            },
            context.workspace.root(),
            &self.binding.observer,
            grant,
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
                match self.execute(invocation, &context).await {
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

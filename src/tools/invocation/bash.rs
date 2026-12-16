use std::sync::Arc;

use super::{ForegroundHandoff, terminal};
use crate::capabilities::AttemptCapabilityLease;
use crate::runtime::cancellation::ExecutionCancellation;
use crate::runtime::types::CancellationReason;
use crate::tools::background::{
    BackgroundDispatchError, BackgroundDispatchOutcome, ConversationBackgroundRegistry,
};
use crate::tools::environment::ToolEnvironment;
use crate::tools::executor::{
    PreparedInvocation, ToolExecutionContext, ToolExecutionHandle, ToolExecutor,
};
use crate::tools::mcp::McpRuntimeLeaseSet;
use crate::tools::types::{
    ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus, ToolInvocation,
    ToolInvocationMode, ToolOrigin,
};

pub(crate) fn is_native_bash(prepared: &PreparedInvocation) -> bool {
    prepared.invocation.tool_id.as_str() == "tool-bash"
        && prepared.invocation.tool_name == crate::tools::native::BASH_TOOL_NAME
        && matches!(prepared.origin, ToolOrigin::Builtin)
}

pub(crate) fn resolve_background(prepared: &mut PreparedInvocation) {
    if is_native_bash(prepared)
        && let Some(arguments) = prepared.invocation.arguments.as_object_mut()
        && arguments.remove("run_in_background") == Some(serde_json::Value::Bool(true))
    {
        prepared.invocation.mode = ToolInvocationMode::Background;
    }
}

fn failed_result(error: &str) -> ToolExecutionResult {
    terminal(ToolExecutionStatus::Failed {
        error: error.to_owned(),
    })
}

fn cancelled_result(reason: CancellationReason) -> ToolExecutionResult {
    terminal(ToolExecutionStatus::Cancelled {
        reason,
        phase: ToolCancellationPhase::BeforeStart,
    })
}

pub(crate) async fn dispatch_bash(
    invocation: &ToolInvocation,
    environment: ToolEnvironment,
    registry: &ConversationBackgroundRegistry,
    capability: &AttemptCapabilityLease,
    cancellation: &ExecutionCancellation,
) -> ToolExecutionResult {
    let Some(leases) = capability.mcp_leases() else {
        return failed_result("the admitted MCP generation is already physically retired");
    };
    if let Some(client) = registry.child_job_client() {
        return client.invoke(invocation, None, cancellation).await;
    }
    dispatch_owned(invocation, environment, registry, leases, cancellation).await
}

async fn dispatch_owned(
    invocation: &ToolInvocation,
    environment: ToolEnvironment,
    registry: &ConversationBackgroundRegistry,
    leases: McpRuntimeLeaseSet,
    cancellation: &ExecutionCancellation,
) -> ToolExecutionResult {
    let dispatch = match registry
        .prepare_native_bash_with_leases(invocation, environment, leases, cancellation)
        .await
    {
        Ok(prepared) => {
            registry
                .commit_dispatch_owned(prepared, cancellation.signal())
                .await
        }
        Err(error) => Err(error),
    };
    match dispatch {
        Ok(
            BackgroundDispatchOutcome::Accepted { result, .. }
            | BackgroundDispatchOutcome::ForegroundFinished(result),
        ) => result,
        Ok(BackgroundDispatchOutcome::RolledBack)
        | Err(BackgroundDispatchError::ConversationInactive { .. }) => {
            cancelled_result(cancellation.reason())
        }
        Err(_) if cancellation.is_cancelled() => cancelled_result(cancellation.reason()),
        Err(error) => failed_result(&error.to_string()),
    }
}

/// One foreground operation that can hand its process to the Job registry.
/// The normal foreground driver still owns its cancellation and settlement.
pub(crate) struct BashHandoff<'a> {
    registry: &'a ConversationBackgroundRegistry,
    capability: &'a crate::capabilities::AttemptCapabilityLease,
    pub(crate) handoff: ForegroundHandoff,
}

impl ToolExecutor for BashHandoff<'_> {
    fn progress_capability(&self) -> crate::tools::deadline::ToolProgressCapability {
        crate::tools::deadline::ToolProgressCapability::None
    }

    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        let operation = async move {
            let Some(leases) = self.capability.mcp_leases() else {
                return failed_result("the admitted MCP generation is already physically retired");
            };
            let output = context.programmatic_output;
            let result = if let Some(client) = self.registry.child_job_client() {
                client
                    .invoke(&invocation, Some(&self.handoff), &context.cancellation)
                    .await
            } else {
                self.registry
                    .foreground_bash(invocation, context, leases, &self.handoff)
                    .await
            };
            if let Some(output) = output
                && let ToolExecutionStatus::Failed { .. } = result.status
                && let [crate::tools::types::ToolResultContent::Json { value }] =
                    result.content.as_slice()
            {
                output.publish(
                    None,
                    super::ProgrammaticResultContent::Complete {
                        structured_content: Some(value.clone()),
                        content: Vec::new(),
                    },
                );
            }
            result
        };
        ToolExecutionHandle::settled_by_operation(Box::pin(operation), cancellation)
    }
}

impl ConversationBackgroundRegistry {
    /// The Session already owns the native Bash operation. No child MCP generation
    /// participates in its execution or needs to survive a transfer.
    pub(crate) async fn supervised_bash(
        &self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'_>,
        budget: Option<std::time::Duration>,
    ) -> (ToolExecutionResult, bool) {
        let leases = McpRuntimeLeaseSet::default();
        if let Some(budget) = budget {
            let handoff = ForegroundHandoff::new(budget);
            let result = self
                .foreground_bash(invocation, context, leases, &handoff)
                .await;
            (result, handoff.transferred())
        } else {
            let result = dispatch_owned(
                &invocation,
                context.environment.clone(),
                self,
                leases,
                &context.cancellation,
            )
            .await;
            (result, false)
        }
    }

    async fn foreground_bash(
        &self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'_>,
        leases: McpRuntimeLeaseSet,
        handoff: &ForegroundHandoff,
    ) -> ToolExecutionResult {
        if let Err(error) = self.ensure_job_admission() {
            return failed_result(&error.to_string());
        }
        let mut job = invocation;
        job.mode = ToolInvocationMode::Background;
        let prepared = match crate::tools::native::PreparedBash::register(
            &job,
            context.workspace,
            context.conversation_id,
            context.environment,
            &context.cancellation,
        )
        .await
        {
            Ok(prepared) => prepared,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                return cancelled_result(context.cancellation.reason());
            }
            Err(error) => return failed_result(&error.to_string()),
        };
        match self.stage_private_bash(
            &job,
            Arc::new(prepared),
            context.environment.clone(),
            leases,
            context.cancellation.clone(),
        ) {
            Ok(stage) => {
                crate::tools::native::drive_private_bash(
                    stage,
                    handoff,
                    &context.cancellation,
                    context.progress,
                )
                .await
            }
            Err(crate::tools::background::BackgroundDispatchError::ConversationInactive {
                ..
            }) => cancelled_result(if context.cancellation.is_cancelled() {
                context.cancellation.reason()
            } else {
                CancellationReason::RuntimeShutdown
            }),
            Err(error) => failed_result(&error.to_string()),
        }
    }
}

impl<'a> BashHandoff<'a> {
    pub(crate) fn prepare(
        invocation: &mut ToolInvocation,
        registry: &'a ConversationBackgroundRegistry,
        capability: &'a AttemptCapabilityLease,
    ) -> Self {
        let timeout = invocation
            .arguments
            .as_object_mut()
            .and_then(|args| args.remove("timeout_seconds"))
            .map(|value| {
                serde_json::from_value::<rustx_execution_protocol::Seconds>(value)
                    .expect("validated Bash timeout_seconds")
                    .duration()
            });
        Self {
            registry,
            capability,
            handoff: ForegroundHandoff::new(crate::tools::limits::bash_foreground_budget(timeout)),
        }
    }
}

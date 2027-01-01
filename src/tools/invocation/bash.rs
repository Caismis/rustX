use std::sync::Arc;

use crate::capabilities::AttemptCapabilityLease;
use crate::tools::background::{
    BackgroundDispatchError, BackgroundDispatchOutcome, ConversationBackgroundRegistry,
};
use crate::tools::environment::ToolEnvironment;
use crate::tools::mcp::McpRuntimeLeaseSet;
use rustx_host::tools::{ForegroundHandoff, terminal};
use rustx_transcript::runtime::cancellation::ExecutionCancellation;
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::types::{
    TerminalPolicy, ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus,
    ToolInvocation, ToolInvocationId, ToolInvocationMode, ToolOrigin,
};
use {
    crate::tools::executor::{PreparedInvocation, ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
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
    let authority = capability.background_authority();
    if !authority() {
        return failed_result(
            "Background Bash requires access to job_list, job_output and job_kill",
        );
    }
    let Some(leases) = capability.mcp_leases() else {
        return failed_result("the admitted MCP generation is already physically retired");
    };
    if let Some(client) = registry.child_job_client() {
        return client.invoke(invocation, None, cancellation).await;
    }
    dispatch_owned(
        invocation,
        environment,
        registry,
        leases,
        cancellation,
        Some(authority),
    )
    .await
}

async fn dispatch_owned(
    invocation: &ToolInvocation,
    environment: ToolEnvironment,
    registry: &ConversationBackgroundRegistry,
    leases: McpRuntimeLeaseSet,
    cancellation: &ExecutionCancellation,
    authority: Option<JobAuthority>,
) -> ToolExecutionResult {
    let dispatch = match registry
        .prepare_native_bash_with_leases(invocation, environment, leases, cancellation, authority)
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

pub(crate) type JobAuthority = Arc<dyn Fn() -> bool + Send + Sync>;

pub(crate) struct AgentBash<'a> {
    registry: &'a ConversationBackgroundRegistry,
    capability: &'a crate::capabilities::AttemptCapabilityLease,
    pub(crate) handoff: Option<ForegroundHandoff>,
}

impl ToolExecutor for AgentBash<'_> {
    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }

    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        let operation = async move {
            let output = context.programmatic_output;
            let client = self.registry.child_job_client();
            let result = if let Some(handoff) = &self.handoff {
                let authority = self.capability.background_authority();
                if !authority() {
                    return failed_result(
                        "Background Bash requires access to job_list, job_output and job_kill",
                    );
                }
                let Some(leases) = self.capability.mcp_leases() else {
                    return failed_result(
                        "the admitted MCP generation is already physically retired",
                    );
                };
                if let Some(client) = client {
                    client
                        .invoke(&invocation, Some(handoff), &context.cancellation)
                        .await
                } else {
                    self.registry
                        .foreground_bash(invocation, context, leases, handoff, Some(authority))
                        .await
                }
            } else if let Some(client) = client {
                client
                    .invoke(&invocation, None, &context.cancellation)
                    .await
            } else {
                crate::tools::native::run_foreground_bash(&invocation, &context).await
            };
            if let Some(output) = output
                && let ToolExecutionStatus::Failed { .. } = result.status
                && let [rustx_transcript::tools::types::ToolResultContent::Json { value }] =
                    result.content.as_slice()
            {
                output.publish(
                    None,
                    rustx_transcript::tools::invocation::ProgrammaticResultContent::Complete {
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
        authority: JobAuthority,
    ) -> (ToolExecutionResult, bool) {
        if invocation.mode == ToolInvocationMode::Foreground && budget.is_none() {
            return (
                crate::tools::native::run_foreground_bash(&invocation, &context).await,
                false,
            );
        }
        let leases = McpRuntimeLeaseSet::default();
        if let Some(budget) = budget {
            let handoff = ForegroundHandoff::new(budget);
            let result = self
                .foreground_bash(invocation, context, leases, &handoff, Some(authority))
                .await;
            (result, handoff.transferred())
        } else {
            let result = dispatch_owned(
                &invocation,
                context.environment.clone(),
                self,
                leases,
                &context.cancellation,
                Some(authority),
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
        authority: Option<JobAuthority>,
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
            Ok(prepared) => prepared.with_authority(authority),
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

pub(crate) fn command_budget(invocation: &ToolInvocation) -> std::time::Duration {
    let timeout = invocation.arguments.get("timeout_seconds").map(|value| {
        serde_json::from_value::<rustx_execution_protocol::Seconds>(value.clone())
            .expect("validated Bash timeout_seconds")
            .duration()
    });
    rustx_transcript::tools::limits::bash_foreground_budget(timeout)
}

impl<'a> AgentBash<'a> {
    pub(crate) fn prepare(
        invocation: &ToolInvocation,
        registry: &'a ConversationBackgroundRegistry,
        capability: &'a AttemptCapabilityLease,
    ) -> Self {
        let direct = matches!(invocation.id, ToolInvocationId::Agent { .. });
        let background = capability
            .snapshot()
            .resolved_profile()
            .is_some_and(|profile| profile.terminal == TerminalPolicy::Background);
        Self {
            registry,
            capability,
            handoff: (direct && background)
                .then(|| ForegroundHandoff::new(command_budget(invocation))),
        }
    }
}

use std::sync::Arc;

use crate::tools::native::registration::NativeToolRegistration;
use crate::tools::native::support::{failed_result, success_json};
use rustx_transcript::tools::deadline::ToolProgressCapability;
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolInvocation, ToolInvocationId, ToolOrigin,
    ToolReplayPolicy,
};
use {
    crate::runtime::workflow::{
        WorkflowCatalog, WorkflowExecutionContext, WorkflowProgram, WorkflowRuntime,
    },
    rustx_transcript::runtime::workflow::WorkflowRunOrigin,
};
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
};

pub(super) fn registrations(
    runtime: &WorkflowRuntime,
    catalog: &WorkflowCatalog,
) -> Vec<NativeToolRegistration> {
    catalog
        .entries()
        .values()
        .filter_map(|entry| {
            entry
                .request()
                .map(|program| registration(runtime, program))
        })
        .collect()
}

pub(super) fn source_registrations(
    runtime: &WorkflowRuntime,
    catalog: &WorkflowCatalog,
) -> Vec<NativeToolRegistration> {
    catalog
        .entries()
        .values()
        .map(|entry| registration(runtime, &entry.source))
        .collect()
}

fn registration(
    runtime: &WorkflowRuntime,
    program: &Arc<WorkflowProgram>,
) -> NativeToolRegistration {
    let mut registration = NativeToolRegistration::new(
        definition(program),
        Arc::new(WorkflowToolExecutor {
            runtime: runtime.clone(),
            program: program.clone(),
        }),
    )
    .with_foreground_policy(foreground_policy(program));
    if let Some(set) = program.permissions() {
        registration = registration.with_resource_permissions(set);
    }
    registration
}

fn foreground_policy(
    program: &WorkflowProgram,
) -> rustx_transcript::tools::deadline::ForegroundPolicy {
    rustx_transcript::tools::deadline::ForegroundPolicy::Composite {
        total: rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::new(
            program.timeout(),
            None,
        ),
    }
}

pub(crate) fn tool_id(
    id: &rustx_transcript::runtime::workflow::WorkflowId,
) -> crate::runtime::identity::ToolId {
    crate::runtime::identity::ToolId::new(format!("tool-workflow-{id}"))
}

pub(crate) fn definition(program: &WorkflowProgram) -> ToolDefinition {
    ToolDefinition {
        output_schema: Some(program.output_schema().clone().into()),
        id: tool_id(program.id()),
        name: program.id().to_string(),
        description: program.description().to_owned(),
        input_schema: program.input_schema().clone().into(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }
}

struct WorkflowToolExecutor {
    runtime: WorkflowRuntime,
    program: Arc<WorkflowProgram>,
}

#[cfg(test)]
pub(crate) fn test_executor(
    runtime: WorkflowRuntime,
    program: Arc<WorkflowProgram>,
) -> (
    Arc<dyn ToolExecutor>,
    rustx_transcript::tools::deadline::ForegroundPolicy,
) {
    let policy = foreground_policy(&program);
    (Arc::new(WorkflowToolExecutor { runtime, program }), policy)
}

impl ToolExecutor for WorkflowToolExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let (Some(subagent_context), Some(services)) =
            (context.subagent_context(), &context.native)
        else {
            return ToolExecutionHandle::settled_by_operation(
                Box::pin(async {
                    failed_result("Workflow Tools are available only inside an admitted Agent turn")
                }),
                context.cancellation.clone(),
            );
        };
        if subagent_context
            .resources()
            .workflows()
            .get(self.program.id())
            .is_none_or(|current| current.tool_identity() != self.program.tool_identity())
        {
            return ToolExecutionHandle::settled_by_operation(
                Box::pin(async { failed_result("Workflow changed since registration") }),
                context.cancellation.clone(),
            );
        }
        let mut workflow_context =
            WorkflowExecutionContext::new(subagent_context.clone(), services.clone());
        let admitted_run = Arc::new(std::sync::OnceLock::new());
        workflow_context.admitted_run = Some(admitted_run.clone());
        let runtime = self.runtime.clone();
        let program = Arc::clone(&self.program);
        let identity = program.tool_identity();
        workflow_context.invocation_origin = match &invocation.id {
            ToolInvocationId::Programmatic {
                attempt_id,
                parent,
                child_sequence,
            } => Some(WorkflowRunOrigin::Programmatic {
                attempt_id: attempt_id.clone(),
                parent: parent.clone(),
                child_sequence: *child_sequence,
            }),
            ToolInvocationId::Agent { .. } => {
                subagent_context
                    .attempt_id()
                    .map(|attempt_id| WorkflowRunOrigin::Tool {
                        attempt_id: attempt_id.clone(),
                        occurrence: context.canonical_occurrence.cloned(),
                    })
            }
            ToolInvocationId::Workflow { .. } => {
                return ToolExecutionHandle::settled_by_operation(
                    Box::pin(async { failed_result("nested workflows are unavailable") }),
                    context.cancellation.clone(),
                );
            }
        };
        let tool_call_id = invocation.id.canonical_call_id().cloned();
        let operation_cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let mut result = match runtime
                    .run_foreground(
                        program.id().clone(),
                        tool_call_id,
                        workflow_context,
                        invocation.arguments,
                        operation_cancellation.clone(),
                    )
                    .await
                {
                    Ok(value) => success_json(value),
                    Err(error) => rustx_host::tools::terminal(error.execution_status()),
                };
                result.workflow = Some(Box::new(
                    rustx_transcript::tools::types::WorkflowToolReceipt {
                        workflow_id: identity.workflow_id,
                        program_digest: identity.program_digest,
                        run_id: admitted_run.get().cloned(),
                    },
                ));
                result
            }),
            context.cancellation.clone(),
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

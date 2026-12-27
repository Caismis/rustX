use std::sync::Arc;

use crate::runtime::workflow::{
    WorkflowCatalog, WorkflowExecutionContext, WorkflowProgram, WorkflowRuntime,
};
use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::native::registration::NativeToolRegistration;
use crate::tools::native::support::{failed_result, success_json};
use crate::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolInvocation, ToolOrigin, ToolReplayPolicy,
};

pub(super) fn registrations(
    runtime: &WorkflowRuntime,
    catalog: &WorkflowCatalog,
) -> Vec<NativeToolRegistration> {
    catalog
        .entries()
        .values()
        .filter_map(|entry| match &entry.admission {
            crate::runtime::workflow::WorkflowAdmission::Enabled(program) => {
                Some(registration(runtime, program))
            }
            crate::runtime::workflow::WorkflowAdmission::Disabled(_) => None,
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

fn foreground_policy(program: &WorkflowProgram) -> crate::tools::deadline::ForegroundPolicy {
    crate::tools::deadline::ForegroundPolicy::Composite {
        total: crate::tools::deadline::ToolExecutionDeadlinePolicy::new(program.timeout(), None),
    }
}

pub(crate) fn tool_id(
    id: &crate::runtime::workflow::WorkflowId,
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
    crate::tools::deadline::ForegroundPolicy,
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
        let mut workflow_context =
            WorkflowExecutionContext::new(subagent_context.clone(), services.clone());
        let admitted_run = Arc::new(std::sync::OnceLock::new());
        workflow_context.admitted_run = Some(admitted_run.clone());
        let runtime = self.runtime.clone();
        let program = Arc::clone(&self.program);
        let identity = program.tool_identity();
        let tool_call_id = match &invocation.id {
            crate::tools::types::ToolInvocationId::Programmatic { .. } => {
                context.canonical_call_id.clone()
            }
            id => id.canonical_call_id().cloned(),
        };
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
                    Err(error) => crate::tools::invocation::terminal(error.execution_status()),
                };
                result.workflow = Some(Box::new(crate::tools::types::WorkflowToolReceipt {
                    workflow_id: identity.workflow_id,
                    program_digest: identity.program_digest,
                    run_id: admitted_run.get().cloned(),
                }));
                result
            }),
            context.cancellation.clone(),
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

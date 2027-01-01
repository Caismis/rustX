mod input;

use crate::tools::native::input::decode;
use crate::tools::native::registration::{NativeToolRegistration, input_schema};
use crate::tools::native::support::failed_result;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::tools::deadline::ToolProgressCapability;
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolExecutionResult, ToolExecutionStatus, ToolInvocation,
    ToolOrigin, ToolReplayPolicy, ToolResultContent,
};
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
};
use {crate::tools::todo::TodoMutationError, rustx_transcript::tools::todo::TODO_TOOL_ID};

use input::TodoInput;

pub const NAME: &str = "todo_write";

pub(super) fn registration() -> NativeToolRegistration {
    NativeToolRegistration::new(definition(), std::sync::Arc::new(TodoExecutor))
}

pub(super) fn definition() -> ToolDefinition {
    ToolDefinition {
        output_schema: Some(
            crate::tools::native::registration::output_schema::<
                rustx_transcript::tools::todo::TodoSnapshot,
            >()
            .into(),
        ),
        id: crate::runtime::identity::ToolId::new(TODO_TOOL_ID),
        name: NAME.to_owned(),
        description: concat!(
            "Replace your entire visible task list. Include every task you want to keep, ",
            "in order, or pass an empty list to clear it. Content must be nonempty and ",
            "unique after trimming. Several tasks may be in_progress at once."
        )
        .to_owned(),
        input_schema: input_schema::<TodoInput>(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }
}

struct TodoExecutor;

impl ToolExecutor for TodoExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let Some(writer) = context.todos() else {
                    return failed_result(TodoMutationError::BatchClosed.to_string());
                };
                let input = match decode::<TodoInput>(NAME, &invocation.arguments) {
                    Ok(input) => input,
                    Err(error) => return failed_result(error),
                };
                let effect = match writer.replace(&invocation.id, input.todos) {
                    Ok(effect) => effect,
                    Err(error) => return failed_result(error.to_string()),
                };
                if let Some(output) = context.programmatic_output {
                    output.publish(
                        None,
                        rustx_transcript::tools::invocation::ProgrammaticResultContent::Complete {
                            structured_content: Some(
                                serde_json::to_value(&effect.snapshot).expect("typed task list"),
                            ),
                            content: Vec::new(),
                        },
                    );
                }
                let counts = effect.snapshot.counts;
                let text = format!(
                    "{} pending, {} in progress, {} completed",
                    counts.pending, counts.in_progress, counts.completed
                );
                ToolExecutionResult {
                    todo_effects: vec![effect],
                    status: ToolExecutionStatus::Success,
                    content: vec![ToolResultContent::Text(TextBlock { text })],
                    duration_ms: 0,
                    exit_code: None,
                    artifacts: Vec::new(),
                    deliveries: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

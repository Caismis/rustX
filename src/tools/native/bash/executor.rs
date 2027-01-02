use rustx_transcript::tools::deadline::ToolProgressCapability;
use rustx_transcript::tools::types::{ToolInvocation, ToolInvocationMode};
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
};

pub(super) struct BashTool;

impl ToolExecutor for BashTool {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                if invocation.mode == ToolInvocationMode::Background {
                    return crate::tools::native::support::failed_result(
                        "background Agent Bash requires an accepted Client registration",
                    );
                }
                super::remote::run(&invocation, &context).await
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

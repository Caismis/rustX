//! Native Glob over the admitted Execution Client's paged search.

mod input;

use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::native::registration::{NativeToolRegistration, native_definition};
use crate::tools::native::search_failure::{project_search, search_failure};
use crate::tools::native::support::{cancelled_result, failed_result, interpret_file_path};
use crate::tools::types::ToolInvocationPolicy;
use crate::tools::types::{ToolExecutionResult, ToolInvocation};

use input::GlobInput;

/// The canonical model-facing name of the tool.
pub const NAME: &str = "glob";

/// The tool-owned registration of the native Glob tool.
#[must_use]
pub(super) fn definition(policy: ToolInvocationPolicy) -> crate::tools::types::ToolDefinition {
    native_definition::<GlobInput>(
        "tool-glob",
        NAME,
        "Find files whose paths match a glob (default 1000 files). Relative roots resolve from the execution cwd and absolute paths on the Client. Results use root-relative POSIX paths in depth-first order, sorting each directory by raw name bytes. Hidden and ignored files are included, symlinks skipped. For another page repeat the same arguments with the returned cursor. Restart without the cursor if sources change.",
        policy,
    )
}

pub(super) fn registration(policy: ToolInvocationPolicy) -> NativeToolRegistration {
    NativeToolRegistration::new(definition(policy), std::sync::Arc::new(GlobTool))
}

/// The native Glob executor.
pub struct GlobTool;

impl ToolExecutor for GlobTool {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move { run_glob(&invocation, &context).await }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

async fn run_glob(
    invocation: &ToolInvocation,
    context: &ToolExecutionContext<'_>,
) -> ToolExecutionResult {
    let input = match GlobInput::parse(&invocation.arguments) {
        Ok(input) => input,
        Err(error) => return failed_result(error),
    };
    let pattern = input.pattern.as_str();
    if pattern.len() > rustx_execution_protocol::MAX_SEARCH_GLOB_BYTES {
        return failed_result(format!(
            "glob pattern exceeds the {}-byte parser budget",
            rustx_execution_protocol::MAX_SEARCH_GLOB_BYTES
        ));
    }
    // The pattern is compiled Server-side once: the diagnostic the model
    // sees for a malformed glob is the Agent's own, and the Client
    // recompiles the same text for the physical match.
    if let Err(error) = globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
    {
        return failed_result(format!("invalid glob pattern {pattern:?}: {error}"));
    }
    let root = match interpret_file_path(
        context.workspace.root(),
        input.path.as_deref().unwrap_or("."),
    ) {
        Ok(root) => root,
        Err(error) => return failed_result(error),
    };
    // Cancellation observable before the exchange is admitted means the
    // dispatch never starts: no request frame is ever written for a
    // cancelled search.
    if context.cancellation.is_cancelled() {
        return cancelled_result(context.cancellation.reason());
    }
    // There is no Server-local traversal: the Session's admitted
    // Execution Client is the only physical searcher, reached through
    // the non-owning route composition bound to this workspace. An
    // unbound route is an honest refusal, never a fallback.
    let Some(scope) = context.workspace.execution_scope().cloned() else {
        return failed_result("Session execution unavailable: no admitted Execution Client");
    };
    let limit = input.limit();
    let continuing = input.cursor.is_some();
    let result = match scope
        .search(
            &root,
            rustx_execution_protocol::SearchSpec::Glob {
                pattern: input.pattern,
                cursor: input.cursor,
                limit: rustx_execution_protocol::DecimalU64::new(limit),
            },
            &context.cancellation,
        )
        .await
    {
        Ok(result) => result,
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
            return cancelled_result(context.cancellation.reason());
        }
        Err(error) => return failed_result(search_failure(&root, &error)),
    };
    project_search(result, NAME, limit, continuing)
}

//! Native Grep over the admitted Execution Client's paged search.

mod capture;
mod input;

use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::native::registration::{NativeToolRegistration, native_definition};
use crate::tools::native::search_failure::{project_search, search_failure};
use crate::tools::native::support::{cancelled_result, failed_result, interpret_file_path};
use crate::tools::types::ToolInvocationPolicy;
use crate::tools::types::{ToolExecutionResult, ToolInvocation};

use input::GrepInput;

/// The canonical model-facing name of the tool.
pub const NAME: &str = "grep";

/// The tool-owned registration of the native Grep tool.
#[must_use]
pub(super) fn definition(policy: ToolInvocationPolicy) -> crate::tools::types::ToolDefinition {
    native_definition::<GrepInput>(
        "tool-grep",
        NAME,
        "Search UTF-8 files for matching lines (default 100 matches). Lines are previewed to 500 Unicode characters. Relative roots resolve from the execution cwd and absolute paths on the Client. Results use root-relative POSIX paths in depth-first order, sorting each directory by raw name bytes. Hidden and ignored files are included, symlinks skipped. For another page repeat the same arguments with the returned cursor. Restart without the cursor if sources change.",
        policy,
    )
}

pub(super) fn registration(policy: ToolInvocationPolicy) -> NativeToolRegistration {
    NativeToolRegistration::new(definition(policy), std::sync::Arc::new(GrepTool))
}

/// The native Grep executor.
pub struct GrepTool;

impl ToolExecutor for GrepTool {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move { run_grep(&invocation, &context).await }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

fn validate_filters(input: &GrepInput) -> Result<(), String> {
    let pattern = input.pattern.as_str();
    // The pattern and the file filter are compiled Server-side once —
    // under the wire's own regex budgets — so the diagnostic the model
    // sees for a malformed or oversized pattern is the Agent's own; the
    // Client recompiles the same text for the physical match.
    if let Err(error) = grep_regex::RegexMatcherBuilder::new()
        .fixed_strings(input.literal())
        .case_insensitive(input.ignore_case())
        .multi_line(false)
        .size_limit(rustx_execution_protocol::MAX_SEARCH_BUFFER_BYTES)
        .dfa_size_limit(rustx_execution_protocol::MAX_SEARCH_BUFFER_BYTES)
        .build(pattern)
    {
        return Err(format!("invalid pattern {pattern:?}: {error}"));
    }
    if input
        .glob
        .as_deref()
        .is_some_and(|glob| glob.len() > rustx_execution_protocol::MAX_SEARCH_GLOB_BYTES)
    {
        return Err(format!(
            "grep glob filter exceeds the {}-byte parser budget",
            rustx_execution_protocol::MAX_SEARCH_GLOB_BYTES
        ));
    }
    if let Some(glob) = input.glob.as_deref()
        && let Err(error) = globset::GlobBuilder::new(glob)
            .literal_separator(true)
            .build()
    {
        return Err(format!("invalid glob {glob:?}: {error}"));
    }
    Ok(())
}

async fn run_grep(
    invocation: &ToolInvocation,
    context: &ToolExecutionContext<'_>,
) -> ToolExecutionResult {
    let input = match GrepInput::parse(&invocation.arguments) {
        Ok(input) => input,
        Err(error) => return failed_result(error),
    };
    if let Err(error) = validate_filters(&input) {
        return failed_result(error);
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
    let limit = input.limit();
    let continuing = input.cursor.is_some();
    let spec = rustx_execution_protocol::SearchSpec::Grep {
        literal: input.literal(),
        ignore_case: input.ignore_case(),
        context: input.context(),
        limit: rustx_execution_protocol::DecimalU64::new(limit),
        pattern: input.pattern,
        cursor: input.cursor,
        glob: input.glob,
    };
    let continuation = crate::tools::managed_import::locator_at(&root).is_some()
        || crate::tools::native::bash_operation_at(&root).is_some();
    if continuation {
        match capture::search(context, &root, &spec).await {
            Ok(Some(result)) => return project_search(result, NAME, limit, continuing),
            Ok(None) => {}
            Err(_) if context.cancellation.is_cancelled() => {
                return cancelled_result(context.cancellation.reason());
            }
            Err(error) => return failed_result(search_failure(&root, &error)),
        }
    }
    let Some(scope) = context.workspace.execution_scope().cloned() else {
        return failed_result("Session execution unavailable: no admitted Execution Client");
    };
    let retry = continuation.then(|| spec.clone());
    let result = if let Some(locator) = crate::tools::managed_import::locator_at(&root) {
        let Some(conversation) =
            rustx_execution_protocol::save::ConversationId::parse(context.conversation_id.as_str())
        else {
            return failed_result("saved output is unavailable for this Conversation");
        };
        scope
            .search_saved_output(locator, conversation, spec, &context.cancellation)
            .await
    } else if let Some(operation) = crate::tools::native::bash_operation_at(&root) {
        let conversation = context.conversation_id.as_str().to_owned();
        scope
            .inspect_bash_output(
                operation,
                move |key| rustx_execution_protocol::ClientRequest::SearchBashOutput {
                    key,
                    conversation,
                    spec,
                },
                &context.cancellation,
            )
            .await
            .map(|page| match page {
                rustx_execution_server::ContinuationPage::Search(search) => search,
                _ => {
                    unreachable!("validated Bash Grep reply")
                }
            })
    } else {
        scope.search(&root, spec, &context.cancellation).await
    };
    let result = match result {
        Ok(result) => result,
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
            return cancelled_result(context.cancellation.reason());
        }
        Err(error) => {
            if let Some(spec) = retry
                && let Ok(Some(page)) = capture::search(context, &root, &spec).await
            {
                return project_search(page, NAME, limit, continuing);
            }
            return failed_result(search_failure(&root, &error));
        }
    };
    project_search(result, NAME, limit, continuing)
}

use std::path::Path;

use rustx_execution_protocol::{
    MAX_SEARCH_GLOB_BYTES, ReadError, SearchOutput, SearchStop, save::ConversationId,
};
use rustx_execution_server::SearchResult;

use super::support::{cancelled_result, failed_result, interpret_file_path, success_text};
use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::types::{
    ManagedOutputContinuation, ToolExecutionResult, ToolInvocation, TruncationState,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SearchTool {
    Find,
    Ls,
    Grep,
}

impl ToolExecutor for SearchTool {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move { self.run(&invocation.arguments, &context).await }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

pub(super) fn validate_glob(pattern: &str) -> Result<(), String> {
    if pattern.len() > MAX_SEARCH_GLOB_BYTES {
        return Err(format!(
            "glob pattern exceeds the {MAX_SEARCH_GLOB_BYTES}-byte parser budget"
        ));
    }
    globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map_err(|error| format!("invalid glob: {error}"))?;
    Ok(())
}

impl SearchTool {
    async fn run(
        self,
        arguments: &serde_json::Value,
        context: &ToolExecutionContext<'_>,
    ) -> ToolExecutionResult {
        let Some(conversation) = ConversationId::parse(context.conversation_id.as_str()) else {
            return failed_result("search requires a valid Conversation");
        };
        let parse = match self {
            Self::Find => super::find::parse,
            Self::Ls => super::ls::parse,
            Self::Grep => super::grep::parse,
        };
        let (path, spec) = match parse(arguments, conversation) {
            Ok(input) => input,
            Err(error) => return failed_result(error),
        };
        let root =
            match interpret_file_path(context.workspace.root(), path.as_deref().unwrap_or(".")) {
                Ok(root) => root,
                Err(error) => return failed_result(error),
            };
        if context.cancellation.is_cancelled() {
            return cancelled_result(context.cancellation.reason());
        }
        let continuation = self == Self::Grep
            && (crate::tools::managed_import::locator_at(&root).is_some()
                || super::bash_operation_at(&root).is_some());
        if continuation && let Some(result) = super::grep::published(context, &root, &spec).await {
            return result;
        }
        let Some(scope) = context.workspace.execution_scope().cloned() else {
            return failed_result("Session execution unavailable: no admitted Execution Client");
        };
        let bash = if continuation {
            match scope
                .resolve_bash_output(&root, &context.cancellation)
                .await
            {
                Ok(value) => value,
                Err(error) => return failed_result(error.to_string()),
            }
        } else {
            None
        };
        let retry = continuation.then(|| spec.clone());
        let result = if self == Self::Grep
            && let Some(locator) = crate::tools::managed_import::locator_at(&root)
        {
            scope
                .search_saved_output(
                    locator,
                    spec.conversation().clone(),
                    spec,
                    &context.cancellation,
                )
                .await
        } else if let Some(operation) = bash {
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
                    rustx_execution_server::ContinuationPage::Search(result) => result,
                    _ => unreachable!("validated Bash grep reply"),
                })
        } else {
            scope.search(&root, spec, &context.cancellation).await
        };
        match result {
            Err(error)
                if error.kind() == std::io::ErrorKind::Interrupted
                    || context.cancellation.is_cancelled() =>
            {
                cancelled_result(context.cancellation.reason())
            }
            Err(error) => {
                if let Some(spec) = retry
                    && let Some(result) = super::grep::published(context, &root, &spec).await
                {
                    return result;
                }
                failed_result(search_failure(&root, &error))
            }
            Ok(_) if context.cancellation.is_cancelled() => {
                cancelled_result(context.cancellation.reason())
            }
            Ok(result) => self.project(result),
        }
    }

    pub(super) fn project(self, result: SearchResult) -> ToolExecutionResult {
        let mut notices = Vec::new();
        if result.hit_limit {
            let (unit, guidance) = match self {
                Self::Find => ("results", "Increase limit or refine the pattern"),
                Self::Ls => ("entries", "Increase limit to see more"),
                Self::Grep => ("matches", "Increase limit or refine the pattern"),
            };
            notices.push(format!(
                "{} {unit} limit reached. {guidance}",
                result.matches
            ));
        }
        if result.byte_limit {
            notices.push("50 KiB preview limit reached".to_owned());
        }
        if result.short_lines {
            notices.push("Some lines truncated to 500 characters in the preview".to_owned());
        }
        if let Some(stop) = result.incomplete {
            let reason = match stop.reason {
                SearchStop::Deadline => "search deadline elapsed",
                SearchStop::Unavailable => "directory or file I/O failed",
                SearchStop::Denied => "access denied",
                SearchStop::Changed => "source changed during search",
                SearchStop::WorkingBudget => "record or matcher exceeded the working budget",
            };
            let unit = if self == Self::Grep {
                "files"
            } else {
                "entries"
            };
            notices.push(format!("Incomplete search after {} verified {unit} ({reason}). Retry or narrow the search path", stop.files.get()));
        }
        let mut output = result.body;
        if notices.is_empty() {
            if output.is_empty() {
                output.push_str(match self {
                    Self::Find => "No files found matching pattern",
                    Self::Ls => "(empty directory)",
                    Self::Grep => "No matches found",
                });
            }
            return success_text(output, None);
        }
        if !output.is_empty() {
            output.push_str("\n\n");
        }
        output.push('[');
        output.push_str(&notices.join(". "));
        output.push(']');
        let mut original_bytes = None;
        let continuation = result.full_output.map(|publication| match publication {
            SearchOutput::Published { path, bytes } => {
                original_bytes = Some(bytes.get());
                if result.incomplete.is_some() {
                    ManagedOutputContinuation::Partial { locator: path, diagnostic: "Search stopped early. Only verified results were saved.".into() }
                } else {
                    ManagedOutputContinuation::Complete { locator: path }
                }
            }
            SearchOutput::Unavailable(reason) => ManagedOutputContinuation::Unavailable {
                diagnostic: format!("The Execution Client could not publish the selected search results ({reason:?})."),
            },
        });
        let mut response = success_text(
            output,
            Some(TruncationState {
                truncated: true,
                original_bytes,
            }),
        );
        response.managed_output = continuation.map(Box::new);
        response
    }
}

fn search_failure(root: &Path, error: &std::io::Error) -> String {
    let physical = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustx_execution_server::PhysicalError>())
        .map(|physical| physical.0);
    match physical {
        Some(ReadError::NotFound) => format!("Path not found: {}", root.display()),
        Some(ReadError::SearchNeedsDirectory) => format!("Not a directory: {}", root.display()),
        Some(ReadError::Denied) => format!("Cannot search {}: access denied", root.display()),
        Some(ReadError::Conflict) => format!("Cannot search {}: source changed", root.display()),
        Some(ReadError::SearchBudgetExceeded) => format!(
            "Incomplete search of {}: a record or matcher exceeded its working budget",
            root.display()
        ),
        _ => format!("Cannot search {}: {error}", root.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::types::ToolResultContent;
    use rustx_execution_protocol::{SearchIncomplete, SearchSpec, save::SaveCode};
    use serde_json::json;

    #[test]
    fn defaults_and_flat_arguments_match_the_tool_contracts() {
        let owner = || ConversationId::parse("conv-1").unwrap();
        let (path, grep) = super::super::grep::parse(&json!({"pattern":"x"}), owner()).unwrap();
        assert!(path.is_none());
        assert_eq!(grep.limit(), 100);
        assert!(matches!(
            grep,
            SearchSpec::Grep {
                ignore_case: false,
                literal: false,
                context: 0,
                glob: None,
                ..
            }
        ));
        let (path, find) = super::super::find::parse(&json!({"pattern":"*.rs"}), owner()).unwrap();
        assert!(path.is_none());
        assert_eq!(find.limit(), 1000);
        let (path, ls) = super::super::ls::parse(&json!({}), owner()).unwrap();
        assert!(path.is_none());
        assert_eq!(ls.limit(), 500);
        let (_, spec) = super::super::grep::parse(
            &json!({"pattern":"[", "literal":true, "ignoreCase":true, "limit":100_001}),
            owner(),
        )
        .unwrap();
        assert!(matches!(
            spec,
            SearchSpec::Grep {
                ignore_case: true,
                literal: true,
                ..
            }
        ));
        assert_eq!(spec.limit(), 100_001);
        for extra in [
            json!({"limit":0}),
            json!({"cursor":"obsolete"}),
            json!({"limit":-1}),
        ] {
            assert!(super::super::ls::parse(&extra, owner()).is_err());
            let mut query = extra;
            query["pattern"] = json!("x");
            assert!(super::super::find::parse(&query, owner()).is_err());
            assert!(super::super::grep::parse(&query, owner()).is_err());
        }
    }

    #[test]
    fn partial_and_unpublished_results_do_not_claim_complete_coverage() {
        let mut result = SearchResult {
            body: String::new(),
            matches: 0,
            hit_limit: false,
            byte_limit: false,
            short_lines: false,
            full_output: None,
            incomplete: Some(SearchIncomplete {
                files: 2.into(),
                reason: SearchStop::Denied,
            }),
        };
        let projected = SearchTool::Grep.project(result.clone());
        let ToolResultContent::Text(text) = &projected.content[0] else {
            panic!()
        };
        assert!(
            text.text
                .contains("Incomplete search after 2 verified files")
        );
        assert!(!text.text.contains("No matches"));
        assert!(projected.managed_output.is_none());
        result.matches = 1;
        result.body = "a:1: example".into();
        result.short_lines = true;
        result.full_output = Some(SearchOutput::Published {
            path: "/output/partial".into(),
            bytes: 600.into(),
        });
        let projected = SearchTool::Grep.project(result.clone());
        assert!(matches!(
            projected.managed_output.as_deref(),
            Some(ManagedOutputContinuation::Partial { .. })
        ));
        result.full_output = Some(SearchOutput::Unavailable(SaveCode::StorageUnavailable));
        let projected = SearchTool::Grep.project(result);
        assert!(matches!(
            projected.managed_output.as_deref(),
            Some(ManagedOutputContinuation::Unavailable { .. })
        ));
    }
}

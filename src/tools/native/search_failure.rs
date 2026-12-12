//! Shared Server-side projection of validated search pages and typed errors.

use std::path::Path;

use rustx_execution_protocol::{ReadError, SearchStop};

use super::support::success_text;
use crate::tools::types::{ToolExecutionResult, TruncationState};

/// Project only validated coverage and cursors. A page can contain context
/// alone, or no rows at all when a scan was interrupted.
pub(super) fn project_search(
    result: rustx_execution_server::SearchResult,
    tool: &str,
    limit: u64,
    continuing: bool,
) -> ToolExecutionResult {
    let glob = tool == "glob";
    let mut notices = Vec::new();
    if result.hit_limit {
        let unit = if glob { "results" } else { "matches" };
        notices.push(format!("{limit} {unit} limit reached"));
    }
    if result.byte_limit {
        notices.push("50KB limit reached".to_owned());
    }
    if result.short_lines {
        notices.push("Some lines truncated to 500 chars. Use read tool with offset=<line> and limit=1 to inspect the current source".to_owned());
    }
    if let Some(stop) = result.incomplete {
        let reason = match stop.reason {
            SearchStop::Deadline => "search deadline elapsed",
            SearchStop::Unavailable => "directory or file I/O failed",
            SearchStop::Denied => "access denied",
            SearchStop::Changed => "source changed during search",
            SearchStop::WorkingBudget => "record or matcher exceeded the working budget",
        };
        notices.push(format!(
            "Incomplete search after {} verified files on this page ({reason})",
            stop.files.get()
        ));
        if result.next_cursor.is_none() {
            notices.push("No resumable position. Retry or narrow the search path".to_owned());
        }
    }
    if let Some(cursor) = result.next_cursor {
        notices.push(format!(
            "Repeat {tool} with the same arguments and cursor={cursor}"
        ));
    }
    let mut output = result.body;
    if notices.is_empty() {
        if output.is_empty() {
            return success_text(
                match (glob, continuing) {
                    (true, false) => "No files found matching pattern",
                    (false, false) => "No matches found",
                    (true, true) => "No further files found matching pattern",
                    (false, true) => "No further matches found",
                },
                None,
            );
        }
        return success_text(output, None);
    }
    if !output.is_empty() {
        output.push_str("\n\n");
    }
    output.push('[');
    output.push_str(&notices.join(". "));
    output.push(']');
    success_text(
        output,
        Some(TruncationState {
            truncated: true,
            original_bytes: None,
        }),
    )
}

/// Renders one physical-search failure as the user-meaningful diagnostic
/// for the interpreted search `root`.
pub(super) fn search_failure(root: &Path, error: &std::io::Error) -> String {
    // The unavailable condition carries its own complete diagnostic —
    // wrapping it in "cannot search" would only obscure it.
    if error.kind() == std::io::ErrorKind::NotConnected {
        return error.to_string();
    }
    let physical = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustx_execution_server::PhysicalError>())
        .map(|physical| physical.0);
    match physical {
        Some(ReadError::NotFound) => {
            format!("{} is not a directory or a file", root.display())
        }
        Some(ReadError::SearchNeedsDirectory) => {
            "glob searches a directory; the path names a single file".to_owned()
        }
        Some(ReadError::Denied) => {
            format!("cannot search {}: access is denied", root.display())
        }
        Some(ReadError::Conflict) => format!(
            "cannot search {}: source or query changed. Restart without a cursor",
            root.display()
        ),
        Some(ReadError::SearchBudgetExceeded) => format!(
            "cannot search {}: a record or the grep engine exceeded its working budget",
            root.display()
        ),
        _ => format!("cannot search {}: {error}", root.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::types::ToolResultContent;
    use rustx_execution_protocol::SearchIncomplete;

    #[test]
    fn interrupted_empty_search_reports_coverage_and_a_next_action() {
        for tool in ["glob", "grep"] {
            for (reason, files, cursor) in [
                (SearchStop::Unavailable, 0, None),
                (SearchStop::Deadline, 3, Some("1".repeat(96))),
            ] {
                let page = rustx_execution_server::SearchResult {
                    body: String::new(),
                    matches: 0,
                    hit_limit: false,
                    byte_limit: false,
                    short_lines: false,
                    next_cursor: cursor.clone(),
                    incomplete: Some(SearchIncomplete {
                        reason,
                        files: rustx_execution_protocol::DecimalU64::new(files),
                    }),
                };
                let result = project_search(page, tool, 10, false);
                assert!(result.truncation.is_some_and(|state| state.truncated));
                let [ToolResultContent::Text(text)] = result.content.as_slice() else {
                    panic!("expected a notice")
                };
                assert!(
                    text.text
                        .contains(&format!("Incomplete search after {files} verified files"))
                );
                assert!(!text.text.contains("found"));
                if let Some(cursor) = cursor {
                    assert!(text.text.contains(&format!("cursor={cursor}")));
                } else {
                    assert!(text.text.contains("Retry or narrow"));
                }
            }
        }
    }
}

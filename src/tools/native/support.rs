//! Shared deterministic helpers of the native tool implementations.

use std::path::{Path, PathBuf};

use crate::runtime::types::CancellationReason;
use crate::tools::managed_output::ManagedToolOutput;
use crate::tools::types::{
    ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
};

/// Interprets one model-facing file path against the authoritative execution
/// directory and lexically normalizes it.
///
/// This is a syntax-only boundary: it resolves relative paths against `cwd`,
/// removes `.` and `..` components without consulting the filesystem, and
/// leaves symlink/effective-target resolution to the mutation layer. Absolute
/// paths are interpreted verbatim on the admitted Client; physical traversal
/// is descriptor-relative and does not follow symlinks.
#[must_use]
pub fn interpret_path(cwd: &Path, requested: &str) -> PathBuf {
    let path = Path::new(requested);
    let interpreted = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    lexical_normalize(&interpreted)
}

/// Resolves an Agent file-tool path, rejecting relative traversal above the
/// execution cwd before normalization can hide it. Absolute Client paths may
/// explicitly name locations outside the workspace.
///
/// # Errors
///
/// Returns a diagnostic when a relative path crosses above the cwd.
pub fn interpret_file_path(cwd: &Path, requested: &str) -> Result<PathBuf, String> {
    let path = Path::new(requested);
    if !path.is_absolute() {
        let mut depth = 0_usize;
        for part in path.components() {
            match part {
                std::path::Component::Normal(_) => depth += 1,
                std::path::Component::ParentDir if depth == 0 => {
                    return Err("relative file path cannot leave the Client workspace".into());
                }
                std::path::Component::ParentDir => depth -= 1,
                std::path::Component::CurDir => {}
                _ => return Err("invalid relative file path".into()),
            }
        }
    }
    Ok(interpret_path(cwd, requested))
}

/// Removes `.` and `..` components without traversing the filesystem.
///
/// The native execution cwd is absolute, so the result of
/// [`interpret_path`] is absolute. The component handling nevertheless keeps
/// relative `..` components when called with a relative path, which preserves
/// the standard `Path` semantics and avoids string-based path rewriting.
#[must_use]
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            std::path::Component::RootDir => normalized.push(component.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                let can_pop = normalized
                    .components()
                    .next_back()
                    .is_some_and(|last| matches!(last, std::path::Component::Normal(_)));
                if can_pop {
                    normalized.pop();
                } else if !normalized.has_root() {
                    normalized.push(component.as_os_str());
                }
            }
            std::path::Component::Normal(name) => normalized.push(name),
        }
    }
    normalized
}

pub use super::mutation::{BoundMutationTarget, PreparedRemoteMutation};

/// Binds the Write/Edit mutation claim for one prepared invocation, or
/// returns `None` for non-mutation tools and for arguments the tool's
/// own parser will reject — the parser's canonical wording is
/// authoritative.
///
/// For a builtin `write`/`edit` the binder resolves the logical path
/// with [`interpret_file_path`], applies the lexical managed-output guard,
/// and sends the full planned operation — the write payload or the edit
/// replacements — to the Session's admitted Client as a `Current`
/// expectation prepare *before* authorization. The Client retains the
/// target with inline write bytes or an anonymous edit result. The later
/// commit or abort consumes the ticket exactly once. A prepare failure is
/// deferred into the bound target so the tool can render it.
///
/// # Errors
///
/// Returns `Err` for a missing or escaping relative path, a managed-output
/// guard denial, or a Client preparation failure.
pub async fn bind_invocation_mutation_target(
    origin: &crate::tools::types::ToolOrigin,
    tool_name: &str,
    arguments: &serde_json::Value,
    workspace: &crate::tools::workspace::Workspace,
    tool_output: &ManagedToolOutput,
    artifacts: &crate::tools::ArtifactStore,
    cancellation: &crate::runtime::cancellation::ExecutionCancellation,
) -> Result<Option<BoundMutationTarget>, String> {
    if !matches!(origin, crate::tools::types::ToolOrigin::Builtin)
        || !matches!(tool_name, "write" | "edit")
    {
        return Ok(None);
    }
    let requested = arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "write/edit invocation is missing a path".to_owned())?;
    let interpreted = interpret_file_path(workspace.root(), requested)?;
    tool_output
        .ensure_model_mutation_allowed(&interpreted)
        .map_err(|error| error.to_string())?;
    // No admitted Client means no mutation claim exists at all — the
    // failure short-circuits here, never a target bound on nothing.
    let Some(scope) = workspace.execution_scope().cloned() else {
        return Err(format!(
            "{} {requested}: Session execution unavailable: no admitted Execution Client",
            verb(tool_name),
        ));
    };
    if crate::tools::native::bash_operation_at(&interpreted).is_some()
        && (crate::tools::capture::open(artifacts, &interpreted, cancellation)
            .await
            .map_err(|error| error.to_string())?
            .is_some()
            || scope
                .resolve_bash_output(&interpreted, cancellation)
                .await
                .map_err(|error| error.to_string())?
                .is_some())
    {
        return Err(format!(
            "the Bash continuation path {requested:?} is read-only"
        ));
    }
    let mut review = None;
    let prepared = match tool_name {
        "write" => {
            let Ok(input) = super::write::WriteInput::parse(arguments) else {
                return Ok(None);
            };
            let staged = super::write::stage(input.content, artifacts, cancellation)
                .await
                .map_err(|error| format!("cannot persist {requested}: {error}"))?;
            if let Some(text) = staged.review {
                let mut resolved = arguments.clone();
                resolved["content"] = text.into();
                review = Some(resolved);
            }
            scope
                .prepare_write_reader(&interpreted, staged.reader, staged.len, cancellation)
                .await
                .map_err(|error| format!("cannot persist {requested}: {error}"))
        }
        "edit" => {
            // Strict shape: every element must carry both texts — a
            // partial or malformed array prepares nothing and the tool's
            // parser produces the canonical rejection.
            let Some(edits) = arguments.get("edits").and_then(serde_json::Value::as_array) else {
                return Ok(None);
            };
            if edits.is_empty() {
                return Ok(None);
            }
            let mut replacements = Vec::with_capacity(edits.len());
            for edit in edits {
                let (Some(old), Some(new)) = (
                    edit.get("oldText").and_then(serde_json::Value::as_str),
                    edit.get("newText").and_then(serde_json::Value::as_str),
                ) else {
                    return Ok(None);
                };
                replacements.push(rustx_execution_protocol::TextReplacement {
                    old_text: old.to_owned(),
                    new_text: new.to_owned(),
                });
            }
            scope
                .prepare_edit(&interpreted, replacements, cancellation)
                .await
                .map_err(|error| edit_prepare_error(&error, requested, edits.len()))
        }
        _ => unreachable!("tool name gated above"),
    }?;
    Ok(Some(BoundMutationTarget::ready(
        interpreted,
        review,
        std::sync::Arc::new(PreparedRemoteMutation::new(scope, prepared)),
    )))
}

/// The historical `cannot persist`/`cannot read` opener each tool uses.
fn verb(tool_name: &str) -> &'static str {
    if tool_name == "edit" {
        "cannot read"
    } else {
        "cannot persist"
    }
}

/// Renders one edit prepare failure with the tool's historical
/// diagnostics: a `RefusedEdit`-downcastable error renders through the
/// edit kernel's exact wording — denied edits never expose source
/// content — and every other failure keeps the `cannot read` prefix.
fn edit_prepare_error(error: &std::io::Error, requested: &str, total: usize) -> String {
    if let Some(refused) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustx_execution_server::RefusedEdit>())
    {
        return crate::tools::native::edit::edit_failure(requested, total, refused.0);
    }
    format!("cannot read {requested}: {error}")
}

/// A normalized failed tool result. A business-level failure of a native
/// tool is a normal failed tool result; it never becomes an attempt-level
/// runtime failure.
#[must_use]
pub fn failed_result(error: impl Into<String>) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Failed {
            error: error.into(),
        },
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

/// A normalized cancelled tool result for an executor that has already been
/// invoked. The Agent Loop remains authoritative and normalizes the final
/// result, but this direct executor result cannot claim `BeforeStart`.
#[must_use]
pub fn cancelled_result(reason: CancellationReason) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Cancelled {
            reason,
            phase: ToolCancellationPhase::DuringExecution,
        },
        content: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

/// A normalized successful structured result used by tools whose contract is
/// intentionally JSON (for example the subagent intrinsic).
#[must_use]
pub fn success_json(value: serde_json::Value) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Success,
        content: vec![ToolResultContent::Json { value }],
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

/// A normalized successful plain-text result.
#[must_use]
pub fn success_text(
    text: impl Into<String>,
    truncation: Option<crate::tools::types::TruncationState>,
) -> ToolExecutionResult {
    ToolExecutionResult {
        todo_effects: Vec::new(),
        deliveries: Vec::new(),
        status: ToolExecutionStatus::Success,
        content: vec![ToolResultContent::Text(
            crate::message::content::TextBlock { text: text.into() },
        )],
        duration_ms: 0,
        exit_code: None,
        artifacts: Vec::new(),
        truncation,
        workflow: None,
        managed_output: None,
    }
}

pub(super) fn capture_result(
    mut result: ToolExecutionResult,
    complete: bool,
) -> ToolExecutionResult {
    if !complete && let [ToolResultContent::Text(text)] = result.content.as_mut_slice() {
        text.text.push_str(
            "\n\n[Partial capture. The saved log does not contain the entire command output.]",
        );
        result.truncation = Some(crate::tools::types::TruncationState {
            truncated: true,
            original_bytes: None,
        });
    }
    result
}

pub(super) async fn render_list(
    list: impl serde::Serialize + Send + 'static,
    mut save: crate::tools::managed_import::BufferedImport,
) -> Result<ToolExecutionResult, String> {
    use crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES;
    use crate::tools::output::{TextPreviewCapture, ToolOutputWriter};
    use crate::tools::types::{ManagedOutputContinuation, TruncationState};
    let (preview, save) = tokio::task::spawn_blocking(move || {
        let mut preview = TextPreviewCapture::new(FOREGROUND_TOOL_RESULT_PREVIEW_BYTES);
        let mut writer = ToolOutputWriter::over_sink(|text| {
            preview.push(text);
            save.push(text);
            Ok(())
        });
        serde_json::to_writer_pretty(&mut writer, &list).map_err(|error| error.to_string())?;
        writer.finish()?;
        Ok::<_, String>((preview, save))
    })
    .await
    .map_err(|error| error.to_string())??;
    let original_bytes = Some(preview.total());
    let (text, truncated) = preview.finish();
    if !truncated {
        return serde_json::from_str(&text)
            .map(success_json)
            .map_err(|error| error.to_string());
    }
    let mut result = success_text(
        text,
        Some(TruncationState {
            truncated,
            original_bytes,
        }),
    );
    result.managed_output = Some(Box::new(match save.finish().await {
        Some(Ok(locator)) => ManagedOutputContinuation::Complete { locator },
        Some(Err(diagnostic)) => ManagedOutputContinuation::Unavailable { diagnostic },
        None => ManagedOutputContinuation::Unavailable {
            diagnostic: "The complete list could not be saved".into(),
        },
    }));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::managed_output::ManagedToolOutput;
    use crate::tools::workspace::Workspace;

    fn workspace() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        (dir, workspace)
    }

    fn cancellation() -> crate::runtime::cancellation::ExecutionCancellation {
        crate::runtime::cancellation::ExecutionCancellation::detached(
            crate::runtime::cancellation::CancellationSignal::new(),
            crate::runtime::types::CancellationReason::UserRequested,
        )
    }

    #[tokio::test]
    async fn external_write_and_edit_names_never_bind_mutation_targets() {
        use crate::tools::types::ToolOrigin;
        let (dir, workspace) = workspace();
        let output = ManagedToolOutput::new(
            crate::runtime::identity::ConversationId::new(
                "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
            ),
            dir.path().join("tool-output"),
        )
        .unwrap();
        let artifacts = crate::tools::ArtifactStore::new(
            crate::runtime::identity::ConversationId::new(
                "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
            ),
            dir.path().join("artifacts"),
        )
        .unwrap();
        let cancellation = cancellation();
        for origin in [
            ToolOrigin::Mcp {
                server_id: crate::runtime::identity::McpServerId::new("remote"),
                source: None,
                plugin: None,
            },
            ToolOrigin::ManagedPython {
                package: "remote".into(),
            },
            ToolOrigin::Host {
                namespace: None,
                name: "remote".into(),
            },
        ] {
            for name in ["write", "edit"] {
                assert!(
                    bind_invocation_mutation_target(
                        &origin,
                        name,
                        &serde_json::json!({}),
                        &workspace,
                        &output,
                        &artifacts,
                        &cancellation,
                    )
                    .await
                    .unwrap()
                    .is_none()
                );
                assert!(
                    bind_invocation_mutation_target(
                        &origin,
                        name,
                        &serde_json::json!({"path": output.root().unwrap()}),
                        &workspace,
                        &output,
                        &artifacts,
                        &cancellation,
                    )
                    .await
                    .unwrap()
                    .is_none()
                );
            }
        }
        assert!(
            bind_invocation_mutation_target(
                &ToolOrigin::Builtin,
                "write",
                &serde_json::json!({}),
                &workspace,
                &output,
                &artifacts,
                &cancellation,
            )
            .await
            .is_err()
        );
    }
}

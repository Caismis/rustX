//! Native Write tool.
//!
//! Write resolves relative paths against the execution cwd, creates missing
//! parent directories, and commits a complete UTF-8 snapshot atomically.
//! Absolute paths refer to the Client filesystem; official global skill
//! directories are read-only. Runtime-owned `ManagedToolOutput` paths
//! remain read-only to model-originated mutation.

mod input;

use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::native::registration::{NativeToolRegistration, native_definition};
use crate::tools::native::support::{failed_result, success_text};
use crate::tools::types::ToolInvocationPolicy;
use crate::tools::types::{ToolExecutionResult, ToolInvocation};

pub(super) use input::WriteInput;

/// The canonical model-facing name of the tool.
pub const NAME: &str = "write";

/// The canonical identity of the rustX native Write capability.
pub(crate) const TOOL_ID: &str = "tool-write";

/// The tool-owned registration of the native Write tool.
#[must_use]
pub(super) fn definition(policy: ToolInvocationPolicy) -> crate::tools::types::ToolDefinition {
    native_definition::<WriteInput<'static>>(
        TOOL_ID,
        NAME,
        "Create or replace a UTF-8 file through the Session's admitted Execution Client. Resolve relative paths from the execution cwd; absolute paths refer to the Client filesystem. Official global skill directories are read-only. Missing parent directories are created automatically.",
        policy,
        serde_json::json!({"type":"string"}),
    )
}

pub(super) fn registration(policy: ToolInvocationPolicy) -> NativeToolRegistration {
    NativeToolRegistration::new(definition(policy), std::sync::Arc::new(WriteTool))
}

pub(super) struct StagedWrite {
    pub reader: Box<dyn std::io::Read + Send>,
    pub len: u64,
    pub review: Option<String>,
}

pub(super) async fn stage(
    content: crate::tools::text_input::TextInput<&str>,
    artifacts: &crate::tools::ArtifactStore,
    cancellation: &crate::runtime::cancellation::ExecutionCancellation,
) -> std::io::Result<StagedWrite> {
    use crate::runtime::permission::review::LARGE_ARGUMENTS_BUDGET;
    use crate::tools::text_input::TextInput;
    use std::io::{Cursor, Read, Seek};
    match content {
        TextInput::Inline(text) => {
            let len = text.len() as u64;
            if text.len() <= LARGE_ARGUMENTS_BUDGET {
                return Ok(StagedWrite {
                    reader: Box::new(Cursor::new(text.to_owned())),
                    len,
                    review: None,
                });
            }
            use tokio::io::{AsyncSeekExt, AsyncWriteExt};
            let mut file = tokio::fs::File::from_std(tempfile::tempfile()?);
            for chunk in text.as_bytes().chunks(LARGE_ARGUMENTS_BUDGET) {
                if cancellation.is_cancelled() {
                    return Err(std::io::Error::other("write cancelled"));
                }
                file.write_all(chunk).await?;
            }
            file.rewind().await?;
            Ok(StagedWrite {
                reader: Box::new(file.into_std().await),
                len,
                review: None,
            })
        }
        TextInput::Reference(source) => {
            let store = artifacts.clone();
            let cancellation = cancellation.clone();
            tokio::task::spawn_blocking(move || {
                let mut file = tempfile::tempfile()?;
                source.copy_verified(&store, &mut file, || cancellation.is_cancelled())?;
                let review = if source.bytes <= LARGE_ARGUMENTS_BUDGET as u64 {
                    file.rewind()?;
                    let mut text = String::new();
                    file.read_to_string(&mut text)?;
                    Some(text)
                } else {
                    None
                };
                file.rewind()?;
                Ok(StagedWrite {
                    reader: Box::new(file),
                    len: source.bytes,
                    review,
                })
            })
            .await?
        }
    }
}

/// The native Write executor.
pub struct WriteTool;

impl ToolExecutor for WriteTool {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move { run_write(&invocation, &context).await }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

pub(super) async fn run_write(
    invocation: &ToolInvocation,
    context: &ToolExecutionContext<'_>,
) -> ToolExecutionResult {
    let input = match WriteInput::parse(&invocation.arguments) {
        Ok(input) => input,
        Err(error) => return failed_result(error),
    };
    let Some(bound) = context.bound_mutation.as_ref() else {
        return failed_result(
            "write mutation target was not bound at authorization; refusing to resolve independently",
        );
    };
    // Every prepare failure short-circuited at bind — a bound target
    // always holds the live ticketed owner for this exact invocation.
    let owner = bound.prepared();
    match owner.commit(&context.cancellation).await {
        Ok(_) => success_text(format!("Successfully wrote to {}", input.path), None),
        Err(error) => crate::tools::native::mutation::commit_error_result(
            input.path,
            &context.cancellation,
            &error,
        ),
    }
}

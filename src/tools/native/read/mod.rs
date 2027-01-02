#[cfg(test)]
mod document;
#[cfg(test)]
pub(crate) use document::read_hooks;
mod image;
mod input;
#[cfg(test)]
mod testdata;

use std::fmt::Write as _;

use crate::tools::native::registration::{NativeToolRegistration, native_definition};
use crate::tools::native::support::{
    cancelled_result, failed_result, interpret_file_path, success_text,
};
use rustx_transcript::tools::deadline::ToolProgressCapability;
use rustx_transcript::tools::invocation::ProgrammaticResultContent;
use rustx_transcript::tools::types::ToolInvocationPolicy;
use rustx_transcript::tools::types::{
    ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolResultContent, TruncationState,
};
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
};

use input::ReadInput;

/// The canonical model-facing name of the tool.
pub const NAME: &str = "read";
pub(crate) const TOOL_ID: &str = "tool-read";

#[must_use]
pub(super) fn definition(
    policy: ToolInvocationPolicy,
) -> rustx_transcript::tools::types::ToolDefinition {
    native_definition::<ReadInput>(
        TOOL_ID,
        NAME,
        "Read text, images, or PDF, DOCX, XLSX, or PPTX as deterministic Markdown. Text previews cover 2,000 lines or 50 KiB. Continue at the suggested offset.",
        policy,
        serde_json::json!({"anyOf":[{"type":"string"},{"type":"object","properties":{
            "type":{"const":"image"},"data":{"type":"string"},"mimeType":{"type":"string"},"note":{"type":"string"}
        },"required":["type","data","mimeType","note"]}]}),
    )
}

pub(super) fn registration(policy: ToolInvocationPolicy) -> NativeToolRegistration {
    NativeToolRegistration::new(definition(policy), std::sync::Arc::new(ReadTool))
}

/// The native Read executor.
pub struct ReadTool;

impl ToolExecutor for ReadTool {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let result = run_read(&invocation, &context).await;
                if let Some(output) = context.programmatic_output
                    && result.status == ToolExecutionStatus::Success
                    && let [ToolResultContent::Text(text)] = result.content.as_slice()
                {
                    publish_value(output, serde_json::Value::String(text.text.clone()));
                }
                result
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::None
    }
}

fn publish_value(output: &crate::tools::invocation::ProgrammaticOutput, value: serde_json::Value) {
    output.publish(
        None,
        ProgrammaticResultContent::Complete {
            structured_content: Some(value),
            content: Vec::new(),
        },
    );
}

async fn read_delegation(
    input: ReadInput,
    context: &ToolExecutionContext<'_>,
) -> ToolExecutionResult {
    if input.offset.is_some() || input.limit.is_some() {
        return failed_result("use the delegation continuation path without offset or limit");
    }
    let store = context.artifacts.clone();
    let page = tokio::task::spawn_blocking(move || {
        crate::tools::text_input::read_page(&store, &input.path)
    })
    .await;
    if context.cancellation.is_cancelled() {
        return cancelled_result(context.cancellation.reason());
    }
    match page {
        Ok(Ok(text)) => success_text(text, None),
        Ok(Err(error)) => failed_result(error.to_string()),
        Err(error) => failed_result(error.to_string()),
    }
}

async fn run_read(
    invocation: &ToolInvocation,
    context: &ToolExecutionContext<'_>,
) -> ToolExecutionResult {
    let input = match ReadInput::parse(&invocation.arguments) {
        Ok(input) => input,
        Err(error) => return failed_result(error),
    };
    let target = match interpret_file_path(context.workspace.root(), &input.path) {
        Ok(target) => target,
        Err(error) => return failed_result(error),
    };
    if context.cancellation.is_cancelled() {
        return cancelled_result(context.cancellation.reason());
    }
    if input
        .path
        .starts_with(crate::tools::text_input::DELEGATION_PREFIX)
    {
        return read_delegation(input, context).await;
    }
    if image::supports(&target) {
        return image::read(
            target,
            context,
            #[cfg(test)]
            || {},
            #[cfg(test)]
            || {},
        )
        .await;
    }
    let format = match rustx_execution_protocol::classify_source(&target) {
        rustx_execution_protocol::SourceKind::Document(format) => Some(format),
        rustx_execution_protocol::SourceKind::Text => None,
    };
    let continuation = crate::tools::managed_import::locator_at(&target).is_some()
        || crate::tools::native::bash_operation_at(&target).is_some();
    if continuation && let Some(result) = read_published(&target, &input, context).await {
        return result;
    }
    let Some(scope) = context.workspace.execution_scope().cloned() else {
        return failed_result("Session execution unavailable: no admitted Execution Client");
    };
    let bash = scope
        .resolve_bash_output(&target, &context.cancellation)
        .await;
    let saved = crate::tools::managed_import::locator_at(&target);
    let managed = matches!(bash, Ok(Some(_))) || saved.is_some();
    let page = if let Err(error) = bash {
        Err(error)
    } else if let Some(locator) = saved {
        let Some(conversation) =
            rustx_execution_protocol::save::ConversationId::parse(context.conversation_id.as_str())
        else {
            return failed_result("saved output is unavailable for this Conversation");
        };
        scope
            .read_saved_output(
                locator,
                conversation,
                input.offset(),
                input.limit,
                &context.cancellation,
            )
            .await
    } else if let Ok(Some(operation)) = bash {
        scope
            .read_bash_output(
                operation,
                context.conversation_id.as_str().to_owned(),
                input.offset(),
                input.limit,
                &context.cancellation,
            )
            .await
    } else {
        scope
            .read_page(
                &target,
                input.offset(),
                input.limit,
                format.is_some(),
                &context.cancellation,
            )
            .await
    };
    let page = match page {
        Ok(page) => page,
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
            return cancelled_result(context.cancellation.reason());
        }
        Err(error) => {
            if continuation && let Some(result) = read_published(&target, &input, context).await {
                return result;
            }
            return failed_result(read_failure(&target, format, &error));
        }
    };
    project_page(&page, &input, context.bash_route, managed)
}

async fn read_published(
    target: &std::path::Path,
    input: &ReadInput,
    context: &ToolExecutionContext<'_>,
) -> Option<ToolExecutionResult> {
    let reader =
        match crate::tools::capture::open(context.artifacts, target, &context.cancellation).await {
            Ok(reader) => reader?,
            Err(error) => return Some(failed_result(read_failure(target, None, &error))),
        };
    let offset = input.offset();
    let limit = input.limit;
    let complete = reader.complete;
    let result = tokio::task::spawn_blocking(move || reader.lines(offset, limit)).await;
    Some(if context.cancellation.is_cancelled() {
        cancelled_result(context.cancellation.reason())
    } else {
        match result {
            Ok(Ok(page)) => super::support::capture_result(
                project_page(&page, input, context.bash_route, true),
                complete,
            ),
            Ok(Err(error)) => failed_result(read_failure(target, None, &error)),
            Err(_) => failed_result("saved output reader failed"),
        }
    })
}

fn read_failure(
    target: &std::path::Path,
    format: Option<rustx_execution_protocol::DocumentFormat>,
    error: &std::io::Error,
) -> String {
    use rustx_execution_protocol::ReadError;
    if error.kind() == std::io::ErrorKind::NotConnected {
        return error.to_string();
    }
    let physical = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustx_execution_server::PhysicalError>())
        .map(|physical| physical.0);
    match physical {
        Some(ReadError::InvalidUtf8) => format!(
            "{} is not a UTF-8 text file; binary content is never fabricated as text",
            target.display()
        ),
        Some(ReadError::DocumentTooLarge) => format!(
            "{} is at least {} bytes; document reads are bounded to {} bytes",
            target.display(),
            rustx_execution_protocol::MAX_DOCUMENT_SOURCE_BYTES + 1,
            rustx_execution_protocol::MAX_DOCUMENT_SOURCE_BYTES
        ),
        Some(ReadError::NoTextLayer) => format!(
            "{} has no extractable text layer; rustX never performs OCR or image inference",
            target.display()
        ),
        Some(ReadError::DocumentDecodeFailed | ReadError::UnsupportedDocument) => format!(
            "cannot decode {} as {}: document decode failed",
            target.display(),
            format.map_or("document", rustx_execution_protocol::DocumentFormat::label)
        ),
        Some(ReadError::NotFound) => {
            format!("cannot read {}: the path does not exist", target.display())
        }
        Some(ReadError::Denied) => {
            format!("cannot read {}: access is denied", target.display())
        }
        Some(ReadError::Conflict) => format!(
            "cannot read {}: the file changed while it was being read",
            target.display()
        ),
        _ => format!("cannot read {}: {error}", target.display()),
    }
}

fn project_page(
    page: &rustx_confined_fs::TextPage,
    input: &ReadInput,
    bash_route: rustx_declarations::capabilities::selection::SourceExposure,
    managed: bool,
) -> ToolExecutionResult {
    let offset = input.offset();
    let total_lines = page.total_lines;
    let shown = u64::from(page.shown_lines);
    match page.end {
        rustx_confined_fs::PageEnd::OffsetPastEnd => {
            return failed_result(format!(
                "Offset {offset} is beyond end of file ({total_lines} lines total)"
            ));
        }
        rustx_confined_fs::PageEnd::FirstLineTooLarge { bytes } => {
            let text = oversized_line(&input.path, offset, bytes, bash_route, managed);
            return success_text(
                text,
                Some(TruncationState {
                    truncated: true,
                    original_bytes: Some(page.original_bytes),
                }),
            );
        }
        _ => {}
    }

    let mut output = page.text.clone();
    let continuation_offset = offset.saturating_add(shown);
    match page.end {
        rustx_confined_fs::PageEnd::LineLimit => {
            let _ = write!(
                output,
                "\n\n[Showing lines {offset}-{} of {total_lines}. Use offset={continuation_offset} to continue.]",
                continuation_offset.saturating_sub(1)
            );
        }
        rustx_confined_fs::PageEnd::ByteLimit => {
            let _ = write!(
                output,
                "\n\n[Showing lines {offset}-{} of {total_lines} (50KB limit). Use offset={continuation_offset} to continue.]",
                continuation_offset.saturating_sub(1)
            );
        }
        rustx_confined_fs::PageEnd::RequestedLimit => {
            let _ = write!(
                output,
                "\n\n[{} more lines in file. Use offset={continuation_offset} to continue.]",
                total_lines.saturating_sub(offset.saturating_sub(1).saturating_add(shown))
            );
        }
        rustx_confined_fs::PageEnd::Complete
        | rustx_confined_fs::PageEnd::FirstLineTooLarge { .. }
        | rustx_confined_fs::PageEnd::OffsetPastEnd => {}
    }

    let truncated = page.end != rustx_confined_fs::PageEnd::Complete;
    success_text(
        output,
        truncated.then_some(TruncationState {
            truncated: true,
            original_bytes: Some(page.original_bytes),
        }),
    )
}

fn oversized_line(
    path: &str,
    offset: u64,
    bytes: u64,
    bash_route: rustx_declarations::capabilities::selection::SourceExposure,
    managed: bool,
) -> String {
    use rustx_declarations::capabilities::selection::SourceExposure;
    let size = format_size(bytes);
    let reason = format!(
        "Line {offset} is {size}, exceeds 50.0KB limit ({bytes} bytes in this line). A line offset cannot split a single line."
    );
    if managed {
        return format!("[{reason} Download the saved output and reformat it into shorter lines.]");
    }
    let via = match bash_route {
        SourceExposure::Disabled => {
            return format!(
                "[{reason} Ask the user to reformat the file into shorter lines on the Execution Client.]"
            );
        }
        SourceExposure::Direct => "bash",
        SourceExposure::CodeMode => "tools.bash in codemode",
    };
    let quoted = path.replace('\'', "'\\''");
    if matches!(
        rustx_execution_protocol::classify_source(std::path::Path::new(path)),
        rustx_execution_protocol::SourceKind::Document(_)
    ) {
        return format!(
            "[{reason} Extract the document '{quoted}' to text with a format-aware converter using {via}, then wrap the text into shorter lines.]"
        );
    }
    format!(
        "[{reason} Use {via} to extract a prefix with sed -n '{offset}p;{offset}q' < '{quoted}' | head -c {} or reformat the file into shorter lines.]",
        rustx_execution_protocol::MAX_TEXT_BYTES
    )
}

fn format_size(bytes: u64) -> String {
    format!("{}.{:01}KB", bytes / 1024, bytes % 1024 * 10 / 1024)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::Path;

    use super::{NAME, ReadTool, document, testdata};
    use crate::runtime::identity::{ConversationId, ToolCallId, ToolId};
    use crate::skills::{SkillDiscovery, SkillDiscoveryConfig, SkillSnapshot};
    use crate::tools::artifacts::ArtifactStore;
    use crate::tools::environment::ToolEnvironment;
    use crate::tools::managed_output::ManagedToolOutput;
    use crate::tools::workspace::Workspace;
    use rustx_transcript::tools::types::{
        ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolInvocationMode,
        ToolInvocationPolicy, ToolProgress, ToolResultContent,
    };
    use {
        crate::tools::executor::{ToolExecutionContext, ToolExecutor},
        rustx_host::tools::ProgressReporter,
    };

    struct NoProgress;

    impl ProgressReporter for NoProgress {
        fn report(&self, _progress: ToolProgress) {}
    }

    #[test]
    fn description_states_the_client_filesystem_contract() {
        let description = super::registration(ToolInvocationPolicy::default())
            .definition
            .description;
        assert!(description.contains("suggested offset"));
    }

    #[test]
    fn description_states_the_document_projection_contract() {
        let description = super::registration(ToolInvocationPolicy::default())
            .definition
            .description;
        assert!(description.contains("PDF, DOCX, XLSX, or PPTX"));
        assert!(description.contains("deterministic Markdown"));
        assert!(!description.contains("xberg"));
        assert!(!description.contains("OCR"));
    }

    /// A Skill package is an ordinary host directory. Read reaches its
    /// `SKILL.md` through the exact published catalog location, and reaches a
    /// bundled asset through the same relative spelling `SKILL.md` uses —
    /// exactly what Bash would run. No virtual namespace participates.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn reads_skill_files_at_their_published_host_paths() {
        let directory = tempfile::tempdir().expect("temporary root");
        let execution = crate::session_execution_support::ExecutionFixture::new(directory.path());
        let mut workspace = Workspace::new(directory.path()).expect("workspace");
        workspace.bind_execution_scope(Some(execution.scope.clone()));
        let skill_root = directory.path().join(".agents/skills");
        let skill = skill_root.join("release-guide");
        std::fs::create_dir_all(skill.join("assets")).expect("Skill root");
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: release-guide\ndescription: Release guidance.\n---\nUse assets/checklist.md\n",
        )
        .expect("SKILL.md");
        let mut body = std::fs::OpenOptions::new()
            .append(true)
            .open(skill.join("SKILL.md"))
            .unwrap();
        let mut lines = vec![b'x'; 65_536];
        for index in (63..lines.len()).step_by(64) {
            lines[index] = b'\n';
        }
        for _ in 0..32 {
            body.write_all(&lines).unwrap();
        }
        body.write_all(b"past-the-old-file-bound\n").unwrap();
        drop(body);

        std::fs::write(skill.join("assets/checklist.md"), "procedure\n").expect("asset");
        let discovered =
            SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(skill_root))
                .discover();
        let snapshot = SkillSnapshot::from_discovery(discovered);
        let location = snapshot.catalog_entries()[0].location.clone();
        let frozen_catalog = rustx_transcript::context::code_mode::render_skill_catalog(
            snapshot.catalog_entries(),
            rustx_transcript::context::code_mode::SkillReadTool::Read,
        );
        assert_eq!(
            Path::new(&location),
            // Canonical, so this holds on platforms whose temporary root is
            // itself reached through a symlink.
            std::fs::canonicalize(skill.join("SKILL.md"))
                .expect("canonical SKILL.md")
                .as_path(),
            "the catalog publishes the canonical host path of SKILL.md"
        );

        let conversation_id = ConversationId::new("conv_ad60d32d-eec8-76ec-895d-640e87778462");
        let artifacts_root = directory.path().join("artifacts");
        let artifacts =
            ArtifactStore::new(conversation_id.clone(), &artifacts_root).expect("artifacts");
        let tool_output =
            ManagedToolOutput::new(conversation_id.clone(), artifacts_root.join("tool-output"))
                .expect("managed output");
        let progress = NoProgress;
        let environment = ToolEnvironment::new();
        let context = |call: &str, path: &str| {
            (
                ToolInvocation {
                    id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                        call_id: ToolCallId::new(call),
                    },
                    tool_id: ToolId::new("tool-read"),
                    tool_name: NAME.to_owned(),
                    mode: ToolInvocationMode::Foreground,
                    arguments: serde_json::json!({ "path": path }),
                },
                ToolExecutionContext {
                    conversation_recall: None,
                    stdout_capture: None,
                    workspace_changes: None,
                    model_invocation: None,
                    attempt_id: None,
                    goal: None,
                    schedule: None,
                    conversation_id: &conversation_id,
                    execution_id: None,
                    cancellation:
                        rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
                            rustx_transcript::runtime::cancellation::CancellationSignal::new(),
                            rustx_transcript::runtime::types::CancellationReason::UserRequested,
                        ),
                    workspace: &workspace,
                    progress: &progress,
                    artifacts: &artifacts,
                    tool_output: &tool_output,
                    environment: &environment,
                    questionnaire_requester: None,
                    mcp_app_resources: false,
                    registered_origin: None,
                    todos: None,
                    subagent: None,
                    native: None,
                    canonical_occurrence: None,
                    canonical_call_id: None,
                    directory: None,
                    code_mode: None,
                    programmatic_output: None,
                    bash_route: rustx_declarations::capabilities::selection::SourceExposure::Direct,
                    bound_mutation: None,
                    bound_agent: None,
                },
            )
        };

        let (invocation, execution) = context("read-skill-call", &location);
        let result = ReadTool.start(invocation, execution).completion.await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let Some(ToolResultContent::Text(text)) = result.content.first() else {
            panic!("Read returned unexpected content: {result:?}");
        };
        assert!(text.text.contains("assets/checklist.md"));

        assert!(text.text.contains("Use offset="));
        assert!(!text.text.contains("past-the-old-file-bound"));
        let (mut invocation, execution) = context("read-skill-continuation", &location);
        invocation.arguments["offset"] = serde_json::json!(32 * 1024 + 6);
        let continued = ReadTool.start(invocation, execution).completion.await;
        assert_eq!(continued.status, ToolExecutionStatus::Success);
        let Some(ToolResultContent::Text(continued)) = continued.content.first() else {
            panic!("continuation")
        };
        assert!(continued.text.contains("past-the-old-file-bound"));
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: release-guide\ndescription: Release guidance.\n---\nCurrent body.\n",
        )
        .expect("edit known SKILL.md body");
        let (invocation, execution) = context("read-skill-current", &location);
        let current = ReadTool.start(invocation, execution).completion.await;
        assert_eq!(current.status, ToolExecutionStatus::Success);
        let Some(ToolResultContent::Text(current_text)) = current.content.first() else {
            panic!("Read returned unexpected current content: {current:?}");
        };
        assert!(current_text.text.contains("Current body."));
        assert!(
            text.text.contains("assets/checklist.md"),
            "the earlier ToolResult value is not rewritten"
        );
        assert_eq!(
            rustx_transcript::context::code_mode::render_skill_catalog(
                snapshot.catalog_entries(),
                rustx_transcript::context::code_mode::SkillReadTool::Read
            ),
            frozen_catalog,
            "editing a known body cannot mutate the frozen catalog"
        );

        std::fs::remove_file(skill.join("SKILL.md")).expect("remove known SKILL.md");
        let (invocation, execution) = context("read-skill-removed", &location);
        let removed = ReadTool.start(invocation, execution).completion.await;
        assert!(matches!(removed.status, ToolExecutionStatus::Failed { .. }));

        let asset = skill.join("assets/checklist.md");
        let (invocation, execution) = context("read-skill-asset", &asset.to_string_lossy());
        let asset_result = ReadTool.start(invocation, execution).completion.await;
        assert_eq!(asset_result.status, ToolExecutionStatus::Success);
        let Some(ToolResultContent::Text(text)) = asset_result.content.first() else {
            panic!("Read returned unexpected content: {asset_result:?}");
        };
        assert!(text.text.contains("procedure"));
        // A symlink inside the workspace is still refused: the confined
        // read opens sources no-follow at the leaf, so link indirection —
        // even to an in-root target — is an honest denial, never a
        // Server-local dereference.
        let shared = directory.path().join("shared-reference.md");
        std::fs::write(&shared, "shared reference").unwrap();
        let linked = skill.join("reference.md");
        std::os::unix::fs::symlink(shared, &linked).unwrap();
        let (invocation, execution) =
            context("read-skill-reference-link", &linked.to_string_lossy());
        let linked = ReadTool.start(invocation, execution).completion.await;
        let rustx_transcript::tools::types::ToolExecutionStatus::Failed { error } = &linked.status
        else {
            panic!("a leaf symlink must be refused: {linked:?}");
        };
        assert!(
            !error.contains("shared reference"),
            "no linked body may leak: {error}"
        );

        let (invocation, execution) = context(
            "read-skill-missing",
            ".agents/skills/release-guide/SKILL.md",
        );
        let missing_result = ReadTool.start(invocation, execution).completion.await;
        assert!(matches!(
            missing_result.status,
            ToolExecutionStatus::Failed { .. }
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_skill_locations_are_denied() {
        let reader = TestRead::new();
        let skill_root = reader.workspace.root().join(".agents/skills");
        let skill = skill_root.join("linked-guide");
        std::fs::create_dir_all(&skill).unwrap();

        let external = tempfile::tempdir().unwrap();
        let instructions = external.path().join("guide.md");
        let reference = external.path().join("reference.md");
        std::fs::write(
            &instructions,
            "---\nname: linked-guide\ndescription: Guide\n---\nRead references.md\n",
        )
        .unwrap();
        std::fs::write(&reference, "Linked resource.\n").unwrap();
        std::os::unix::fs::symlink(instructions, skill.join("SKILL.md")).unwrap();
        std::os::unix::fs::symlink(reference, skill.join("references.md")).unwrap();

        let outcome = SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(skill_root))
            .discover();
        assert_eq!(
            outcome.diagnostics,
            [] as [crate::skills::SkillDiagnostic; 0]
        );
        let location = outcome.packages[0].location();
        let result = reader
            .read("read-linked-skill", serde_json::json!({ "path": location }))
            .await;
        let error = failure_of(result);
        assert!(
            !error.contains("Read references.md"),
            "the escaping instruction body must not leak: {error}"
        );
        let reference = Path::new(location).with_file_name("references.md");
        let result = reader
            .read(
                "read-linked-resource",
                serde_json::json!({ "path": reference }),
            )
            .await;
        let error = failure_of(result);
        assert!(
            !error.contains("Linked resource."),
            "the escaping resource body must not leak: {error}"
        );
    }

    const FIXTURE_ROOT: &str = "tests/fixtures/read/documents";

    struct TestRead {
        _directory: tempfile::TempDir,
        execution: crate::session_execution_support::ExecutionFixture,
        workspace: Workspace,
        conversation_id: ConversationId,
        artifacts: ArtifactStore,
        tool_output: ManagedToolOutput,
        environment: ToolEnvironment,
        progress: NoProgress,
    }

    impl TestRead {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("temporary root");
            let execution =
                crate::session_execution_support::ExecutionFixture::new(directory.path());
            let mut workspace = Workspace::new(directory.path()).expect("workspace");
            workspace.bind_execution_scope(Some(execution.scope.clone()));
            let conversation_id = ConversationId::new("conv_82600fb2-6716-7582-89ab-f9b94f09c78f");
            let artifacts =
                ArtifactStore::new(conversation_id.clone(), directory.path().join("artifacts"))
                    .expect("artifacts");
            let tool_output = ManagedToolOutput::new(
                conversation_id.clone(),
                directory.path().join("tool-output"),
            )
            .expect("managed output");
            Self {
                _directory: directory,
                execution,
                workspace,
                conversation_id,
                artifacts,
                tool_output,
                environment: ToolEnvironment::new(),
                progress: NoProgress,
            }
        }

        async fn read(&self, call: &str, arguments: serde_json::Value) -> ToolExecutionResult {
            let signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
            self.execute_with_signal(call, arguments, &signal).await
        }

        /// Builds the executor future with a caller-controlled cancellation
        /// signal, for tests that must observe intermediate states.
        fn execute_with_signal<'a>(
            &'a self,
            call: &str,
            arguments: serde_json::Value,
            signal: &'a rustx_transcript::runtime::cancellation::CancellationSignal,
        ) -> futures_util::future::BoxFuture<'a, ToolExecutionResult> {
            let invocation = ToolInvocation {
                id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new(call),
                },
                tool_id: ToolId::new(super::TOOL_ID),
                tool_name: super::NAME.to_owned(),
                mode: ToolInvocationMode::Foreground,
                arguments,
            };
            let context = ToolExecutionContext {
                conversation_recall: None,
                stdout_capture: None,
                workspace_changes: None,
                model_invocation: None,
                attempt_id: None,
                goal: None,
                schedule: None,
                conversation_id: &self.conversation_id,
                execution_id: None,
                cancellation:
                    rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
                        signal.clone(),
                        rustx_transcript::runtime::types::CancellationReason::UserRequested,
                    ),
                workspace: &self.workspace,
                progress: &self.progress,
                artifacts: &self.artifacts,
                tool_output: &self.tool_output,
                environment: &self.environment,
                questionnaire_requester: None,
                mcp_app_resources: false,
                registered_origin: None,
                todos: None,
                subagent: None,
                native: None,
                canonical_occurrence: None,
                canonical_call_id: None,
                directory: None,
                code_mode: None,
                programmatic_output: None,
                bash_route: rustx_declarations::capabilities::selection::SourceExposure::Direct,
                bound_mutation: None,
                bound_agent: None,
            };
            ReadTool.start(invocation, context).completion
        }

        fn write(&self, name: &str, bytes: &[u8]) -> String {
            let path = self.workspace.root().join(name);
            std::fs::write(&path, bytes).expect("fixture bytes");
            path.to_str().expect("workspace path is UTF-8").to_owned()
        }

        fn copy_fixture(&self, relative: &str) -> String {
            let bytes = std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(FIXTURE_ROOT)
                    .join(relative),
            )
            .unwrap_or_else(|error| panic!("committed fixture {relative}: {error}"));
            let target = self.workspace.root().join("documents").join(relative);
            std::fs::create_dir_all(target.parent().expect("fixture parent"))
                .expect("fixture directory");
            std::fs::write(&target, bytes).expect("fixture copy");
            target.to_str().expect("workspace path is UTF-8").to_owned()
        }
    }

    #[test]
    fn only_path_and_logical_line_selection_are_public() {
        use serde_json::json;

        let schema = super::definition(ToolInvocationPolicy::default()).input_schema;
        assert_eq!(schema["required"], json!(["path"]));
        assert_eq!(schema["additionalProperties"], false);
        let properties = schema["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 3);
        for field in ["path", "offset", "limit"] {
            assert!(properties.contains_key(field));
        }
        for args in [
            json!({}),
            json!({"path":""}),
            json!({"path":"   "}),
            json!({"path":"text", "limit":0}),
            json!({"artifact_id":"id"}),
            json!({"path":"text", "artifact_id":"id"}),
            json!({"path":"text", "artifact_version":"v"}),
            json!({"path":"text", "byte_offset":0}),
        ] {
            assert!(super::ReadInput::parse(&args).is_err(), "{args}");
        }
    }

    #[tokio::test]
    async fn delegation_read_follows_the_sealed_cursor_across_one_long_line() {
        use crate::tools::text_input::delegation_path;
        use std::io::Write as _;
        let fixture = TestRead::new();
        let store = &fixture.artifacts;
        let id = store.create_artifact().unwrap();
        let mut writer = store.open_writer(&id).unwrap();
        let body = format!("a{}尾", "🦀".repeat(17000));
        writer.write_all(body.as_bytes()).unwrap();
        writer.finish().unwrap();
        let reader =
            ArtifactStore::open_owned_reader(store.root(), store.conversation_id(), &id).unwrap();
        let path = delegation_path(&id, &reader.version(), 0);
        let first = fixture
            .read("start", serde_json::json!({"path":path}))
            .await;
        let (prefix, next) = text_of(&first)
            .rsplit_once("\n[Continue with read path ")
            .unwrap();
        let last = fixture
            .read(
                "finish",
                serde_json::json!({"path":next.strip_suffix(']').unwrap()}),
            )
            .await;
        assert_eq!(body.strip_prefix(prefix).unwrap(), text_of(&last));
        let stale = delegation_path(&id, &"0".repeat(64), 0);
        let failed = fixture
            .read("stale", serde_json::json!({"path":stale}))
            .await;
        assert!(matches!(
            failed.status,
            rustx_transcript::tools::types::ToolExecutionStatus::Failed { .. }
        ));
    }

    #[tokio::test]
    async fn oversized_line_has_quoted_bash_guidance_and_never_invents_a_cursor() {
        let reader = TestRead::new();
        let name = "-a 'quoted' file.txt";
        let large = "x".repeat(rustx_execution_protocol::MAX_TEXT_BYTES - 1);
        let data = format!("first\n{large}🦀tail\nlast");
        reader.write(name, data.as_bytes());
        let notice = reader
            .read("notice", serde_json::json!({"path":name,"offset":2}))
            .await;
        let text = text_of(&notice);
        assert!(text.contains("Line 2"));
        assert!(text.contains("cannot split a single line"));
        assert!(text.contains(r"sed -n '2p;2q' < '-a '\''quoted'\'' file.txt' | head -c 51200"));
        assert!(!text.contains("offset="));
        assert!(!text.contains("🦀"));
        assert_eq!(
            notice.truncation.unwrap().original_bytes,
            Some(data.len() as u64)
        );
        let selected = reader
            .read(
                "last",
                serde_json::json!({"path":name,"offset":3,"limit":1}),
            )
            .await;
        assert_eq!(text_of(&selected), "last");
        let beyond = reader
            .read("past-end", serde_json::json!({"path":name,"offset":4}))
            .await;
        assert_eq!(
            failure_of(beyond),
            "Offset 4 is beyond end of file (3 lines total)"
        );
        reader.execution.settle().await;
    }

    #[tokio::test]
    async fn saved_output_keeps_logical_lines_without_exposing_byte_cursors() {
        let reader = TestRead::new();
        let scope = reader.workspace.execution_scope().unwrap().clone();
        let signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
        let cancellation = rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
            signal,
            rustx_transcript::runtime::types::CancellationReason::UserRequested,
        );
        let boundary = rustx_execution_protocol::MAX_TEXT_BYTES - 1;
        let prefix = "x".repeat(boundary);
        let data = format!("{prefix}🦀tail\n");
        let mut import = crate::tools::managed_import::Import::new(
            scope,
            reader.conversation_id.clone(),
            cancellation,
        );
        import.push(&data);
        let path = import.publish().await.expect("published Client output");
        let initial = reader
            .read("saved-lines", serde_json::json!({"path": path}))
            .await;
        assert_eq!(initial.status, ToolExecutionStatus::Success);
        let text = text_of(&initial);
        assert!(text.contains("cannot split a single line"));
        assert!(!text.contains("offset="));
        assert!(!text.contains("artifact"));
        assert_eq!(
            initial.truncation.unwrap().original_bytes,
            Some(data.len() as u64)
        );
        let last = reader
            .read("saved-last", serde_json::json!({"path":path,"offset":2}))
            .await;
        assert_eq!(text_of(&last), "");
        reader.execution.settle().await;
    }

    fn text_of(result: &ToolExecutionResult) -> &str {
        let Some(ToolResultContent::Text(text)) = result.content.first() else {
            panic!("Read returned unexpected content: {result:?}");
        };
        &text.text
    }

    fn failure_of(result: ToolExecutionResult) -> String {
        match result.status {
            ToolExecutionStatus::Failed { error } => error,
            other => panic!("expected a failed result, got {other:?}"),
        }
    }

    #[test]
    fn committed_fixture_corpus_matches_the_in_repo_generator() {
        for (name, bytes) in testdata::corpus() {
            let committed = std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(FIXTURE_ROOT)
                    .join(name),
            )
            .unwrap_or_else(|error| panic!("committed fixture {name} is missing: {error}"));
            assert_eq!(
                committed, bytes,
                "fixture {name} diverged from the generator"
            );
        }
    }

    #[tokio::test]
    async fn whitelisted_documents_project_deterministic_markdown() {
        let expected_fragments: &[(&str, &[&str])] = &[
            (
                "pdf/small-text.pdf",
                &["The rustX document projection. Hello from a text-layer PDF."],
            ),
            (
                "docx/small.docx",
                &[
                    "## Quarterly Report",
                    "Revenue grew in every region this quarter.",
                    "- North America led growth",
                    "| Region | Revenue |",
                    "| North | 120 |",
                ],
            ),
            (
                "xlsx/small.xlsx",
                &[
                    "## Summary",
                    "| Total revenue | 215 |",
                    "## Data",
                    "| Region | Q1 |",
                    "| North | 120 |",
                ],
            ),
            (
                "pptx/small.pptx",
                &[
                    "## Project Kickoff",
                    "Milestone one lands in March",
                    "## Budget Review",
                    "Infrastructure stays flat",
                ],
            ),
        ];
        let read = TestRead::new();
        for (fixture, fragments) in expected_fragments {
            let path = read.copy_fixture(fixture);
            let first = read
                .read("first", serde_json::json!({ "path": path }))
                .await;
            assert_eq!(first.status, ToolExecutionStatus::Success, "{fixture}");
            assert!(matches!(
                first.content.as_slice(),
                [ToolResultContent::Text(_)]
            ));
            let text = text_of(&first).to_owned();
            let fragments: &[&str] = fragments;
            for fragment in fragments {
                assert!(
                    text.contains(fragment),
                    "{fixture}: missing `{fragment}` in:\n{text}"
                );
            }
            let second = read
                .read("second", serde_json::json!({ "path": path }))
                .await;
            assert_eq!(
                text_of(&second),
                text,
                "{fixture} must project deterministically"
            );
        }
    }

    #[tokio::test]
    async fn multipage_pdf_preserves_a_useful_page_boundary() {
        let read = TestRead::new();
        let result = read
            .read(
                "multi",
                serde_json::json!({ "path": read.copy_fixture("pdf/multi-page-text.pdf") }),
            )
            .await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let text = text_of(&result);
        let one = text
            .find("Page one heading. First page body text.")
            .expect("page one text");
        let two = text
            .find("Page two heading. Second page body text.")
            .expect("page two text");
        assert!(one < two, "page one must precede page two");
        assert!(text.contains("body text.\n\nPage two heading."));
    }

    #[tokio::test]
    async fn table_heavy_pdf_projects_a_useful_table() {
        let read = TestRead::new();
        let result = read
            .read(
                "table",
                serde_json::json!({ "path": read.copy_fixture("pdf/table-heavy.pdf") }),
            )
            .await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let text = text_of(&result);
        for fragment in [
            "| Item | Price |",
            "| --- | --- |",
            "| Widget | 9.99 |",
            "| Gadget | 24.50 |",
        ] {
            assert!(text.contains(fragment), "missing `{fragment}` in:\n{text}");
        }
    }

    #[tokio::test]
    async fn scanned_pdf_fails_explicitly_without_ocr() {
        let read = TestRead::new();
        let result = read
            .read(
                "scan",
                serde_json::json!({ "path": read.copy_fixture("pdf/scanned-no-text.pdf") }),
            )
            .await;
        let error = failure_of(result);
        assert!(
            error.contains("no extractable text layer"),
            "unexpected failure: {error}"
        );
        assert!(
            error.contains("never performs OCR"),
            "unexpected failure: {error}"
        );
    }

    #[tokio::test]
    async fn offset_and_limit_address_projected_markdown_lines() {
        let read = TestRead::new();
        let path = read.copy_fixture("xlsx/small.xlsx");
        let page = read
            .read(
                "page",
                serde_json::json!({ "path": path, "offset": 3, "limit": 2 }),
            )
            .await;
        assert_eq!(page.status, ToolExecutionStatus::Success);
        assert_eq!(
            text_of(&page),
            "| Metric | Value |\n| --- | --- |\n\n[8 more lines in file. Use offset=5 to continue.]"
        );
        let zero = read
            .read(
                "zero",
                serde_json::json!({ "path": path, "offset": 0, "limit": 1 }),
            )
            .await;
        assert_eq!(
            text_of(&zero),
            "## Summary\n\n[11 more lines in file. Use offset=2 to continue.]"
        );
        let beyond = read
            .read("beyond", serde_json::json!({ "path": path, "offset": 13 }))
            .await;
        assert_eq!(
            failure_of(beyond),
            "Offset 13 is beyond end of file (12 lines total)"
        );
    }

    #[tokio::test]
    async fn document_projection_honors_the_2000_line_bound() {
        let read = TestRead::new();
        let path = read.write("rows.xlsx", &testdata::xlsx_with_rows(2100));
        let head = read.read("head", serde_json::json!({ "path": path })).await;
        assert_eq!(head.status, ToolExecutionStatus::Success);
        let text = text_of(&head);
        assert_eq!(
            text.lines().count(),
            2002,
            "2000 lines plus the two-line diagnostic"
        );
        assert!(text.contains("[Showing lines 1-2000 of 2104. Use offset=2001 to continue.]"));
        let state = head.truncation.expect("truncation metadata");
        assert!(state.truncated);

        let tail = read
            .read("tail", serde_json::json!({ "path": path, "offset": 2001 }))
            .await;
        assert_eq!(tail.status, ToolExecutionStatus::Success);
        assert!(
            text_of(&tail).starts_with("| row-001997 | x |"),
            "line 2001 skips the 4 sheet-header lines: {}",
            text_of(&tail)
        );
        assert!(text_of(&tail).ends_with("| row-002100 | x |"));
    }

    #[tokio::test]
    async fn document_projection_honors_the_50kb_byte_bound_and_honest_original_bytes() {
        let read = TestRead::new();
        let path = read.write("notes.docx", &testdata::docx_with_paragraphs(900));
        let result = read
            .read("bound", serde_json::json!({ "path": path }))
            .await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let text = text_of(&result);
        assert!(
            text.contains("(50KB limit). Use offset="),
            "unexpected: {text}"
        );
        let state = result.truncation.expect("truncation metadata");
        assert!(state.truncated);
        let notes_path = read.workspace.root().join("notes.docx");
        let projected = tokio::task::spawn_blocking(move || {
            rustx_document_reader::decode(
                std::fs::read(&notes_path).expect("fixture bytes"),
                rustx_document_reader::DocumentFormat::Docx,
            )
        })
        .await
        .expect("decode task")
        .expect("full projection");
        assert_eq!(state.original_bytes, Some(projected.len() as u64));
        let stored_bytes = std::fs::metadata(read.workspace.root().join("notes.docx"))
            .expect("fixture")
            .len();
        assert_ne!(state.original_bytes, Some(stored_bytes));
    }

    /// A malformed whitelisted document fails explicitly in exactly the
    /// decoder its extension selects — never as UTF-8 text (these bytes are
    /// valid UTF-8, so a text fallback would "succeed") and never through
    /// another decoder.
    #[tokio::test]
    async fn malformed_whitelisted_documents_fail_explicitly() {
        let read = TestRead::new();
        let cases: &[(&str, &[u8], &str)] = &[
            ("broken.pdf", b"this is not a pdf at all", "as PDF"),
            ("broken.docx", b"this is not a zip at all", "as DOCX"),
            ("broken.xlsx", b"neither is this", "as XLSX"),
            ("broken.pptx", b"nor this", "as PPTX"),
        ];
        for (name, bytes, label) in cases {
            let path = read.write(name, bytes);
            let result = read.read(name, serde_json::json!({ "path": path })).await;
            let error = failure_of(result);
            assert!(
                error.contains(&format!("cannot decode {path} {label}")),
                "{name}: unexpected failure: {error}"
            );
        }
    }

    #[tokio::test]
    async fn mislabeled_documents_are_never_reinterpreted() {
        let read = TestRead::new();
        let pdf_bytes = testdata::pdf(&[&["definitely a pdf"]]);
        let path = read.write("mislabeled.docx", &pdf_bytes);
        let result = read
            .read("mislabeled", serde_json::json!({ "path": path }))
            .await;
        let error = failure_of(result);
        assert!(
            error.contains("cannot decode") && error.contains("as DOCX"),
            "unexpected failure: {error}"
        );
    }

    #[tokio::test]
    async fn unsupported_binary_formats_stay_unsupported() {
        let read = TestRead::new();
        let ole2: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0x00, 0x01];
        let path = read.write("legacy.doc", ole2);
        let result = read
            .read("legacy", serde_json::json!({ "path": path }))
            .await;
        let error = failure_of(result);
        assert!(
            error.contains("is not a UTF-8 text file"),
            "unexpected failure: {error}"
        );
    }

    /// Text and document reads can use absolute Client paths outside the
    /// workspace, while a symlink remains forbidden during traversal.
    #[cfg(unix)]
    #[tokio::test]
    async fn reads_absolute_client_paths_outside_the_workspace() {
        let read = TestRead::new();
        let external = tempfile::tempdir().expect("external directory");
        let external_path = external.path().canonicalize().unwrap();
        let document_path = external_path.join("briefing.docx");
        std::fs::write(&document_path, testdata::docx()).expect("document fixture");
        let text_path = external_path.join("notes.txt");
        std::fs::write(&text_path, "ordinary text\n").expect("text fixture");
        let escape_link = read.workspace.root().join("escape.txt");
        std::os::unix::fs::symlink(&text_path, &escape_link).expect("escape symlink");

        let document = read
            .read(
                "outside-document",
                serde_json::json!({ "path": document_path }),
            )
            .await;
        assert_eq!(document.status, ToolExecutionStatus::Success);
        assert!(text_of(&document).contains("Quarterly Report"));
        let text = read
            .read("outside-text", serde_json::json!({ "path": text_path }))
            .await;
        assert_eq!(text.status, ToolExecutionStatus::Success);
        assert!(text_of(&text).contains("ordinary text"));
        let linked = read
            .read("outside-link", serde_json::json!({ "path": escape_link }))
            .await;
        assert!(!failure_of(linked).contains("ordinary text"));
    }

    #[tokio::test]
    async fn oversized_document_sources_fail_before_decoding() {
        let read = TestRead::new();
        let bound = rustx_transcript::tools::limits::MAX_DOCUMENT_SOURCE_BYTES;
        let path = read.write("huge.pdf", &vec![0u8; bound + 1]);
        let result = read.read("huge", serde_json::json!({ "path": path })).await;
        let error = failure_of(result);
        assert!(
            error.contains(&format!("document reads are bounded to {bound} bytes")),
            "unexpected failure: {error}"
        );
    }

    /// Top-level OOXML member accounting: two otherwise equivalent valid
    /// packages from the same generator differ only in member count, and
    /// only the one above the decoder's 10_000-member package bound fails —
    /// with the decoder's own security-limit classification, not an
    /// unrelated malformed-package error. (The configured
    /// `max_files_in_archive` guards xberg's standalone archive extractor,
    /// which rustX never routes to; the OOXML decoders enforce their own
    /// internal package bound.)
    #[tokio::test]
    async fn archive_member_accounting_rejects_packages_over_the_decoder_bound() {
        let read = TestRead::new();

        let under = read.write(
            "under-members.docx",
            &testdata::docx_with_member_count(testdata::DOCX_BASE_MEMBERS),
        );
        let under_result = read
            .read("under", serde_json::json!({ "path": under }))
            .await;
        assert_eq!(under_result.status, ToolExecutionStatus::Success);
        assert!(text_of(&under_result).contains("member accounting control"));

        let over = read.write(
            "over-members.docx",
            &testdata::docx_with_member_count(10_001),
        );
        let over_result = read.read("over", serde_json::json!({ "path": over })).await;
        let error = failure_of(over_result);
        assert!(
            error.contains("cannot decode") && error.contains("as DOCX"),
            "the member bound must surface as a decode refusal: {error}"
        );
        assert!(
            !error.contains("exceeds limit"),
            "parser detail must not cross the Agent boundary: {error}"
        );
        let retry = read
            .read("retry", serde_json::json!({ "path": under }))
            .await;
        assert_eq!(retry.status, ToolExecutionStatus::Success);
        assert_eq!(text_of(&retry), text_of(&under_result));
    }

    #[tokio::test]
    async fn embedded_objects_never_reach_the_projection() {
        let read = TestRead::new();
        let embedded_pdf = testdata::pdf(&[&["SECRET EMBEDDED PAYLOAD must stay buried"]]);
        let path = read.write(
            "embedded.docx",
            &testdata::docx_with_embedded_object(
                "<w:p><w:r><w:t>Embedded boundary control</w:t></w:r></w:p>",
                "payload.pdf",
                &embedded_pdf,
            ),
        );
        let result = read
            .read("embedded", serde_json::json!({ "path": path }))
            .await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let text = text_of(&result);
        assert!(text.contains("Embedded boundary control"));
        assert!(
            !text.contains("SECRET EMBEDDED PAYLOAD"),
            "embedded object content leaked into the projection: {text}"
        );
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn a_cancelled_read_is_never_dispatched() {
        let read = TestRead::new();
        let path = read.write("pre-cancelled.docx", &testdata::docx());
        let _session = document::read_hooks::lock_session();
        let hook = document::read_hooks::install_sent(std::path::Path::new(&path));

        let signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
        signal.cancel();
        let result = read
            .execute_with_signal("doc", serde_json::json!({ "path": path }), &signal)
            .await;

        assert_eq!(
            result.status,
            ToolExecutionStatus::Cancelled {
                reason: rustx_transcript::runtime::types::CancellationReason::UserRequested,
                phase: rustx_transcript::tools::types::ToolCancellationPhase::BeforeStart,
            }
        );
        assert_eq!(hook.starts(), 0, "a cancelled read writes no request frame");
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn a_cancelled_admission_writes_no_request_frame() {
        let read = TestRead::new();
        let path = read.write("gate-cancelled.docx", &testdata::docx());
        let _session = document::read_hooks::lock_session();
        let mut hook = document::read_hooks::install_gated(std::path::Path::new(&path));
        let signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
        let mut read_future =
            read.execute_with_signal("doc", serde_json::json!({ "path": path }), &signal);

        let probed =
            std::future::poll_fn(|cx| std::task::Poll::Ready(read_future.as_mut().poll(cx))).await;
        assert!(probed.is_pending(), "read must not settle immediately");
        hook.wait_started().await;

        signal.cancel();
        hook.release();

        let result = read_future.await;
        assert_eq!(
            result.status,
            ToolExecutionStatus::Cancelled {
                reason: rustx_transcript::runtime::types::CancellationReason::UserRequested,
                phase: rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
            }
        );
        assert_eq!(hook.starts(), 1, "the admission cut was reached");
        assert_eq!(
            hook.replies(),
            0,
            "a refused admission writes no request frame, so no reply exists"
        );
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn document_read_settles_cancelled_after_dispatch_started() {
        let read = TestRead::new();
        let path = read.write("gated.docx", &testdata::docx());
        let _session = document::read_hooks::lock_session();
        let mut hook = document::read_hooks::install_sent_gated(std::path::Path::new(&path));

        let signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
        let mut read_future =
            read.execute_with_signal("doc", serde_json::json!({ "path": path }), &signal);

        let probed =
            std::future::poll_fn(|cx| std::task::Poll::Ready(read_future.as_mut().poll(cx))).await;
        assert!(probed.is_pending(), "read must not settle immediately");

        hook.wait_started().await;

        let probed =
            std::future::poll_fn(|cx| std::task::Poll::Ready(read_future.as_mut().poll(cx))).await;
        assert!(
            probed.is_pending(),
            "a gated exchange must not settle: {probed:?}"
        );

        signal.cancel();

        let probed =
            std::future::poll_fn(|cx| std::task::Poll::Ready(read_future.as_mut().poll(cx))).await;
        assert!(
            probed.is_pending(),
            "Read must not settle while the admitted blocking exchange is still physically running: {probed:?}"
        );

        assert!(!hook.replied());

        hook.release();
        hook.wait_replied().await;

        let result = read_future.await;
        assert_eq!(
            result.status,
            ToolExecutionStatus::Cancelled {
                reason: rustx_transcript::runtime::types::CancellationReason::UserRequested,
                phase: rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
            }
        );

        assert_eq!(hook.starts(), 1);
        assert_eq!(hook.replies(), 1);
    }
}

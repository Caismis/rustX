use super::registration::{NativeToolRegistration, native_definition};
use super::support::{cancelled_result, failed_result, interpret_file_path, success_json};
use rustx_transcript::tools::session_files::{DeliverySnapshot, SessionFileReference};
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolInvocation, ToolInvocationPolicy,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::sync::Arc;
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor},
    rustx_host::tools::ToolExecutionHandle,
};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Ordered list of existing regular files. First normalized duplicate wins.
    #[schemars(length(min = 1))]
    files: Vec<Entry>,
}
#[derive(Deserialize, serde::Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Entry {
    /// Existing regular file on the Client, absolute or relative to the execution cwd.
    #[schemars(length(min = 1, max = 4096))]
    path: String,
    /// Optional brief human-facing description; preserved verbatim.
    #[schemars(length(max = 512))]
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}
pub(super) fn definition() -> ToolDefinition {
    native_definition::<Input>(
        "tool-present",
        "present",
        "Deliver snapshots of regular Client files for download. No symlink components. Large files may lack a preview.",
        ToolInvocationPolicy::new(ToolExecutionPolicy::ForegroundOnly),
        super::registration::output_schema::<Input>(),
    )
}
pub(super) fn registration() -> NativeToolRegistration {
    NativeToolRegistration::new(definition(), Arc::new(Present::default()))
}
#[derive(Default)]
struct Present {
    #[cfg(test)]
    before_success: Option<Arc<DeclarationGate>>,
}
#[cfg(test)]
struct DeclarationGate {
    arrived: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}
impl ToolExecutor for Present {
    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let input: Input = match super::input::decode("present", &invocation.arguments) {
                    Ok(input) => input,
                    Err(error) => return failed_result(error),
                };
                if input.files.is_empty() {
                    return failed_result("present requires at least one file");
                }
                if context.cancellation.is_cancelled() {
                    return cancelled_result(context.cancellation.reason());
                }
                let prepared = prepare(input, &invocation.id, &context).await;
                #[cfg(test)]
                if let Some(gate) = self.before_success.clone() {
                    tokio::task::spawn_blocking(move || {
                        gate.arrived
                            .lock()
                            .unwrap()
                            .take()
                            .unwrap()
                            .send(())
                            .unwrap();
                        gate.release.lock().unwrap().recv().unwrap();
                    })
                    .await
                    .unwrap();
                }
                if context.cancellation.is_cancelled() {
                    return cancelled_result(context.cancellation.reason());
                }
                let (value, files) = match prepared {
                    Ok(prepared) => prepared,
                    Err(error) => return failed_result(error),
                };
                if let Some(output) = context.programmatic_output {
                    output.publish(
                        None,
                        rustx_transcript::tools::invocation::ProgrammaticResultContent::Complete {
                            structured_content: Some(value.clone()),
                            content: Vec::new(),
                        },
                    );
                }
                let mut result = success_json(value);
                result.deliveries = files;
                result
            }),
            cancellation,
        )
    }
}

async fn prepare(
    input: Input,
    invocation: &rustx_transcript::tools::types::ToolInvocationId,
    context: &ToolExecutionContext<'_>,
) -> Result<(serde_json::Value, Vec<SessionFileReference>), String> {
    if context.artifacts.conversation_id() != context.conversation_id {
        return Err("present requires the owning Conversation's artifact store".into());
    }
    if let rustx_transcript::tools::types::ToolInvocationId::Workflow { node, .. } = invocation
        && &node.block.run.conversation_id != context.conversation_id
    {
        return Err("present requires the Workflow's owning Conversation".into());
    }
    let root = context.workspace.root();
    let mut seen = BTreeSet::new();
    let mut sources = Vec::new();
    for entry in input.files {
        if entry.path.trim().is_empty() || entry.path.len() > 4096 || entry.path.contains('\0') {
            return Err("present requires a nonempty file path of at most 4096 bytes".into());
        }
        if entry
            .description
            .as_ref()
            .is_some_and(|v| v.chars().count() > 512)
        {
            return Err("present description exceeds 512 characters".into());
        }
        let path = interpret_file_path(root, &entry.path)?;
        if path == root || path.file_name().is_none() {
            return Err(format!(
                "Cannot present {}: expected a regular file",
                entry.path
            ));
        }
        if seen.insert(path.clone()) {
            sources.push((path, entry.description));
        }
    }
    let execution = context
        .workspace
        .execution_scope()
        .ok_or("present requires an admitted Execution Client")?
        .pin()
        .map_err(|error| error.to_string())?;
    let endpoint = execution.endpoint().map_err(|error| error.to_string())?;
    if endpoint.workspace() != root {
        return Err("present requires the bound Execution Client working directory".into());
    }
    let scope = endpoint
        .delivery_scope(context.artifacts, &context.cancellation)
        .await
        .map_err(|error| error.to_string())?;
    let artifacts = context.artifacts.clone();
    let snapshots = tokio::task::spawn_blocking(move || artifacts.delivery_store())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    let mut files = Vec::with_capacity(sources.len());
    let mut business = Vec::with_capacity(sources.len());
    for (source, description) in sources {
        let artifact_id = execution
            .snapshot_delivery(&source, &snapshots, &context.cancellation)
            .await
            .map_err(|error| format!("Cannot present {}: {error}", source.display()))?;
        let name = source
            .file_name()
            .expect("validated leaf")
            .to_string_lossy()
            .into_owned();
        let path = source
            .strip_prefix(root)
            .unwrap_or(&source)
            .to_string_lossy()
            .into_owned();
        business.push(Entry {
            path: source.to_string_lossy().into_owned(),
            description: description.clone(),
        });
        files.push(SessionFileReference {
            scope: scope.clone(),
            snapshot: Some(Box::new(DeliverySnapshot {
                artifact_id,
                invocation: invocation.clone(),
            })),
            path,
            mime_type: rustx_transcript::tools::session_files::mime_type(&name).into(),
            name,
            description,
        });
    }
    Ok((serde_json::json!({"files": business}), files))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripted_suites::common;
    use rustx_transcript::tools::types::{ToolCall, ToolExecutionStatus};
    async fn run(
        fixture: &common::NativeFixture,
        arguments: serde_json::Value,
        cancelled: bool,
    ) -> rustx_transcript::tools::types::ToolExecutionResult {
        let call = ToolCall {
            id: crate::runtime::identity::ToolCallId::new("declaration"),
            tool_id: definition().id,
            name: "present".into(),
            arguments,
            arguments_error: None,
        };
        let crate::tools::executor::PreflightOutcome::Ready(prepared) =
            fixture.registry.preflight(&call).unwrap()
        else {
            panic!("foreground")
        };
        let signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
        if cancelled {
            signal.cancel();
        }
        let progress = common::NoopProgress;
        let context = ToolExecutionContext::new(
            fixture.runtime.conversation_id(),
            None,
            rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
                signal,
                rustx_transcript::runtime::types::CancellationReason::UserRequested,
            ),
            fixture.runtime.workspace(),
            &progress,
            fixture.runtime.artifacts(),
            fixture.runtime.tool_output(),
            fixture.runtime.environment(),
        );
        Present::default()
            .start(prepared.invocation, context)
            .completion
            .await
    }
    #[tokio::test]
    async fn order_first_duplicate_description_and_repeated_declarations() {
        let fixture = common::native_fixture_with_execution(Vec::new());
        std::fs::write(
            fixture.runtime.workspace().root().join("报告 file.md"),
            "# Report",
        )
        .unwrap();
        std::fs::write(
            fixture.runtime.workspace().root().join("second.txt"),
            "second",
        )
        .unwrap();
        let arguments = serde_json::json!({"files":[{"path":"second.txt","description":"first"},{"path":"./second.txt","description":"ignored"},{"path":"报告 file.md"}]});
        for _ in 0..2 {
            let result = run(&fixture, arguments.clone(), false).await;
            assert_eq!(result.status, ToolExecutionStatus::Success);
            assert_eq!(
                result
                    .deliveries
                    .iter()
                    .map(|v| v.path.as_str())
                    .collect::<Vec<_>>(),
                ["second.txt", "报告 file.md"]
            );
            assert_eq!(result.deliveries[0].description.as_deref(), Some("first"));
            let root = fixture.runtime.workspace().root();
            assert_eq!(
                result.content,
                [rustx_transcript::tools::types::ToolResultContent::Json {
                    value: serde_json::json!({"files":[
                        {"path":root.join("second.txt"), "description":"first"},
                        {"path":root.join("报告 file.md")}
                    ]})
                }]
            );
            assert_eq!(
                result.artifacts,
                [] as [rustx_transcript::message::content::FileReference; 0]
            );
            assert!(
                result
                    .deliveries
                    .iter()
                    .all(|v| &v.scope.conversation_id == fixture.runtime.conversation_id())
            );
        }
    }
    #[tokio::test]
    async fn snapshots_more_than_eight_files_and_an_external_binary() {
        let fixture = common::native_fixture_with_execution(Vec::new());
        let external = tempfile::tempdir().unwrap();
        let binary = external.path().canonicalize().unwrap().join("output.bin");
        let bytes = vec![0xff; rustx_transcript::tools::session_files::SESSION_FILE_MAX_BYTES + 1];
        std::fs::write(&binary, &bytes).unwrap();
        let mut files = vec![serde_json::json!({"path": binary})];
        for index in 0..8 {
            let name = format!("{index}.txt");
            std::fs::write(fixture.runtime.workspace().root().join(&name), []).unwrap();
            files.push(serde_json::json!({"path": name}));
        }
        let result = run(&fixture, serde_json::json!({"files": files}), false).await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(result.deliveries.len(), 9);
        std::fs::remove_file(&binary).unwrap();
        let snapshot = result.deliveries[0].snapshot.as_ref().unwrap();
        assert!(
            matches!(&snapshot.invocation, rustx_transcript::tools::types::ToolInvocationId::Agent {call_id} if call_id.as_str() == "declaration")
        );
        let mut delivered = Vec::new();
        crate::tools::ArtifactStore::open_owned_reader(
            &crate::tools::ArtifactStore::delivery_root(fixture.runtime.artifacts().root()),
            fixture.runtime.conversation_id(),
            &snapshot.artifact_id,
        )
        .unwrap()
        .stream_verified(|chunk| {
            delivered.extend_from_slice(chunk);
            Ok(())
        })
        .unwrap();
        assert_eq!(delivered, bytes);
    }

    #[tokio::test]
    async fn missing_tail_cancellation_and_malformed_inputs_publish_no_delivery() {
        let fixture = common::native_fixture_with_execution(Vec::new());
        std::fs::write(fixture.runtime.workspace().root().join("ok.txt"), "ok").unwrap();
        let failed = run(
            &fixture,
            serde_json::json!({"files":[{"path":"ok.txt"},{"path":"missing"}]}),
            false,
        )
        .await;
        assert!(matches!(failed.status, ToolExecutionStatus::Failed { .. }));
        assert_eq!(
            failed.deliveries,
            [] as [rustx_transcript::tools::session_files::SessionFileReference; 0]
        );
        let cancelled = run(
            &fixture,
            serde_json::json!({"files":[{"path":"ok.txt"}]}),
            true,
        )
        .await;
        assert!(matches!(
            cancelled.status,
            ToolExecutionStatus::Cancelled { .. }
        ));
        assert_eq!(
            cancelled.deliveries,
            [] as [rustx_transcript::tools::session_files::SessionFileReference; 0]
        );
        for arguments in [
            serde_json::json!({"files":[]}),
            serde_json::json!({"files":[{"path":"ok.txt","extra":true}]}),
            serde_json::json!({"files":[{"path":4}]}),
            serde_json::json!({"path":"ok.txt"}),
        ] {
            let call = ToolCall {
                id: crate::runtime::identity::ToolCallId::new("bad"),
                tool_id: definition().id,
                name: "present".into(),
                arguments,
                arguments_error: None,
            };
            assert!(matches!(
                fixture.registry.preflight(&call),
                Ok(crate::tools::executor::PreflightOutcome::Rejected { .. })
            ));
        }
    }

    #[tokio::test]
    async fn cancellation_after_validation_settles_once_without_deliveries() {
        let fixture = common::native_fixture_with_execution(Vec::new());
        std::fs::write(
            fixture.runtime.workspace().root().join("ok.txt"),
            b"ORIGINAL",
        )
        .unwrap();
        let call = ToolCall {
            id: crate::runtime::identity::ToolCallId::new("gated-present"),
            tool_id: definition().id,
            name: "present".into(),
            arguments: serde_json::json!({"files":[{"path":"ok.txt"}]}),
            arguments_error: None,
        };
        let crate::tools::executor::PreflightOutcome::Ready(prepared) =
            fixture.registry.preflight(&call).unwrap()
        else {
            panic!()
        };
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, gate) = std::sync::mpsc::channel();
        let executor = Present {
            before_success: Some(Arc::new(DeclarationGate {
                arrived: std::sync::Mutex::new(Some(arrived)),
                release: std::sync::Mutex::new(gate),
            })),
        };
        let signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
        let progress = common::NoopProgress;
        let context = ToolExecutionContext::new(
            fixture.runtime.conversation_id(),
            None,
            rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
                signal.clone(),
                rustx_transcript::runtime::types::CancellationReason::UserRequested,
            ),
            fixture.runtime.workspace(),
            &progress,
            fixture.runtime.artifacts(),
            fixture.runtime.tool_output(),
            fixture.runtime.environment(),
        );
        let mut completion = executor.start(prepared.invocation, context).completion;
        tokio::select! {
            result = &mut completion => panic!("settled before release: {result:?}"),
            result = ready => result.unwrap(),
        }
        signal.cancel();
        release.send(()).unwrap();
        let result = completion.await;
        assert!(matches!(
            result.status,
            ToolExecutionStatus::Cancelled { .. }
        ));
        assert_eq!(
            result.deliveries,
            [] as [rustx_transcript::tools::session_files::SessionFileReference; 0]
        );
        assert_eq!(
            result.artifacts,
            [] as [rustx_transcript::message::content::FileReference; 0]
        );
        assert_eq!(
            std::fs::read(fixture.runtime.workspace().root().join("ok.txt")).unwrap(),
            b"ORIGINAL"
        );
    }

    #[tokio::test]
    async fn presents_an_external_archive_with_a_compact_log_name() {
        let fixture = common::native_fixture_with_execution(Vec::new());
        let archive = tempfile::tempdir().unwrap();
        let path = archive
            .path()
            .canonicalize()
            .unwrap()
            .join("rx-aaaaaaaaaaaaaaaa/e-bbbbbbbbbbbbbbbb.output");
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "archived").unwrap();
        let result = run(
            &fixture,
            serde_json::json!({"files":[{"path":path}]}),
            false,
        )
        .await;
        assert_eq!(result.status, ToolExecutionStatus::Success, "{result:?}");
        let snapshot = result.deliveries[0].snapshot.as_ref().unwrap();
        let store = fixture.runtime.artifacts().delivery_store().unwrap();
        assert_eq!(
            store.read_bounded(&snapshot.artifact_id).unwrap(),
            b"archived"
        );
    }
}

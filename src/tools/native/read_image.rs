//! Read one pinned image source, retaining a managed original and a bounded model view.
use std::io::Write as _;
use std::sync::Arc;

use tokio::sync::Semaphore;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::message::content::{FileReference, ImageReference};
use crate::model::images::{PreparedImage, prepare_image};
use crate::tools::artifacts::{ArtifactError, ArtifactStore};
use crate::tools::executor::{ToolExecutionContext, ToolExecutionHandle, ToolExecutor};
use crate::tools::native::registration::{NativeToolRegistration, native_definition};
use crate::tools::native::support::{
    cancelled_result, failed_result, interpret_path, success_text,
};
use crate::tools::types::{
    ToolDefinition, ToolExecutionResult, ToolInvocation, ToolInvocationPolicy, ToolResultContent,
};

static IMAGE_SLOTS: Semaphore = Semaphore::const_new(2);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// PNG, JPEG or WebP file path. Relative paths resolve from the execution cwd; absolute
    /// paths must stay within the Session's admitted Client workspace.
    #[schemars(length(min = 1))]
    path: String,
}

pub(super) fn definition() -> ToolDefinition {
    use crate::tools::types::ToolExecutionPolicy;
    native_definition::<Input>(
        "tool-read-image",
        "read_image",
        "Read a static PNG, JPEG or WebP image. Returns a bounded PNG view, resized and oriented as needed, and preserves the original. Animated images and images exceeding decoder budgets are unsupported. Relative paths resolve from the execution cwd; absolute paths must stay within the Session's admitted Client workspace.",
        ToolInvocationPolicy::new(ToolExecutionPolicy::ForegroundOnly),
    )
}
pub(super) fn registration() -> NativeToolRegistration {
    NativeToolRegistration::new(definition(), Arc::new(ReadImage))
}
struct ReadImage;
impl ToolExecutor for ReadImage {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        Self::start_inner(
            invocation,
            context,
            #[cfg(test)]
            || {},
            #[cfg(test)]
            || {},
        )
    }
    fn progress_capability(&self) -> crate::tools::deadline::ToolProgressCapability {
        crate::tools::deadline::ToolProgressCapability::None
    }
}

impl ReadImage {
    fn start_inner(
        invocation: ToolInvocation,
        context: ToolExecutionContext<'_>,
        #[cfg(test)] before_commit: impl FnOnce() + Send + 'static,
        #[cfg(test)] after_commit: impl FnOnce() + Send + 'static,
    ) -> ToolExecutionHandle<'_> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                // Admission authority is supplied by the owning Attempt, never a catalog lookup.
                if !context.model_invocation.is_some_and(|model| {
                    model
                        .capabilities()
                        .input_modalities
                        .contains(&crate::model::catalog::Modality::Image)
                }) {
                    return failed_result(
                        "read_image requires an image-capable admitted invocation",
                    );
                }
                let input: Input = match super::input::decode("read_image", &invocation.arguments) {
                    Ok(input) => input,
                    Err(error) => return failed_result(error),
                };
                if input.path.trim().is_empty() {
                    return failed_result("read_image requires a non-empty path");
                }
                if context.cancellation.is_cancelled() {
                    return cancelled_result(context.cancellation.reason());
                }
                let path = interpret_path(context.workspace.root(), &input.path);
                let Some(scope) = context.workspace.execution_scope().cloned() else {
                    return failed_result(
                        "Session execution unavailable: no admitted Execution Client",
                    );
                };
                // Admit before fetching source bytes. The blocking worker owns the
                // permit until conversion and artifact settlement actually finish.
                let permit = tokio::select! {
                    biased;
                    () = context.cancellation.cancelled() => return cancelled_result(context.cancellation.reason()),
                    permit = IMAGE_SLOTS.acquire() => permit.expect("image semaphore never closes"),
                };
                let bytes = match scope.image_bytes(&path, &context.cancellation).await {
                    Ok(bytes) => bytes,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                        return cancelled_result(context.cancellation.reason());
                    }
                    Err(error) => {
                        return failed_result(format!("cannot read {}: {error}", path.display()));
                    }
                };
                let artifacts = context.artifacts.clone();
                let worker = context.cancellation.clone();
                let committed = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    if worker.is_cancelled() {
                        return cancelled_result(worker.reason());
                    }
                    let prepared = prepare_image(bytes.clone(), path.extension());
                    #[cfg(test)]
                    before_commit();
                    // Both identities are published together in the Tool result.
                    // Only settled files may be referenced, even on cancellation.
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned());
                    match worker.with_active(|| match prepared {
                        Ok(prepared) => commit_image(&artifacts, prepared, name),
                        Err(error) => {
                            let mut result = failed_result(format!(
                                "Image unavailable for vision: {error}. Original attached."
                            ));
                            result.artifacts.push(store_original(
                                &artifacts,
                                &bytes,
                                name,
                                "application/octet-stream",
                                "Original file without a vision preview".into(),
                            )?);
                            Ok(result)
                        }
                    }) {
                        Some(Ok(result)) => {
                            #[cfg(test)]
                            after_commit();
                            result
                        }
                        Some(Err(_)) => failed_result("image artifact storage failed"),
                        None => cancelled_result(worker.reason()),
                    }
                })
                .await;
                if context.cancellation.is_cancelled() {
                    return cancelled_result(context.cancellation.reason());
                }
                committed.unwrap_or_else(|_| failed_result("image worker failed"))
            }),
            cancellation,
        )
    }
}

fn store_original(
    artifacts: &ArtifactStore,
    bytes: &[u8],
    name: Option<String>,
    mime: &str,
    description: String,
) -> Result<FileReference, ArtifactError> {
    let artifact_id = artifacts.create_artifact()?;
    let mut writer = artifacts.open_writer(&artifact_id)?;
    writer
        .write_all(bytes)
        .map_err(|error| ArtifactError::WriteFailed(error.to_string()))?;
    writer.finish()?;
    Ok(FileReference {
        artifact_id,
        name,
        mime_type: Some(mime.into()),
        description: Some(description),
    })
}

fn commit_image(
    artifacts: &ArtifactStore,
    prepared: PreparedImage,
    name: Option<String>,
) -> Result<ToolExecutionResult, ArtifactError> {
    let mut result = if let Some(bytes) = prepared.original {
        let source = prepared.source;
        let view = prepared
            .image
            .measurement()
            .map_err(ArtifactError::WriteFailed)?;
        let description = format!(
            "Original {} {}×{} pixels. Model view: PNG {}×{} pixels.",
            prepared.mime_type, source.width, source.height, view.width, view.height,
        );
        let mut result = success_text(description.clone(), None);
        result.artifacts.push(store_original(
            artifacts,
            &bytes,
            name,
            prepared.mime_type,
            description,
        )?);
        result
    } else {
        success_text("Read static PNG image", None)
    };
    let artifact_id = match artifacts.put_bounded(prepared.image.as_bytes()) {
        Ok(id) => id,
        Err(error) if result.artifacts.is_empty() => return Err(error),
        Err(_) => {
            let mut failed = failed_result("Image preview storage failed. Original attached.");
            failed.artifacts = result.artifacts;
            return Ok(failed);
        }
    };
    result
        .content
        .push(ToolResultContent::Image(ImageReference {
            artifact_id,
            alt: None,
        }));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;
    use crate::model::catalog::{Modality, ModelCapabilities, ModelRef};
    use crate::model::invocation::{ModelSelection, effective_capabilities};
    use crate::model::types::ModelProtocol;
    use crate::scripted_suites::{common, support::model};
    use crate::tools::executor::PreflightOutcome;
    use crate::tools::types::{ToolCall, ToolExecutionStatus};

    fn invocation(image: bool) -> crate::model::invocation::ResolvedModelInvocation {
        let mut definition =
            model::FixtureModel::text("fixture/image", ModelProtocol::AnthropicMessages);
        if image {
            definition.extra_input_modalities.push("image");
        }
        model::fixture_registry(
            &[definition],
            &model::ScriptedAdapterFactory::new(Arc::new(model::NullAdapter)),
        )
        .resolve(&ModelSelection::of(
            ModelRef::parse("fixture/image").unwrap(),
        ))
        .unwrap()
    }

    async fn run(
        fixture: &common::NativeFixture,
        model: &crate::model::invocation::ResolvedModelInvocation,
        path: &str,
        cancelled: bool,
    ) -> crate::tools::types::ToolExecutionResult {
        run_at_commit(fixture, model, path, cancelled, false, false).await
    }

    async fn run_at_commit(
        fixture: &common::NativeFixture,
        model: &crate::model::invocation::ResolvedModelInvocation,
        path: &str,
        cancelled: bool,
        cancel_before_commit: bool,
        cancel_after_commit: bool,
    ) -> crate::tools::types::ToolExecutionResult {
        let call = ToolCall {
            id: crate::runtime::identity::ToolCallId::new("image"),
            tool_id: definition().id,
            name: "read_image".into(),
            arguments: crate::scripted_suites::common::tool_call_envelope(
                serde_json::json!({"path":path}),
            ),
            arguments_error: None,
        };
        let PreflightOutcome::Ready(prepared) = fixture.registry.preflight(&call).unwrap() else {
            panic!("foreground")
        };
        let signal = crate::runtime::CancellationSignal::new();
        if cancelled {
            signal.cancel();
        }
        let progress = common::NoopProgress;
        let mut context = ToolExecutionContext::new(
            fixture.runtime.conversation_id(),
            None,
            crate::runtime::ExecutionCancellation::detached(
                signal.clone(),
                crate::runtime::types::CancellationReason::UserRequested,
            ),
            fixture.runtime.workspace(),
            &progress,
            fixture.runtime.artifacts(),
            fixture.runtime.tool_output(),
            fixture.runtime.environment(),
        );
        context.model_invocation = Some(model);
        let before_signal = signal.clone();
        let artifacts = fixture.runtime.artifacts().clone();
        ReadImage::start_inner(
            prepared.invocation,
            context,
            move || {
                if cancel_before_commit {
                    before_signal.cancel();
                }
            },
            move || {
                // put_bounded returned: the durable snapshot is already
                // readable through the settled-writer admission boundary.
                let count = crate::tools::artifacts::ArtifactStore::visit_archive(
                    artifacts.root(),
                    || Ok(()),
                    |_, seal| {
                        assert!(seal.is_some());
                        Ok(())
                    },
                )
                .unwrap();
                assert!(count > 0);
                if cancel_after_commit {
                    signal.cancel();
                }
            },
        )
        .completion
        .await
    }

    #[test]
    fn catalog_requires_effective_image_and_selected_implementation() {
        let fixture = common::native_fixture();
        let mut declared = ModelCapabilities::text_only();
        declared.input_modalities.insert(Modality::Image);
        for protocol in [
            ModelProtocol::AnthropicMessages,
            ModelProtocol::OpenAiChatCompletions,
            ModelProtocol::OpenAiResponses,
        ] {
            let caps = effective_capabilities(&declared, protocol);
            assert!(
                fixture
                    .registry
                    .for_model(&caps)
                    .definitions()
                    .iter()
                    .any(|tool| tool.name == "read_image")
            );
            let text = effective_capabilities(&ModelCapabilities::text_only(), protocol);
            assert!(
                !fixture
                    .registry
                    .for_model(&text)
                    .definitions()
                    .iter()
                    .any(|tool| tool.name == "read_image")
            );
        }
        let text = ModelCapabilities::text_only();
        assert!(
            !fixture
                .registry
                .for_model(&text)
                .definitions()
                .iter()
                .any(|tool| tool.name == "read_image")
        );
        assert!(
            crate::tools::executor::ToolRegistry::new()
                .for_model(&declared)
                .definitions()
                .is_empty(),
            "absent or disabled implementation is never synthesized"
        );
        assert!(
            !fixture
                .registry
                .for_model(&declared.intersect(&text))
                .definitions()
                .iter()
                .any(|tool| tool.name == "read_image"),
            "unavailable runtime image path narrows the admitted intersection"
        );
    }

    #[tokio::test]
    async fn image_cancellation_on_each_side_of_artifact_commit_is_deterministic() {
        use crate::runtime::identity::ArtifactId;
        use crate::tools::artifacts::ArtifactStore;

        for after_commit in [false, true] {
            let fixture = common::native_fixture_with_execution(Vec::new());
            let model = invocation(true);
            let mut bytes = Vec::new();
            {
                let encoder = png::Encoder::new(&mut bytes, 1, 1);
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&[128])
                    .unwrap();
            }
            std::fs::write(fixture.runtime.workspace().root().join("image.png"), &bytes).unwrap();
            let result = run_at_commit(
                &fixture,
                &model,
                "image.png",
                false,
                !after_commit,
                after_commit,
            )
            .await;
            assert!(matches!(
                result.status,
                ToolExecutionStatus::Cancelled { .. }
            ));
            assert!(
                result
                    .content
                    .iter()
                    .all(|block| !matches!(block, ToolResultContent::Image(_)))
            );
            let reopened = ArtifactStore::new(
                fixture.runtime.conversation_id().clone(),
                fixture.runtime.artifacts().root(),
            )
            .unwrap();
            let id = ArtifactId::new("artifact_1");
            if after_commit {
                assert_eq!(reopened.read_bounded(&id).unwrap(), bytes);
                assert_eq!(reopened.create_artifact().unwrap().as_str(), "artifact_2");
                let mut reader = ArtifactStore::open_archive_reader(reopened.root(), &id).unwrap();
                let mut restored = Vec::new();
                reader.read_to_end(&mut restored).unwrap();
                assert_eq!(
                    restored, bytes,
                    "committed cancellation residue is settled and replayable"
                );
            } else {
                assert!(reopened.read_bounded(&id).is_err());
                assert_eq!(
                    reopened.create_artifact().unwrap(),
                    id,
                    "no reservation before commit"
                );
            }
        }
    }

    /// A Session with no admitted Execution Client has no Server-local
    /// fallback: even a physically valid workspace PNG is refused before
    /// any artifact is allocated, and the refusal leaks no file bytes.
    #[tokio::test]
    async fn an_unbound_session_refuses_image_reads_without_touching_artifacts() {
        let fixture = common::native_fixture();
        let model = invocation(true);
        let mut bytes = Vec::new();
        {
            let encoder = png::Encoder::new(&mut bytes, 1, 1);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[128])
                .unwrap();
        }
        std::fs::write(fixture.runtime.workspace().root().join("image.png"), &bytes).unwrap();
        let result = run(&fixture, &model, "image.png", false).await;
        let ToolExecutionStatus::Failed { error } = &result.status else {
            panic!("an unbound Session must refuse image reads: {result:?}");
        };
        assert!(
            error.contains("Session execution unavailable"),
            "honest unavailable, got: {error}"
        );
        assert!(
            result
                .content
                .iter()
                .all(|block| !matches!(block, ToolResultContent::Image(_))),
            "no image block leaks through the unavailable route"
        );
        assert_eq!(
            std::fs::read_dir(fixture.runtime.artifacts().root())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("artifact_"))
                .count(),
            0,
            "a refused read allocates no artifact"
        );
    }

    /// A valid PNG larger than one 64 KiB wire chunk is assembled from
    /// bounded `ReadRange` exchanges on the real admitted Client and
    /// committed byte-exact; the immutable snapshot outlives the source and Client.
    #[tokio::test]
    async fn a_multichunk_png_commits_exact_artifact_bytes() {
        let mut fixture = common::native_fixture_with_execution(Vec::new());
        let model = invocation(true);
        let root = fixture.runtime.workspace().root();
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 384, 384);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::NoCompression);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&vec![0xAB; 384 * 384])
                .unwrap();
        }
        assert!(
            bytes.len() > rustx_execution_protocol::MAX_RAW_CHUNK_BYTES,
            "the fixture image spans multiple wire chunks"
        );
        assert!(bytes.len() <= crate::tools::artifacts::ARTIFACT_INLINE_MAX);
        std::fs::write(root.join("large.png"), &bytes).unwrap();
        let result = run(&fixture, &model, "large.png", false).await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let ToolResultContent::Image(reference) = &result.content[1] else {
            panic!("canonical image")
        };
        std::fs::write(root.join("large.png"), b"source replaced after commit").unwrap();
        assert_eq!(
            fixture
                .runtime
                .artifacts()
                .read_bounded(&reference.artifact_id)
                .unwrap(),
            bytes
        );
        std::fs::remove_file(root.join("large.png")).unwrap();
        assert_eq!(
            fixture
                .runtime
                .artifacts()
                .read_bounded(&reference.artifact_id)
                .unwrap(),
            bytes,
            "the committed artifact is immutable once the source is gone"
        );
        fixture.disconnect_execution();
        assert_eq!(
            fixture
                .runtime
                .artifacts()
                .read_bounded(&reference.artifact_id)
                .unwrap(),
            bytes,
            "the committed artifact is independent of the reaped Client"
        );
    }

    #[tokio::test]
    async fn twelve_megapixel_jpeg_preserves_source_and_freezes_only_the_model_view() {
        use crate::message::types::{
            ContentBlockIndex, MessageBlock, ToolCallOccurrenceRef, ToolMessageBlock,
        };
        use crate::model::{
            images::ImageRequestBudget, input::ModelInputMessage, media::MediaSnapshot,
        };
        use crate::runtime::identity::{MessageId, ToolCallId};

        let fixture = common::native_fixture_with_execution(Vec::new());
        let path = fixture.runtime.workspace().root().join("photo.JPG");
        // Deterministic RGB stripes exercise an actual 12 MP entropy stream,
        // without a checked-in binary fixture or padding after the JPEG end.
        let row: Vec<_> = (0..4000_u32)
            .flat_map(|x| {
                let value = x.to_le_bytes()[0].wrapping_mul(9);
                [value, value / 2, 255 - value]
            })
            .collect();
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
            .encode(
                &row.repeat(3000),
                4000,
                3000,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        assert!(bytes.len() > crate::model::images::MAX_REQUEST_PNG_BYTES);
        std::fs::write(&path, &bytes).unwrap();
        let result = run(&fixture, &invocation(true), "photo.JPG", false).await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        std::fs::remove_file(path).unwrap();
        let [original] = result.artifacts.as_slice() else {
            panic!("managed original")
        };
        assert_eq!(original.name.as_deref(), Some("photo.JPG"));
        assert_eq!(original.mime_type.as_deref(), Some("image/jpeg"));
        assert!(
            original
                .description
                .as_deref()
                .unwrap()
                .contains("4000×3000")
        );
        let artifacts = fixture.runtime.artifacts();
        let mut archived = Vec::new();
        ArtifactStore::open_archive_reader(artifacts.root(), &original.artifact_id)
            .unwrap()
            .read_to_end(&mut archived)
            .unwrap();
        assert_eq!(archived, bytes);
        let ToolResultContent::Image(view) = &result.content[1] else {
            panic!("model view")
        };
        let id = view.artifact_id.clone();
        assert_ne!(id, original.artifact_id);
        let png = artifacts.read_bounded(&id).unwrap();
        let measured = crate::model::images::measure_png(&png).unwrap();
        assert!(measured.width <= 2000 && measured.height <= 1500);
        let mut messages = vec![ModelInputMessage::canonical(MessageBlock::Tool(
            ToolMessageBlock {
                occurrence: ToolCallOccurrenceRef::new(
                    MessageId::new("assistant"),
                    ContentBlockIndex::new(0),
                ),
                id: MessageId::new("result"),
                tool_call_id: ToolCallId::new("call"),
                tool_id: definition().id,
                result: result.into(),
            },
        ))];
        let snapshot = MediaSnapshot::capture(
            None,
            &messages,
            &messages,
            Some(artifacts),
            Some(ImageRequestBudget::default()),
            None,
            &crate::runtime::CancellationSignal::new(),
        )
        .unwrap();
        snapshot.materialize(&mut messages).unwrap();
        let selected = snapshot.selected_images(&messages).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[&id].as_bytes(), png);
        assert_eq!(selected[&id].input_tokens(), Some(measured.input_tokens()));
    }

    #[tokio::test]
    async fn native_validation_cancellation_storage_and_immutable_snapshot() {
        let fixture = common::native_fixture_with_execution(Vec::new());
        let image = invocation(true);
        let text = invocation(false);
        let root = fixture.runtime.workspace().root();
        let mut bytes = Vec::new();
        {
            let encoder = png::Encoder::new(&mut bytes, 1, 1);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[128]).unwrap();
        }
        std::fs::write(root.join("image.png"), &bytes).unwrap();
        for (path, data) in [
            ("mismatch.png", b"GIF89a".as_slice()),
            ("empty.png", b""),
            ("truncated.png", &bytes[..40]),
            ("wrong.jpg", &bytes),
        ] {
            std::fs::write(root.join(path), data).unwrap();
            let failed = run(&fixture, &image, path, false).await;
            assert!(matches!(failed.status, ToolExecutionStatus::Failed { .. }));
            let [original] = failed.artifacts.as_slice() else {
                panic!("missing original for {path}")
            };
            assert_eq!(
                fixture
                    .runtime
                    .artifacts()
                    .read_bounded(&original.artifact_id)
                    .unwrap(),
                data
            );
        }
        std::fs::create_dir(root.join("directory.png")).unwrap();
        for path in ["missing.png", "directory.png"] {
            assert!(matches!(
                run(&fixture, &image, path, false).await.status,
                ToolExecutionStatus::Failed { .. }
            ));
        }
        assert!(matches!(
            run(&fixture, &text, "missing.png", false).await.status,
            ToolExecutionStatus::Failed { .. }
        ));
        assert_ne!(
            run(&fixture, &image, "image.png", true).await.status,
            ToolExecutionStatus::Success
        );
        let result = run(&fixture, &image, "image.png", false).await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let ToolResultContent::Image(reference) = &result.content[1] else {
            panic!("canonical image")
        };
        std::fs::write(root.join("image.png"), b"source replaced after commit").unwrap();
        assert_eq!(
            fixture
                .runtime
                .artifacts()
                .read_bounded(&reference.artifact_id)
                .unwrap(),
            bytes
        );
        std::fs::remove_file(root.join("image.png")).unwrap();
        assert_eq!(
            fixture
                .runtime
                .artifacts()
                .read_bounded(&reference.artifact_id)
                .unwrap(),
            bytes
        );
        // Use an unavailable isolated store so this check is independent of
        // any lifetime artifact quota and leaves the active runtime intact.
        let dir = tempfile::tempdir().unwrap();
        let unavailable =
            ArtifactStore::new(fixture.runtime.conversation_id().clone(), dir.path()).unwrap();
        dir.close().unwrap();
        assert!(commit_image(&unavailable, prepare_image(bytes, None).unwrap(), None).is_err());
    }
}

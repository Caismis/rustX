use std::io::Write as _;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use tokio::sync::Semaphore;

use crate::tools::artifacts::{ArtifactError, ArtifactStore};
use crate::tools::executor::ToolExecutionContext;
use crate::tools::native::support::{cancelled_result, failed_result, success_text};
use rustx_model::images::{PreparedImage, prepare_image};
use rustx_transcript::message::content::{FileReference, ImageReference};
use rustx_transcript::tools::types::{ToolExecutionResult, ToolResultContent};

static IMAGE_SLOTS: Semaphore = Semaphore::const_new(2);

pub(super) fn supports(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ["png", "jpg", "jpeg", "gif", "webp", "bmp"]
            .iter()
            .any(|format| ext.eq_ignore_ascii_case(format))
    })
}

pub(super) async fn read(
    path: PathBuf,
    context: &ToolExecutionContext<'_>,
    #[cfg(test)] before_commit: impl FnOnce() + Send + 'static,
    #[cfg(test)] after_commit: impl FnOnce() + Send + 'static,
) -> ToolExecutionResult {
    if context.programmatic_output.is_none()
        && !context.model_invocation.is_some_and(|model| {
            model
                .capabilities()
                .input_modalities
                .contains(&rustx_model::capabilities::Modality::Image)
        })
    {
        return failed_result("Reading an image requires an image-capable model");
    }
    let Some(scope) = context.workspace.execution_scope() else {
        return failed_result("Session execution unavailable: no admitted Execution Client");
    };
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
            return failed_result(super::read_failure(&path, None, &error));
        }
    };
    let artifacts = context.artifacts.clone();
    let script = context.programmatic_output.is_some();
    let worker = context.cancellation.clone();
    let committed = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if worker.is_cancelled() {
            return (cancelled_result(worker.reason()), None);
        }
        let prepared = prepare_image(bytes.clone(), path.extension());
        let view = prepared.as_ref().ok().map(|source| source.image.clone());
        #[cfg(test)]
        before_commit();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let result = match worker.with_active(|| match prepared {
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
        };
        let value = if script
            && let Some(view) = view
            && let [ToolResultContent::Text(note), ToolResultContent::Image(_)] =
                result.content.as_slice()
        {
            Some(script_image(view.as_bytes(), &note.text))
        } else {
            None
        };
        (result, value)
    })
    .await;
    if context.cancellation.is_cancelled() {
        return cancelled_result(context.cancellation.reason());
    }
    let Ok((result, value)) = committed else {
        return failed_result("image worker failed");
    };
    if let (Some(output), Some(value)) = (context.programmatic_output, value) {
        super::publish_value(output, value);
    }
    result
}

fn script_image(bytes: &[u8], note: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "image",
        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        "mimeType": "image/png",
        "note": note,
    })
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
    use std::sync::Arc;

    use super::*;
    use crate::runtime::identity::ToolId;
    use crate::scripted_suites::{common, support::model};
    use crate::tools::executor::PreflightOutcome;
    use crate::tools::native::read::{NAME, TOOL_ID};
    use rustx_declarations::model::catalog::ModelRef;
    use rustx_declarations::model::protocol::ModelProtocol;
    use rustx_declarations::model::session::ModelSelection;
    use rustx_transcript::tools::types::{ToolCall, ToolExecutionStatus};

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
    ) -> rustx_transcript::tools::types::ToolExecutionResult {
        run_at_commit(fixture, model, path, cancelled, false, false).await
    }

    async fn run_at_commit(
        fixture: &common::NativeFixture,
        model: &crate::model::invocation::ResolvedModelInvocation,
        path: &str,
        cancelled: bool,
        cancel_before_commit: bool,
        cancel_after_commit: bool,
    ) -> rustx_transcript::tools::types::ToolExecutionResult {
        let call = ToolCall {
            id: crate::runtime::identity::ToolCallId::new("image"),
            tool_id: ToolId::new(TOOL_ID),
            name: NAME.into(),
            arguments: serde_json::json!({"path":path}),
            arguments_error: None,
        };
        let PreflightOutcome::Ready(prepared) = fixture.registry.preflight(&call).unwrap() else {
            panic!("foreground")
        };
        let signal = rustx_transcript::runtime::cancellation::CancellationSignal::new();
        if cancelled {
            signal.cancel();
        }
        let progress = common::NoopProgress;
        let mut context = ToolExecutionContext::new(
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
        context.model_invocation = Some(model);
        if !cancel_before_commit && !cancel_after_commit {
            return fixture
                .registry
                .executor(&call.tool_id)
                .start(prepared.invocation, context)
                .completion
                .await;
        }
        let before_signal = signal.clone();
        let artifacts = fixture.runtime.artifacts().clone();
        read(
            context.workspace.root().join(path),
            &context,
            move || {
                if cancel_before_commit {
                    before_signal.cancel();
                }
            },
            move || {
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
        .await
    }

    #[test]
    fn image_extensions_route_to_the_shared_normalizer() {
        for name in ["a.png", "a.JPG", "a.jpeg", "a.GiF", "a.webp", "a.BMP"] {
            assert!(supports(Path::new(name)), "{name}");
        }
        for name in ["plain", "notes.txt", "photo.jpg.docx", "book.pdf"] {
            assert!(!supports(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn scripts_receive_only_the_normalized_image_and_note() {
        assert_eq!(
            script_image(b"\x89PNG", "image note"),
            serde_json::json!({
                "type": "image", "data": "iVBORw==", "mimeType": "image/png", "note": "image note"
            })
        );
    }

    #[test]
    fn only_the_combined_reader_is_registered() {
        let fixture = common::native_fixture();
        let tools = fixture.registry.definitions();
        assert!(tools.iter().any(|tool| tool.name == NAME));
        assert!(!tools.iter().any(|tool| tool.name == "read_image"));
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

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires the Linux mount-view proof harness"]
    async fn image_and_document_reads_use_the_client_mount_for_both_path_forms() {
        assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
        let physical = tempfile::tempdir().unwrap();
        let fixture = common::native_fixture_with_mount_view(physical.path());
        let model = invocation(true);
        let documents = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/read/documents");
        for (source, expected) in [
            ("pdf/small-text.pdf", "Hello from a text-layer PDF."),
            ("docx/small.docx", "Quarterly Report"),
            ("xlsx/small.xlsx", "Total revenue"),
            ("pptx/small.pptx", "Project Kickoff"),
            ("client.bmp", ""),
        ] {
            let name = Path::new(source).file_name().unwrap();
            let client = physical.path().join(name);
            let server = fixture.runtime.workspace().root().join(name);
            std::fs::write(&server, "server decoy").unwrap();
            if source == "client.bmp" {
                image::DynamicImage::new_rgb8(2, 3).save(&client).unwrap();
            } else {
                std::fs::copy(documents.join(source), &client).unwrap();
            }
            for path in [Path::new(name), server.as_path()] {
                let result = run(&fixture, &model, path.to_str().unwrap(), false).await;
                assert_eq!(result.status, ToolExecutionStatus::Success, "{path:?}");
                if source == "client.bmp" {
                    let [original] = result.artifacts.as_slice() else {
                        panic!("missing original for {path:?}");
                    };
                    assert_eq!(
                        fixture
                            .runtime
                            .artifacts()
                            .read_bounded(&original.artifact_id)
                            .unwrap(),
                        std::fs::read(&client).unwrap()
                    );
                } else {
                    assert!(
                        result.content.iter().any(|item| matches!(item,
                            ToolResultContent::Text(block) if block.text.contains(expected)
                        )),
                        "{path:?}: {result:?}"
                    );
                }
            }
            assert_eq!(std::fs::read_to_string(server).unwrap(), "server decoy");
        }
    }

    #[tokio::test]
    async fn absolute_client_image_paths_outside_the_workspace_use_the_same_normalizer() {
        use image::{DynamicImage, ImageFormat};

        let fixture = common::native_fixture_with_execution(Vec::new());
        let model = invocation(true);
        let external = tempfile::tempdir().unwrap();
        let root = external.path().canonicalize().unwrap();
        for (name, format) in [
            ("sample.gif", ImageFormat::Gif),
            ("sample.bmp", ImageFormat::Bmp),
            ("sample.webp", ImageFormat::WebP),
        ] {
            let path = root.join(name);
            let mut source = std::io::Cursor::new(Vec::new());
            DynamicImage::new_rgb8(2, 2)
                .write_to(&mut source, format)
                .unwrap();
            std::fs::write(&path, source.get_ref()).unwrap();
            let result = run(&fixture, &model, path.to_str().unwrap(), false).await;
            assert_eq!(result.status, ToolExecutionStatus::Success, "{name}");
            let [ToolResultContent::Text(_), ToolResultContent::Image(view)] =
                result.content.as_slice()
            else {
                panic!("missing normalized image for {name}");
            };
            let png = fixture
                .runtime
                .artifacts()
                .read_bounded(&view.artifact_id)
                .unwrap();
            let size = rustx_model::images::measure_png(&png).unwrap();
            assert_eq!((size.width, size.height), (2, 2));
            let [original] = result.artifacts.as_slice() else {
                panic!("missing original for {name}");
            };
            assert_eq!(
                fixture
                    .runtime
                    .artifacts()
                    .read_bounded(&original.artifact_id)
                    .unwrap(),
                source.into_inner()
            );
        }
    }

    #[tokio::test]
    async fn twelve_megapixel_jpeg_preserves_source_and_freezes_only_the_model_view() {
        use crate::runtime::identity::{MessageId, ToolCallId};
        use rustx_transcript::message::types::{
            ContentBlockIndex, MessageBlock, ToolCallOccurrenceRef, ToolMessageBlock,
        };
        use {
            crate::model::media::MediaSnapshot, rustx_model::images::ImageRequestBudget,
            rustx_model::input::ModelInputMessage,
        };

        let fixture = common::native_fixture_with_execution(Vec::new());
        let path = fixture.runtime.workspace().root().join("photo.JPG");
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
        assert!(bytes.len() > rustx_model::images::MAX_REQUEST_PNG_BYTES);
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
        let measured = rustx_model::images::measure_png(&png).unwrap();
        assert!(measured.width <= 2000 && measured.height <= 1500);
        let mut messages = vec![ModelInputMessage::canonical(MessageBlock::Tool(
            ToolMessageBlock {
                occurrence: ToolCallOccurrenceRef::new(
                    MessageId::new("assistant"),
                    ContentBlockIndex::new(0),
                ),
                id: MessageId::new("result"),
                tool_call_id: ToolCallId::new("call"),
                tool_id: ToolId::new(TOOL_ID),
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
            &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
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
        let dir = tempfile::tempdir().unwrap();
        let unavailable =
            ArtifactStore::new(fixture.runtime.conversation_id().clone(), dir.path()).unwrap();
        dir.close().unwrap();
        assert!(commit_image(&unavailable, prepare_image(bytes, None).unwrap(), None).is_err());
    }
}

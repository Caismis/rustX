//! Result materialization: one remote `CallToolResult` or an outcome without
//! one becomes the canonical [`ToolExecutionResult`], under the shared Tool
//! Plane capture and MCP's own aggregate content accounting.
//!
//! The transport bounds the HTTP record before rmcp materializes its result.
//! This adapter independently bounds model content and offers normalized text
//! to the Session artifact store.

use std::time::Instant;

use base64::Engine;
use rmcp::model::{CallToolResult, ContentBlock, ResourceContents};

use crate::tools::artifacts::{ARTIFACT_INLINE_MAX, ArtifactStore, result_json};
use crate::tools::executor::ToolExecutionContext;
use crate::tools::invocation::{
    ProgrammaticOutput, ProgrammaticResultContent, programmatic_result_fits,
};
use crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES;
use crate::tools::managed_import::BufferedImport;
use crate::tools::output::{
    CapturedOutput, TextPreviewCapture, ToolOutputCapture, ToolOutputWriter, truncation_for_capture,
};
use crate::tools::types::{
    ManagedOutputContinuation, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
};

use super::{bound_error, duration_ms};

pub(super) fn translate_result(
    result: &CallToolResult,
    context: &ToolExecutionContext<'_>,
    started: Instant,
) -> ToolExecutionResult {
    translate_output(result, context.artifacts, started, &mut |_| {}).0
}

pub(super) async fn translate_remote_result(
    result: CallToolResult,
    context: &ToolExecutionContext<'_>,
    started: Instant,
    credentials: &crate::credentials::SourceCredentials,
) -> ToolExecutionResult {
    let reply_id = context
        .programmatic_output
        .map(ProgrammaticOutput::reply_id);
    let cancellation = context.cancellation.clone();
    let artifacts = context.artifacts.clone();
    let credentials = credentials.clone();
    let task = tokio::task::spawn_blocking(move || {
        let mut producer = BufferedImport::new(artifacts.clone(), cancellation);
        let result = scrub_credentials(result, &credentials);
        let (result, projection, validated) = if let Some(reply_id) = reply_id {
            let (result, projection) =
                translate_programmatic(result, &artifacts, started, reply_id, &mut |text| {
                    producer.push(text);
                });
            let needs_save = matches!(projection.1, ProgrammaticResultContent::Referenced { .. });
            (result, Some(projection), needs_save)
        } else {
            let (result, validated) = translate_output(&result, &artifacts, started, &mut |text| {
                producer.push(text);
            });
            (result, None, validated)
        };
        let producer = validated.then(|| producer.finish()).flatten();
        (result, projection, producer)
    });
    let Ok((mut result, projection, producer)) = task.await else {
        return mcp_empty_terminal(
            ToolExecutionStatus::OutcomeUnknown {
                detail: "MCP result could not be projected".to_owned(),
            },
            started,
        );
    };
    if let Some(locator) = producer {
        result.managed_output = Some(Box::new(ManagedOutputContinuation::Complete { locator }));
    } else if let Some(ManagedOutputContinuation::Unavailable { diagnostic }) =
        result.managed_output.as_deref_mut()
    {
        *diagnostic = "Full output could not be saved in Session storage.".into();
    }
    if let (Some(output), Some((is_error, projection))) = (context.programmatic_output, projection)
    {
        output.publish(is_error, projection);
    }
    result.duration_ms = duration_ms(started);
    result
}

pub(super) fn scrub_credentials(
    mut result: CallToolResult,
    credentials: &crate::credentials::SourceCredentials,
) -> CallToolResult {
    // The sealed envelope also exposes protocol metadata and embedded text.
    // Apply the same redaction before either projection can retain them.
    let scrub_meta = |meta: &mut Option<rmcp::model::MetaObject>| {
        if let Some(meta) = meta {
            let mut value = serde_json::Value::Object(std::mem::take(&mut meta.0));
            super::diagnostics::peer_json(&mut value, credentials);
            if let serde_json::Value::Object(fields) = value {
                meta.0 = fields;
            }
        }
    };
    let scrub_optional = |field: &mut Option<String>| {
        if let Some(text) = field {
            *text = credentials.redact(text);
        }
    };
    let scrub_annotations = |annotations: &mut Option<rmcp::model::Annotations>| {
        if let Some(annotations) = annotations {
            scrub_optional(&mut annotations.last_modified);
        }
    };
    scrub_meta(&mut result.meta);
    for block in &mut result.content {
        match block {
            ContentBlock::Text(text) => {
                text.text = credentials.redact(&text.text);
                scrub_meta(&mut text.meta);
                scrub_annotations(&mut text.annotations);
            }
            ContentBlock::Image(image) => {
                image.mime_type = credentials.redact(&image.mime_type);
                scrub_meta(&mut image.meta);
                scrub_annotations(&mut image.annotations);
            }
            ContentBlock::Audio(audio) => {
                audio.mime_type = credentials.redact(&audio.mime_type);
                scrub_meta(&mut audio.meta);
                scrub_annotations(&mut audio.annotations);
            }
            ContentBlock::Resource(resource) => {
                scrub_meta(&mut resource.meta);
                scrub_annotations(&mut resource.annotations);
                match &mut resource.resource {
                    ResourceContents::TextResourceContents {
                        uri,
                        text,
                        meta,
                        mime_type,
                    } => {
                        *uri = credentials.redact(uri);
                        *text = credentials.redact(text);
                        scrub_optional(mime_type);
                        scrub_meta(meta);
                    }
                    ResourceContents::BlobResourceContents {
                        uri,
                        meta,
                        mime_type,
                        ..
                    } => {
                        *uri = credentials.redact(uri);
                        scrub_optional(mime_type);
                        scrub_meta(meta);
                    }
                    _ => {}
                }
            }
            ContentBlock::ResourceLink(link) => {
                link.uri = credentials.redact(&link.uri);
                link.name = credentials.redact(&link.name);
                scrub_optional(&mut link.title);
                scrub_optional(&mut link.description);
                scrub_optional(&mut link.mime_type);
                for icon in link.icons.iter_mut().flatten() {
                    icon.src = credentials.redact(&icon.src);
                    scrub_optional(&mut icon.mime_type);
                    for size in icon.sizes.iter_mut().flatten() {
                        *size = credentials.redact(size);
                    }
                }
                scrub_annotations(&mut link.annotations);
                scrub_meta(&mut link.meta);
            }
            _ => {}
        }
    }
    if let Some(structured) = &mut result.structured_content {
        super::diagnostics::peer_json(structured, credentials);
    }
    result
}

fn reported_status(is_error: Option<bool>) -> ToolExecutionStatus {
    if is_error == Some(true) {
        ToolExecutionStatus::Failed {
            error: "MCP tool reported an execution error".into(),
        }
    } else {
        ToolExecutionStatus::Success
    }
}

const PREVIEW_BLOCKS: usize = 1024;

fn original_result(
    result: &CallToolResult,
    artifacts: &ArtifactStore,
) -> Result<crate::message::content::FileReference, String> {
    result_json(artifacts, "mcp-result.json", |writer| {
        serde_json::to_writer(writer, result).map_err(std::io::Error::other)
    })
    .map_err(|error| format!("MCP original result storage failed: {error}"))
}

/// Keep complete values inline only while the actual fulfilled IPC reply fits.
/// Retain the borrowed MCP envelope until that decision, including explicit null,
/// image bytes, and the original block boundaries omitted by the text import.
fn translate_programmatic(
    mut result: CallToolResult,
    artifacts: &ArtifactStore,
    started: Instant,
    reply_id: rustx_code_mode_protocol::RequestId,
    import: &mut impl FnMut(&str),
) -> (
    ToolExecutionResult,
    (Option<bool>, ProgrammaticResultContent),
) {
    use rustx_types::tools::invocation::ProgrammaticInvocationResult;
    let is_error = result.is_error;
    let failure = |error: String| {
        (
            failed_mcp(&error, started),
            (is_error, ProgrammaticResultContent::Unavailable),
        )
    };
    let mut terminal = mcp_empty_terminal(reported_status(is_error), started);
    let inline = match programmatic_content(&result, artifacts) {
        Ok(inline) => inline,
        Err(error) => return failure(error),
    };
    if let Some(content) = inline {
        let projection = ProgrammaticInvocationResult {
            status: terminal.status.clone(),
            settlement: crate::tools::deadline::ToolSettlementCertainty::Confirmed,
            is_error,
            managed_output: None,
            output: ProgrammaticResultContent::Complete {
                structured_content: result.structured_content.take(),
                content,
            },
        };
        if programmatic_result_fits(reply_id, &projection) {
            return (terminal, (is_error, projection.output));
        }
        if let ProgrammaticResultContent::Complete {
            structured_content, ..
        } = projection.output
        {
            result.structured_content = structured_content;
        }
    }
    let original = match original_result(&result, artifacts) {
        Ok(reference) => reference,
        Err(error) => return failure(error),
    };
    save_programmatic_text(&result.content, result.structured_content.as_ref(), import);
    terminal.artifacts.push(original.clone());
    (
        terminal,
        (is_error, ProgrammaticResultContent::Referenced { original }),
    )
}

fn programmatic_content(
    result: &CallToolResult,
    artifacts: &ArtifactStore,
) -> Result<Option<Vec<ToolResultContent>>, String> {
    let blocks = &result.content;
    let mut bytes = rustx_code_mode_protocol::MAX_RECORD_BYTES;
    let mut images = super::resources::MAX_RESOURCE_BYTES;
    let mut inline = blocks.len() <= PREVIEW_BLOCKS && result.meta.is_none();
    for block in blocks {
        inline &= !has_block_metadata(block);
        match block {
            ContentBlock::Text(text) => {
                inline &= text.text.len() <= bytes;
                bytes = bytes.saturating_sub(text.text.len());
            }
            ContentBlock::Image(image) => {
                let decoded = decode_media(&image.data, &mut images, "image")?;
                inline &= decoded.len() <= ARTIFACT_INLINE_MAX;
            }
            _ => {
                validate_other_media(block, &mut images)?;
                inline = false;
            }
        }
    }
    if !inline {
        return Ok(None);
    }
    let mut content = Vec::with_capacity(blocks.len());
    for block in blocks {
        content.push(match block {
            ContentBlock::Text(text) => {
                ToolResultContent::Text(crate::message::content::TextBlock {
                    text: text.text.clone(),
                })
            }
            ContentBlock::Image(image) => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&image.data)
                    .map_err(|error| format!("invalid MCP image data: {error}"))?;
                ToolResultContent::Image(crate::message::content::ImageReference {
                    artifact_id: write_artifact(artifacts, &bytes)?,
                    alt: None,
                })
            }
            _ => unreachable!("only text and images have inline representations"),
        });
    }
    Ok(Some(content))
}

fn save_programmatic_text(
    content: &[ContentBlock],
    structured: Option<&serde_json::Value>,
    import: &mut impl FnMut(&str),
) {
    let mut first = true;
    for block in content {
        if let ContentBlock::Text(text) = block {
            if !first {
                import("\n");
            }
            first = false;
            import(&text.text);
        }
    }
    if let Some(value) = structured {
        if !first {
            import("\n");
        }
        let mut writer = ToolOutputWriter::over_sink(|text| {
            import(text);
            Ok(())
        });
        if serde_json::to_writer(&mut writer, value).is_ok() {
            let _ = writer.finish();
        }
    }
}

fn translate_output(
    result: &CallToolResult,
    artifacts: &ArtifactStore,
    started: Instant,
    import: &mut impl FnMut(&str),
) -> (ToolExecutionResult, bool) {
    let mut capture = ToolOutputCapture::preview_only();
    let captured = capture_mcp_content(result, &mut capture, import);
    let capture_result = capture.finish(captured.encoding_error.is_none());
    let (model_blocks, storage_error) =
        materialize_mcp_blocks(captured.pending_blocks, &capture_result, artifacts);
    let mut terminal = mcp_empty_terminal(reported_status(result.is_error), started);
    terminal.content = model_blocks;
    terminal.truncation = truncation_for_capture(&capture_result);
    if capture_result.truncated {
        terminal.managed_output = Some(Box::new(ManagedOutputContinuation::Unavailable {
            diagnostic:
                "No eligible Execution Client was available to save a normalized text copy."
                    .to_owned(),
        }));
    }
    if let Some(error) = captured.encoding_error.or(storage_error) {
        terminal.status = ToolExecutionStatus::Failed {
            error: bound_error(&error),
        };
        return (terminal, false);
    }
    if captured.omitted || capture_result.truncated {
        terminal
            .truncation
            .get_or_insert(crate::tools::types::TruncationState {
                truncated: true,
                original_bytes: None,
            });
        match original_result(result, artifacts) {
            Ok(reference) => terminal.artifacts.push(reference),
            Err(error) => return (failed_mcp(&error, started), false),
        }
    }
    (terminal, true)
}

enum McpPendingBlock {
    Text(String),
    Json(serde_json::Value),
    Image(Vec<u8>),
}

fn display_candidate(
    preview: TextPreviewCapture,
    remaining_textual_preview: &mut usize,
) -> Option<String> {
    // Once the shared window is exhausted an empty block contributes no
    // display payload; retaining it would only spend pending cardinality.
    if preview.total() == 0 && *remaining_textual_preview == 0 {
        return None;
    }
    if *remaining_textual_preview < 2 {
        if *remaining_textual_preview == 1
            && let Some(character) = preview.first_char()
            && character.len_utf8() == 1
        {
            *remaining_textual_preview = 0;
            return Some(character.to_string());
        }
        return None;
    }
    let (text, _) = preview.finish_within(*remaining_textual_preview);
    *remaining_textual_preview = (*remaining_textual_preview).saturating_sub(text.len());
    Some(text)
}

/// Materializes the retained semantic blocks in order. Every candidate was
/// already selected and debited online during capture; this stage only
/// applies the artifact write and the empty-display emit rule.
fn materialize_mcp_blocks(
    pending_blocks: Vec<McpPendingBlock>,
    capture_result: &CapturedOutput,
    artifacts: &ArtifactStore,
) -> (Vec<ToolResultContent>, Option<String>) {
    let textual_overflow = capture_result.truncated || !capture_result.complete;
    let mut model_blocks = Vec::with_capacity(pending_blocks.len());
    let mut aggregate_error = None;
    for pending in pending_blocks {
        match pending {
            McpPendingBlock::Text(text) => {
                // An originally empty block retains an empty candidate; the
                // overflow projection drops it like the bounded-preview path
                // always did, while a fitting result keeps the empty block.
                if text.is_empty() && textual_overflow {
                    continue;
                }
                model_blocks.push(ToolResultContent::Text(
                    crate::message::content::TextBlock { text },
                ));
            }
            McpPendingBlock::Json(value) => {
                model_blocks.push(ToolResultContent::Json { value });
            }
            McpPendingBlock::Image(bytes) => match write_artifact(artifacts, &bytes) {
                Ok(id) => model_blocks.push(ToolResultContent::Image(
                    crate::message::content::ImageReference {
                        artifact_id: id,
                        alt: None,
                    },
                )),
                Err(error) => {
                    if aggregate_error.is_none() {
                        aggregate_error = Some(error);
                    }
                }
            },
        }
    }
    (model_blocks, aggregate_error)
}

struct McpContentCapture {
    pending_blocks: Vec<McpPendingBlock>,
    omitted: bool,
    encoding_error: Option<String>,
}

fn has_block_metadata(block: &ContentBlock) -> bool {
    match block {
        ContentBlock::Text(text) => text.meta.is_some() || text.annotations.is_some(),
        ContentBlock::Image(image) => image.meta.is_some() || image.annotations.is_some(),
        _ => true,
    }
}

fn validate_other_media(block: &ContentBlock, remaining: &mut usize) -> Result<(), String> {
    match block {
        ContentBlock::Audio(audio) => {
            decode_media(&audio.data, remaining, "audio")?;
        }
        ContentBlock::Resource(resource) => {
            if let ResourceContents::BlobResourceContents { blob, .. } = &resource.resource {
                decode_media(blob, remaining, "resource blob")?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn decode_media(data: &str, remaining: &mut usize, kind: &str) -> Result<Vec<u8>, String> {
    use super::resources::MAX_BLOB_BYTES;
    let limit = MAX_BLOB_BYTES.min(*remaining);
    if data.len() > limit.div_ceil(3) * 4 {
        return Err(format!("MCP {kind} exceeds the decoded byte limit"));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|error| format!("invalid MCP {kind} data: {error}"))?;
    if bytes.len() > limit {
        return Err(format!("MCP {kind} exceeds the decoded byte limit"));
    }
    *remaining -= bytes.len();
    Ok(bytes)
}

fn capture_mcp_content(
    result: &CallToolResult,
    capture: &mut ToolOutputCapture,
    import: &mut impl FnMut(&str),
) -> McpContentCapture {
    let mut captured = McpContentCapture {
        pending_blocks: Vec::new(),
        omitted: result.meta.is_some(),
        encoding_error: None,
    };
    let mut remaining_text = FOREGROUND_TOOL_RESULT_PREVIEW_BYTES;
    let mut remaining_images = super::resources::MAX_RESOURCE_BYTES;
    let mut preview_images = ARTIFACT_INLINE_MAX;
    let mut first = true;
    for (index, block) in result.content.iter().enumerate() {
        let visible = index < PREVIEW_BLOCKS;
        captured.omitted |= !visible || has_block_metadata(block);
        match block {
            ContentBlock::Text(text) => {
                if !first {
                    capture.push("\n");
                    import("\n");
                }
                first = false;
                capture.push(&text.text);
                import(&text.text);
                if visible && remaining_text > 0 {
                    let mut preview = TextPreviewCapture::new(FOREGROUND_TOOL_RESULT_PREVIEW_BYTES);
                    preview.push(&text.text);
                    if let Some(display) = display_candidate(preview, &mut remaining_text) {
                        captured.pending_blocks.push(McpPendingBlock::Text(display));
                    }
                }
            }
            ContentBlock::Image(image) => {
                match decode_media(&image.data, &mut remaining_images, "image") {
                    Ok(bytes) if visible && bytes.len() <= preview_images => {
                        preview_images -= bytes.len();
                        captured.pending_blocks.push(McpPendingBlock::Image(bytes));
                    }
                    Ok(_) => captured.omitted = true,
                    Err(error) => {
                        captured.encoding_error = Some(error);
                        return captured;
                    }
                }
            }
            // Preserve variants without a model modality in the original envelope.
            _ => {
                if let Err(error) = validate_other_media(block, &mut remaining_images) {
                    captured.encoding_error = Some(error);
                    return captured;
                }
            }
        }
    }
    if let Some(value) = &result.structured_content {
        if !first {
            capture.push("\n");
            import("\n");
        }
        let mut preview = TextPreviewCapture::new(FOREGROUND_TOOL_RESULT_PREVIEW_BYTES);
        let mut writer = ToolOutputWriter::over_sink(|text| {
            preview.push(text);
            capture.push(text);
            import(text);
            Ok(())
        });
        let encoded = serde_json::to_writer(&mut writer, value)
            .map_err(|error| format!("invalid MCP structured content: {error}"))
            .and_then(|()| writer.finish());
        if let Err(error) = encoded {
            captured.encoding_error = Some(error);
        } else if result.content.len() >= PREVIEW_BLOCKS {
            captured.omitted = true;
        } else if capture.total_bytes() <= FOREGROUND_TOOL_RESULT_PREVIEW_BYTES as u64 {
            captured
                .pending_blocks
                .push(McpPendingBlock::Json(value.clone()));
        } else if let Some(display) = display_candidate(preview, &mut remaining_text) {
            captured.pending_blocks.push(McpPendingBlock::Text(display));
        }
    }
    captured
}

pub(super) fn write_artifact(
    artifacts: &ArtifactStore,
    bytes: &[u8],
) -> Result<crate::runtime::identity::ArtifactId, String> {
    use std::io::Write;
    let id = artifacts
        .create_artifact()
        .map_err(|error| error.to_string())?;
    let mut writer = artifacts
        .open_writer(&id)
        .map_err(|error| error.to_string())?;
    writer.write_all(bytes).map_err(|error| error.to_string())?;
    writer.finish().map_err(|error| error.to_string())?;
    Ok(id)
}

pub(super) fn failed_mcp(message: &str, started: Instant) -> ToolExecutionResult {
    mcp_empty_terminal(
        ToolExecutionStatus::Failed {
            error: bound_error(message),
        },
        started,
    )
}

pub(super) fn mcp_empty_terminal(
    status: ToolExecutionStatus,
    started: Instant,
) -> ToolExecutionResult {
    ToolExecutionResult {
        deliveries: Vec::new(),
        status,
        content: Vec::new(),
        duration_ms: duration_ms(started),
        exit_code: None,
        artifacts: Vec::new(),
        truncation: None,
        workflow: None,
        managed_output: None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use base64::Engine as _;
    use rmcp::model::{CallToolResult, ContentBlock};

    use super::{mcp_empty_terminal, translate_result};
    use crate::tools::mcp::test_context::{NoProgress, context, runtime};
    use crate::tools::types::{
        ManagedOutputContinuation, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
    };

    fn image_block(bytes: usize) -> ContentBlock {
        ContentBlock::image(
            base64::engine::general_purpose::STANDARD.encode(vec![b'i'; bytes]),
            "image/png",
        )
    }

    fn content_kinds(content: &[ToolResultContent]) -> Vec<&'static str> {
        content
            .iter()
            .map(|content| match content {
                ToolResultContent::Text(_) => "text",
                ToolResultContent::Json { .. } => "json",
                ToolResultContent::File(_) => "file",
                ToolResultContent::Image(_) => "image",
            })
            .collect()
    }

    #[tokio::test]
    async fn seventeen_remote_saves_survive_reopen_without_a_client() {
        use std::io::Read as _;
        let (_dir, runtime) = runtime("conv_370df53a-f449-7a5c-a084-a1da3142d1bb");
        let context = context(&runtime, None, &NoProgress);
        let body = "文".repeat(25_000);
        let mut paths = Vec::new();
        for index in 0..17 {
            let call = CallToolResult::success(vec![
                ContentBlock::text(format!("result-{index}")),
                ContentBlock::text(body.clone()),
            ]);
            let result = super::translate_remote_result(
                call,
                &context,
                Instant::now(),
                &crate::credentials::SourceCredentials::default(),
            )
            .await;
            assert_eq!(result.status, ToolExecutionStatus::Success);
            let Some(ManagedOutputContinuation::Complete { locator }) =
                result.managed_output.as_deref()
            else {
                panic!("result {index} missing a Session receipt: {result:?}");
            };
            assert!(crate::tools::managed_import::locator_at(locator).is_some());
            paths.push(locator.clone());
        }
        let reopened = super::ArtifactStore::new(
            runtime.conversation_id().clone(),
            runtime.artifacts().root(),
        )
        .unwrap();
        for (index, path) in paths.iter().enumerate() {
            let mut reader = crate::tools::capture::open(&reopened, path, &context.cancellation)
                .await
                .unwrap()
                .unwrap();
            let mut text = String::new();
            reader.read_to_string(&mut text).unwrap();
            assert_eq!(text, format!("result-{index}\n{body}"));
        }
    }

    #[tokio::test]
    async fn failed_session_save_preserves_the_remote_verdict_and_preview() {
        let (_dir, runtime) = runtime("conv_370df53a-f449-7a5c-a084-a1da3142d1bb");
        let context = context(&runtime, None, &NoProgress);
        let root = runtime.artifacts().root();
        std::fs::create_dir(root.join("artifact_1.owner")).unwrap();
        let call = CallToolResult::success(vec![ContentBlock::text("a".repeat(70_000))]);
        let result = super::translate_remote_result(
            call,
            &context,
            Instant::now(),
            &crate::credentials::SourceCredentials::default(),
        )
        .await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert!(matches!(
            result.managed_output.as_deref(),
            Some(ManagedOutputContinuation::Unavailable { .. })
        ));
        assert_eq!(result.truncation.unwrap().original_bytes, Some(70_000));
        assert!(!std::fs::read_dir(root).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("capture-")
        }));
    }

    #[test]
    fn programmatic_projection_preserves_values_above_the_model_preview() {
        use crate::tools::invocation::ProgrammaticResultContent;
        use serde_json::json;

        let (_directory, runtime) = runtime("conv_370df53a-f449-7a5c-a084-a1da3142d1bb");
        let value = json!({
            "large": "x".repeat(crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES * 2),
            "exact": [i64::MIN, u64::MAX],
            "values": [null, false, 0, [], {}],
        });
        let mut call =
            CallToolResult::success(vec![ContentBlock::text("{\"plain\":true}"), image_block(8)]);
        call.structured_content = Some(value.clone());
        let preview =
            translate_result(&call, &context(&runtime, None, &NoProgress), Instant::now());
        assert!(
            !preview
                .content
                .iter()
                .any(|part| matches!(part, ToolResultContent::Json { .. }))
        );
        let (result, (is_error, output)) = super::translate_programmatic(
            call,
            runtime.artifacts(),
            Instant::now(),
            1,
            &mut |_| panic!("in-budget value"),
        );
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(result.content, [] as [ToolResultContent; 0]);
        assert_eq!(is_error, Some(false));
        let ProgrammaticResultContent::Complete {
            structured_content,
            content,
        } = output
        else {
            panic!("expected complete projection");
        };
        assert_eq!(structured_content, Some(value));
        assert_eq!(content_kinds(&content), ["text", "image"]);
        assert!(
            matches!(&content[0], ToolResultContent::Text(text) if text.text == "{\"plain\":true}")
        );
    }

    #[test]
    fn programmatic_oversize_keeps_the_remote_verdict_and_offers_complete_text_to_managed_save() {
        use crate::tools::invocation::ProgrammaticResultContent;
        use rustx_code_mode_protocol::MAX_RECORD_BYTES;

        let (_directory, runtime) = runtime("conv_a4ce2648-cb1c-749c-ba38-42427add2a41");
        // Escaping counts against the encoded envelope, even when raw text fits.
        let text = "\"".repeat(MAX_RECORD_BYTES / 2);
        for is_error in [false, true] {
            let mut call = CallToolResult::success(vec![ContentBlock::text(&text)]);
            call.is_error = Some(is_error);
            let mut saved = String::new();
            let (result, (remote_error, output)) = super::translate_programmatic(
                call,
                runtime.artifacts(),
                Instant::now(),
                1,
                &mut |chunk| saved.push_str(chunk),
            );
            assert_eq!(remote_error, Some(is_error));
            assert_eq!(
                matches!(result.status, ToolExecutionStatus::Failed { .. }),
                is_error
            );
            let ProgrammaticResultContent::Referenced { original } = output else {
                panic!("expected the sealed MCP response")
            };
            let store = runtime.artifacts();
            let reader = crate::tools::ArtifactStore::open_owned_reader(
                store.root(),
                store.conversation_id(),
                &original.artifact_id,
            )
            .unwrap();
            let mut encoded = Vec::new();
            reader
                .stream_verified(|page| {
                    encoded.extend_from_slice(page);
                    Ok(())
                })
                .unwrap();
            let recovered: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
            assert_eq!(recovered["isError"], is_error);
            assert_eq!(recovered["content"][0]["text"], text);
            assert_eq!(saved, text);
            assert!(result.managed_output.is_none(), "no save receipt yet");
        }
    }

    #[test]
    fn mcp_call_result_decoder_preserves_explicit_null() {
        use rmcp::model::{ServerJsonRpcMessage, ServerResult};
        use serde_json::{Value, json};
        let null = json!({"structuredContent":null});
        let missing = json!({"content":[],"isError":false});
        for (result, expected) in [(null, Some(Value::Null)), (missing, None)] {
            assert_eq!(
                serde_json::from_value::<CallToolResult>(result.clone())
                    .unwrap()
                    .structured_content,
                expected
            );
            let wire =
                serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"result":result})).unwrap();
            let ServerJsonRpcMessage::Response(response) = serde_json::from_slice(&wire).unwrap()
            else {
                panic!("response");
            };
            let ServerResult::CallToolResult(call) = response.result else {
                panic!("complete call result");
            };
            assert_eq!(call.structured_content, expected);
        }
    }

    #[test]
    fn terminal_without_a_remote_result_preserves_uncertainty_and_exposes_no_locator() {
        let status = ToolExecutionStatus::OutcomeUnknown {
            detail: "lost correlated reply".into(),
        };
        let result = mcp_empty_terminal(status.clone(), Instant::now());
        assert_eq!(result.status, status);
        assert_eq!(result.content, [] as [ToolResultContent; 0]);
        assert!(result.managed_output.is_none());
    }

    /// Issue #240: `structuredContent` is arbitrary JSON at the adapter
    /// boundary and stays arbitrary JSON in the canonical projection.
    ///
    /// The canonical representation is deliberately untyped
    /// (`ToolResultContent::Json`): rustX projects the remote value
    /// verbatim and derives nothing from the tool's `outputSchema`. A scalar
    /// and an array are therefore ordinary values here, not shapes some
    /// object-only narrowing has to be taught about.
    #[test]
    fn mcp_structured_content_is_not_narrowed_to_a_json_object() {
        for value in [
            serde_json::json!(42),
            serde_json::json!([1, 2, 3]),
            serde_json::json!("text"),
            serde_json::json!(null),
            serde_json::json!({"nested": true}),
        ] {
            let (_directory, runtime) = runtime("conv_469d6f38-f702-7a09-ad3e-64df30fb0cab");
            let progress = NoProgress;
            let mut call = CallToolResult::success(Vec::new());
            call.structured_content = Some(value.clone());
            let result =
                translate_result(&call, &context(&runtime, None, &progress), Instant::now());

            assert_eq!(
                result.status,
                ToolExecutionStatus::Success,
                "structured content of shape {value} is accepted"
            );
            assert_eq!(content_kinds(&result.content), vec!["json"]);
            assert!(
                matches!(
                    result.content.first(),
                    Some(ToolResultContent::Json { value: projected }) if *projected == value
                ),
                "the remote value is projected verbatim: {:?}",
                result.content
            );
        }
    }

    /// Issue #240: the MCP 2026 complete result framing — a `resultType` of
    /// `complete` alongside both content and structured content — is
    /// translated as one ordinary successful tool result.
    #[test]
    fn mcp_2026_complete_result_framing_carries_content_and_structured_content() {
        let (_directory, runtime) = runtime("conv_882529ea-9e3c-7445-b7fb-e82d5d7aefa5");
        let progress = NoProgress;
        let value = serde_json::json!([1, 2, 3]);
        let call = CallToolResult::structured(value.clone());
        assert_eq!(
            call.result_type,
            Some(rmcp::model::ResultType::COMPLETE),
            "the fixture result carries the 2026 complete discriminator"
        );
        let result = translate_result(&call, &context(&runtime, None, &progress), Instant::now());

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(content_kinds(&result.content), vec!["text", "json"]);
        assert!(matches!(
            result.content.last(),
            Some(ToolResultContent::Json { value: projected }) if *projected == value
        ));
    }

    #[test]
    fn foreground_mcp_aggregate_budget_accepts_exact_text_image_boundary() {
        let (_directory, runtime) = runtime("conv_6b37ff56-9e45-76b6-ad53-720d83646781");
        let text_bytes = crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES;
        let image_bytes = crate::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES - text_bytes;
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![
                ContentBlock::text("t".repeat(text_bytes)),
                image_block(image_bytes),
            ]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert!(result.managed_output.is_none());
        assert!(matches!(
            result.content.first(),
            Some(ToolResultContent::Text(text)) if text.text.len() == text_bytes
        ));
        assert!(matches!(
            result.content.get(1),
            Some(ToolResultContent::Image(_))
        ));
    }

    #[test]
    fn foreground_images_have_a_separate_preview_budget_from_text_and_json() {
        let (_directory, runtime) = runtime("conv_9805c367-479f-7441-9652-ecd2ca778da1");
        let mut call = CallToolResult::success(vec![
            ContentBlock::text("t".repeat(8192)),
            image_block(100 * 1024),
            image_block(40 * 1024),
        ]);
        call.structured_content = Some(serde_json::json!({"payload": "x".repeat(1024)}));
        let result = translate_result(&call, &context(&runtime, None, &NoProgress), Instant::now());
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(
            content_kinds(&result.content),
            ["text", "image", "image", "json"]
        );
        assert!(result.truncation.is_none());
        assert!(result.managed_output.is_none());
    }

    fn assert_unavailable_no_save(
        result: &ToolExecutionResult,
        tool_output: &crate::tools::managed_output::ManagedToolOutput,
    ) {
        let Some(ManagedOutputContinuation::Unavailable { diagnostic }) =
            result.managed_output.as_deref()
        else {
            panic!("foreground overflow must settle Unavailable: {result:?}");
        };
        assert_eq!(
            diagnostic,
            "No eligible Execution Client was available to save a normalized text copy."
        );
        let projection = result.model_facing_projection();
        assert_eq!(result.artifacts.len(), 1);
        assert!(
            projection
                .as_text()
                .contains(result.artifacts[0].artifact_id.as_str())
        );
        assert!(!projection.as_text().contains("only record"));
        assert!(
            !projection.as_text().contains("Read or Grep"),
            "an unsaved result never promises file access: {}",
            projection.as_text()
        );
        let files: Vec<String> = std::fs::read_dir(tool_output.root().expect("output namespace"))
            .expect("output namespace")
            .filter_map(|entry| {
                entry
                    .ok()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
            })
            .collect();
        assert!(
            files.iter().all(|name| !name.starts_with("r-")),
            "no result spill may be created: {files:?}"
        );
        assert!(
            files.iter().all(|name| !name.starts_with("e-")),
            "no background execution output may be allocated: {files:?}"
        );
    }

    #[test]
    fn foreground_mcp_image_before_overflow_text_preserves_order_without_save() {
        let (_directory, runtime) = runtime("conv_9945bc63-c737-7640-a9af-ea113d6a24d1");
        let text = "B".repeat(crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES + 1);
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![image_block(1024), ContentBlock::text(text.clone())]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(content_kinds(&result.content), vec!["image", "text"]);
        assert!(matches!(
            &result.content[1],
            ToolResultContent::Text(text) if text.text.contains('B')
        ));
        assert!(
            result
                .truncation
                .as_ref()
                .is_some_and(|truncation| truncation.original_bytes == Some(text.len() as u64))
        );
        assert_unavailable_no_save(&result, runtime.tool_output());
    }

    #[test]
    fn foreground_mcp_text_image_text_overflow_preserves_order() {
        let (_directory, runtime) = runtime("conv_d6ae35e5-4186-71fd-a6e0-e4a88245fd6a");
        let first_bytes = crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES / 2;
        let second_bytes = crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES - first_bytes;
        let first = "A".repeat(first_bytes);
        let second = "B".repeat(second_bytes);
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![
                ContentBlock::text(first.clone()),
                image_block(1024),
                ContentBlock::text(second.clone()),
            ]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(
            content_kinds(&result.content),
            vec!["text", "image", "text"]
        );
        assert!(matches!(
            &result.content[0],
            ToolResultContent::Text(text) if text.text == first
        ));
        assert!(matches!(
            &result.content[2],
            ToolResultContent::Text(text) if text.text == second
        ));
        // The aggregate joined text crossed the bound once across two
        // fragments: original_bytes counts both blocks plus the separator.
        assert!(
            result
                .truncation
                .as_ref()
                .is_some_and(|truncation| truncation.original_bytes
                    == Some((first.len() + 1 + second.len()) as u64))
        );
        assert_unavailable_no_save(&result, runtime.tool_output());
    }

    #[test]
    fn foreground_mcp_text_image_overflow_text_image_preserves_order() {
        let (_directory, runtime) = runtime("conv_01c2f363-4cf5-771f-8ac3-361cd4d4e1c2");
        let first = "A".repeat(64);
        let second = "B".repeat(crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES + 1);
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![
                ContentBlock::text(first.clone()),
                image_block(1024),
                ContentBlock::text(second.clone()),
                image_block(1024),
            ]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(
            content_kinds(&result.content),
            vec!["text", "image", "text", "image"]
        );
        assert!(matches!(
            &result.content[0],
            ToolResultContent::Text(text) if text.text == first
        ));
        assert!(matches!(
            &result.content[2],
            ToolResultContent::Text(text) if text.text.contains('B')
        ));
        assert!(matches!(
            &result.content[1],
            ToolResultContent::Image(image) if image.artifact_id.as_str() == "artifact_1"
        ));
        assert!(matches!(
            &result.content[3],
            ToolResultContent::Image(image) if image.artifact_id.as_str() == "artifact_2"
        ));
        assert_unavailable_no_save(&result, runtime.tool_output());
    }

    #[test]
    fn foreground_mcp_text_overflow_keeps_late_image_in_order() {
        let (_directory, runtime) = runtime("conv_ae52e05c-bb61-7f6d-9baa-326b0908c733");
        let first = "A".repeat(crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES / 2);
        let second = "B".repeat(
            crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES
                - crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES / 2,
        );
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![
                ContentBlock::text(first.clone()),
                image_block(30 * 1024),
                ContentBlock::text(second.clone()),
                image_block(30 * 1024),
            ]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(
            content_kinds(&result.content),
            ["text", "image", "text", "image"]
        );
        assert!(matches!(
            &result.content[0],
            ToolResultContent::Text(text) if text.text == first
        ));
        assert!(matches!(
            &result.content[2],
            ToolResultContent::Text(text) if text.text == second
        ));
        assert!(matches!(
            &result.content[1],
            ToolResultContent::Image(image) if image.artifact_id.as_str() == "artifact_1"
        ));
        assert!(matches!(
            result.managed_output.as_deref(),
            Some(ManagedOutputContinuation::Unavailable { .. })
        ));
        assert!(
            !result
                .model_facing_projection()
                .as_text()
                .contains("Complete output:")
        );
    }

    #[test]
    fn foreground_mcp_original_is_independent_of_managed_output_open() {
        let (_directory, runtime) = runtime("conv_7d8a4876-dd29-7af8-bcf0-bcde5f8df913");
        runtime.tool_output().set_force_open_failures(true);
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![ContentBlock::text(
                "x".repeat(crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES + 1),
            )]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );
        assert_eq!(
            result.status,
            ToolExecutionStatus::Success,
            "the absent save binding must not rewrite a known success"
        );
        assert_unavailable_no_save(&result, runtime.tool_output());
        assert!(result.content.iter().any(|content| matches!(
            content,
            ToolResultContent::Text(text) if text.text.len() <= crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES
        )));
    }

    #[test]
    fn foreground_mcp_original_is_independent_of_managed_output_writes() {
        let (_directory, runtime) = runtime("conv_5c577666-2ed8-7539-b8a0-46670c5c6b54");
        runtime.tool_output().fail_writes_after(0);
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![ContentBlock::text(
                "x".repeat(crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES + 1),
            )]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_unavailable_no_save(&result, runtime.tool_output());
    }

    /// A remote `is_error` verdict is a known business failure: the absent
    /// save binding adds an `Unavailable` continuation but never rewrites
    /// the verdict.
    #[test]
    fn foreground_mcp_overflow_keeps_a_reported_remote_error() {
        let (_directory, runtime) = runtime("conv_3f9a2a40-6c51-7b32-9d5e-1a2b3c4d5e6f");
        let mut call = CallToolResult::success(vec![ContentBlock::text(
            "x".repeat(crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES + 1),
        )]);
        call.is_error = Some(true);
        let progress = NoProgress;
        let result = translate_result(&call, &context(&runtime, None, &progress), Instant::now());
        let ToolExecutionStatus::Failed { error } = &result.status else {
            panic!("a reported remote error must stay Failed: {result:?}");
        };
        assert!(error.contains("MCP tool reported an execution error"));
        assert_unavailable_no_save(&result, runtime.tool_output());
    }

    #[test]
    fn foreground_mcp_utf8_boundary_keeps_preview_valid() {
        let (_directory, runtime) = runtime("conv_92a48cd5-55c3-7bbe-871f-c113e2736868");
        let text = format!(
            "{}😀",
            "a".repeat(crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES - 1)
        );
        let expected_len = text.len();
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![ContentBlock::text(text)]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert!(result.content.iter().all(|content| match content {
            ToolResultContent::Text(text) => std::str::from_utf8(text.text.as_bytes()).is_ok(),
            _ => true,
        }));
        assert!(result.truncation.as_ref().is_some_and(|truncation| {
            truncation.truncated && truncation.original_bytes == Some(expected_len as u64)
        }));
        assert_unavailable_no_save(&result, runtime.tool_output());
    }

    /// Hundreds of large text blocks retain a shared bounded preview
    /// window, not one bounded capture per block: the summed display bytes
    /// cannot exceed the preview bound even though every block normalized
    /// through the aggregate capture.
    #[test]
    fn foreground_mcp_hundreds_of_large_text_blocks_stay_bounded() {
        let (_directory, runtime) = runtime("conv_4d8d0b8b-3d46-74b8-9e29-3c63f3d3f9a1");
        let blocks: Vec<ContentBlock> = (0..400)
            .map(|index| ContentBlock::text(format!("{index:04}-{}", "x".repeat(64 * 1024))))
            .collect();
        let normalized: u64 = blocks
            .iter()
            .map(|block| match block {
                ContentBlock::Text(text) => text.text.len() as u64,
                _ => 0,
            })
            .sum::<u64>()
            + 399;
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(blocks),
            &context(&runtime, None, &progress),
            Instant::now(),
        );

        assert_eq!(result.status, ToolExecutionStatus::Success);
        let retained: usize = result
            .content
            .iter()
            .filter_map(|content| match content {
                ToolResultContent::Text(text) => Some(text.text.len()),
                _ => None,
            })
            .sum();
        assert!(
            retained <= crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES,
            "retained display bytes are bounded by one shared preview window: {retained}"
        );
        assert!(
            result
                .truncation
                .as_ref()
                .is_some_and(|truncation| truncation.original_bytes == Some(normalized)),
            "every fragment and separator still counts in original_bytes"
        );
        assert_unavailable_no_save(&result, runtime.tool_output());
    }

    #[test]
    fn many_blocks_preserve_order_null_and_late_images_in_both_projections() {
        use crate::tools::invocation::ProgrammaticResultContent;
        let (_directory, runtime) = runtime("conv_7c1a5d2f-9f8c-7d5a-8b4e-3a2f1c0d9e8b");
        let mut blocks: Vec<_> = (0..super::PREVIEW_BLOCKS)
            .map(|index| ContentBlock::text(index.to_string()))
            .collect();
        blocks.extend([
            ContentBlock::text(""),
            image_block(42),
            ContentBlock::text("last"),
        ]);
        let mut call = CallToolResult::success(blocks);
        call.structured_content = Some(serde_json::Value::Null);
        let expected = serde_json::to_value(&call).unwrap();
        let foreground =
            translate_result(&call, &context(&runtime, None, &NoProgress), Instant::now());
        assert_eq!(foreground.status, ToolExecutionStatus::Success);
        assert_eq!(foreground.content.len(), super::PREVIEW_BLOCKS);
        assert!(foreground.truncation.as_ref().unwrap().truncated);
        let projection = foreground.model_facing_projection().as_text();
        assert!(projection.len() <= crate::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES);
        assert!(projection.contains(foreground.artifacts[0].artifact_id.as_str()));
        let (terminal, (_, output)) = super::translate_programmatic(
            call,
            runtime.artifacts(),
            Instant::now(),
            1,
            &mut |_| {},
        );
        let ProgrammaticResultContent::Referenced { original } = output else {
            panic!("missing complete result")
        };
        assert_eq!(terminal.status, ToolExecutionStatus::Success);
        for reference in [&foreground.artifacts[0], &original] {
            let bytes = runtime
                .artifacts()
                .read_bounded(&reference.artifact_id)
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn original_keeps_redacted_metadata_and_embedded_content() {
        let (_directory, runtime) = runtime("conv_3204b64d-9e57-73ce-91e1-d54f9c90a56b");
        let credentials = crate::credentials::SourceCredentials {
            literal_redactions: vec![crate::model::catalog::ResolvedCredential::new("sensitive")],
            ..Default::default()
        };
        let mut call = CallToolResult::success(vec![
            ContentBlock::embedded_text("fixture://text", "response: sensitive"),
            ContentBlock::audio("YQ==", "audio/wav"),
        ]);
        call.meta = Some(serde_json::from_value(serde_json::json!({"key":"sensitive"})).unwrap());
        let call = super::scrub_credentials(call, &credentials);
        let result = translate_result(&call, &context(&runtime, None, &NoProgress), Instant::now());
        assert_eq!(result.status, ToolExecutionStatus::Success);
        let bytes = runtime
            .artifacts()
            .read_bounded(&result.artifacts[0].artifact_id)
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["_meta"]["key"], "<redacted>");
        assert_eq!(
            value["content"][0]["resource"]["text"],
            "response: <redacted>"
        );
        assert_eq!(value["content"][1]["data"], "YQ==");
    }

    #[test]
    fn late_invalid_image_and_original_storage_failure_are_explicit() {
        let (_directory, runtime) = runtime("conv_7c1a5d2f-9f8c-7d5a-8b4e-3a2f1c0d9e8b");
        let mut blocks = vec![ContentBlock::text(""); super::PREVIEW_BLOCKS];
        blocks.push(ContentBlock::image("%%%", "image/png"));
        let ctx = context(&runtime, None, &NoProgress);
        let invalid = translate_result(&CallToolResult::success(blocks), &ctx, Instant::now());
        assert!(
            matches!(invalid.status, ToolExecutionStatus::Failed { error } if error.contains("invalid MCP image"))
        );
        assert_eq!(invalid.artifacts, [] as [crate::message::FileReference; 0]);
        std::fs::create_dir(runtime.artifacts().root().join("artifact_1.bin")).unwrap();
        let call = CallToolResult::success(vec![ContentBlock::text(""); super::PREVIEW_BLOCKS + 1]);
        let failed = translate_result(&call, &ctx, Instant::now());
        assert!(
            matches!(failed.status, ToolExecutionStatus::Failed { error } if error.contains("original result storage failed"))
        );
        assert_eq!(failed.artifacts, [] as [crate::message::FileReference; 0]);
    }

    /// Empty blocks after the shared preview window is exhausted are skipped
    /// rather than retained as pending items, so a legitimately overflowing
    /// result keeps its Success verdict instead of tripping the block cap.
    #[test]
    fn foreground_mcp_empty_blocks_after_exhaustion_never_spill_the_cap() {
        let (_directory, runtime) = runtime("conv_2e9f4a6d-1b7c-7e3f-9a8d-5c6b7a8f9e0d");
        let mut blocks = vec![ContentBlock::text(
            "x".repeat(crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES + 1),
        )];
        blocks.extend((0..3000).map(|_| ContentBlock::text("")));
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(blocks),
            &context(&runtime, None, &progress),
            Instant::now(),
        );

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_unavailable_no_save(&result, runtime.tool_output());
    }

    #[test]
    fn omitted_image_is_recoverable_and_a_later_fitting_image_stays_visible() {
        let (_directory, runtime) = runtime("conv_6f3e2c1a-8d5b-7c9a-b7e6-f5d4c3b2a190");
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![
                image_block(40 * 1024),
                image_block(super::ARTIFACT_INLINE_MAX),
                image_block(1024),
            ]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert!(result.truncation.is_some());
        assert_eq!(result.artifacts.len(), 1);
        assert_eq!(content_kinds(&result.content), vec!["image", "image"]);
        assert!(matches!(
            result.content.first(),
            Some(ToolResultContent::Image(image)) if image.artifact_id.as_str() == "artifact_1"
        ));
        assert!(matches!(
            result.content.get(1),
            Some(ToolResultContent::Image(image)) if image.artifact_id.as_str() == "artifact_2"
        ));
    }

    #[test]
    fn foreground_mcp_invalid_base64_image_is_unsupported() {
        let (_directory, runtime) = runtime("conv_1a2b3c4d-5e6f-7a7b-8c9d-0e1f2a3b4c5d");
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![ContentBlock::image("!!!".to_owned(), "image/png")]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );

        let ToolExecutionStatus::Failed { error } = &result.status else {
            panic!("invalid Base64 image data must fail explicitly: {result:?}");
        };
        assert!(error.contains("invalid MCP image data"));
    }

    /// Legal Base64 padding is the only slack allowed between the encoded
    /// pre-check and the decoded debit: a payload that fits only with full
    /// padding is decoded and retained, not refused early.
    #[test]
    fn foreground_mcp_image_legal_padding_fits_the_aggregate_budget() {
        let (_directory, runtime) = runtime("conv_9f8e7d6c-5b4a-73f2-a1b0-c9d8e7f6a5b4");
        let image_bytes = 30 * 1024 + 1;
        let data = base64::engine::general_purpose::STANDARD.encode(vec![b'i'; image_bytes]);
        assert!(data.ends_with("=="), "the fixture uses legal padding");
        let progress = NoProgress;
        let result = translate_result(
            &CallToolResult::success(vec![
                image_block(33 * 1024),
                ContentBlock::image(data, "image/png"),
            ]),
            &context(&runtime, None, &progress),
            Instant::now(),
        );

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(content_kinds(&result.content), vec!["image", "image"]);
    }

    /// Structured content under the preview bound is retained verbatim as
    /// `Json`; once the normalized serialized form crosses the bound only
    /// its bounded preview survives and the upstream value is released.
    #[test]
    fn foreground_mcp_json_verbatim_under_preview_and_previewed_over() {
        for (padding, expected) in [
            (512usize, "json"),
            (
                crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES,
                "text",
            ),
        ] {
            let (_directory, runtime) = runtime("conv_3c4d5e6f-7a8b-7c9d-b0e1-f2a3b4c5d6e7");
            let mut call = CallToolResult::success(Vec::new());
            call.structured_content = Some(serde_json::json!({"payload": "x".repeat(padding)}));
            let progress = NoProgress;
            let result =
                translate_result(&call, &context(&runtime, None, &progress), Instant::now());

            assert_eq!(result.status, ToolExecutionStatus::Success);
            if expected == "json" {
                assert_eq!(content_kinds(&result.content), vec!["json"]);
                assert!(result.managed_output.is_none());
            } else {
                assert_eq!(content_kinds(&result.content), vec!["text"]);
                assert_unavailable_no_save(&result, runtime.tool_output());
            }
        }
    }

    /// Structured content crossing the bound after earlier text blocks is
    /// rendered into the shared preview window at its own position: the
    /// JSON preview follows the retained text, ordered by the result.
    #[test]
    fn foreground_mcp_overflowing_json_keeps_position_after_text() {
        let (_directory, runtime) = runtime("conv_8b7c6d5e-4f3a-72b1-90c8-d7e6f5a4b3c2");
        let text = "T".repeat(1024);
        let mut call =
            CallToolResult::success(vec![ContentBlock::text(text.clone()), image_block(64)]);
        call.structured_content = Some(serde_json::json!({
            "payload": "x".repeat(crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES)
        }));
        let progress = NoProgress;
        let result = translate_result(&call, &context(&runtime, None, &progress), Instant::now());

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(
            content_kinds(&result.content),
            vec!["text", "image", "text"]
        );
        assert!(matches!(
            &result.content[0],
            ToolResultContent::Text(content) if content.text == text
        ));
        assert!(matches!(
            &result.content[2],
            ToolResultContent::Text(content)
                if content.text.contains("payload") && content.text.contains("truncated")
        ));
        assert!(
            !result
                .content
                .iter()
                .any(|content| matches!(content, ToolResultContent::Json { .. })),
            "an overflowing result never retains the upstream value"
        );
        assert_unavailable_no_save(&result, runtime.tool_output());
    }

    /// The raw-Json gate accounts for the COMPLETE normalized total, not
    /// only the serialization itself: an exact-boundary text prefix plus a
    /// tiny structured value already overflows through the separator, so the
    /// JSON becomes a bounded candidate — never a verbatim `Json`.
    #[test]
    fn foreground_mcp_json_gate_counts_preceding_text_and_separators() {
        let (_directory, runtime) = runtime("conv_2f1e0d9c-8b7a-7c6d-b5e4-f3a2b1c0d9e8");
        let preview = crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES;
        let mut call = CallToolResult::success(vec![ContentBlock::text("t".repeat(preview))]);
        call.structured_content = Some(serde_json::json!("later"));
        let serialized = serde_json::to_vec(&serde_json::json!("later"))
            .expect("JSON")
            .len() as u64;
        let progress = NoProgress;
        let result = translate_result(&call, &context(&runtime, None, &progress), Instant::now());

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(content_kinds(&result.content), vec!["text"]);
        assert!(
            result.truncation.as_ref().is_some_and(
                |truncation| truncation.original_bytes == Some(preview as u64 + 1 + serialized)
            ),
            "original_bytes counts the prefix, separator, and JSON serialization"
        );
        assert_unavailable_no_save(&result, runtime.tool_output());
    }

    /// Two short texts can leave textual window for a small serialized JSON
    /// while the separators still push the combined normalized total over
    /// the preview bound: the JSON is projected as its bounded `Text`
    /// candidate, not retained verbatim.
    #[test]
    fn foreground_mcp_json_projects_bounded_text_when_separators_push_over() {
        let (_directory, runtime) = runtime("conv_9d8c7b6a-5f4e-7d3c-a2b1-e0f9d8c7b6a5");
        let preview = crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES;
        let first = "a".repeat(preview - 8);
        let mut call = CallToolResult::success(vec![
            ContentBlock::text(first.clone()),
            ContentBlock::text("bb"),
        ]);
        call.structured_content = Some(serde_json::json!("ccc"));
        let progress = NoProgress;
        let result = translate_result(&call, &context(&runtime, None, &progress), Instant::now());

        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_eq!(content_kinds(&result.content), vec!["text", "text", "text"]);
        assert!(matches!(
            &result.content[0],
            ToolResultContent::Text(content) if content.text == first
        ));
        assert!(matches!(
            &result.content[2],
            ToolResultContent::Text(content) if content.text == "\"ccc\""
        ));
        assert!(
            result
                .truncation
                .as_ref()
                .is_some_and(|truncation| truncation.original_bytes == Some(preview as u64 + 1))
        );
        assert_unavailable_no_save(&result, runtime.tool_output());
    }
}

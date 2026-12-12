//! Standard read-only MCP Resource requests on the existing invocation owner.

use std::time::Instant;

use base64::Engine as _;
use rmcp::model::{
    ClientRequest, ListResourceTemplatesRequest, ListResourcesRequest, PaginatedRequestParams,
    ReadResourceRequest, ReadResourceRequestParams, ResourceContents, ServerResult,
};

use crate::tools::executor::ToolExecutionContext;
use crate::tools::types::{
    ToolCancellationPhase, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
};

use super::outcome::{McpPhysicalOutcome, McpResponseOutcome, post_dispatch_cancellation_status};
use super::request::McpRequestOwnership;
use super::result::{failed_mcp, mcp_empty_terminal, write_artifact};
use super::{McpConnection, McpServerRuntime, bound_error};

const MAX_CURSOR_BYTES: usize = 4096;
const MAX_URI_BYTES: usize = 8192;
const MAX_PAGE_ITEMS: usize = 256;
const MAX_METADATA_BYTES: usize = 16 * 1024;
const RESOURCE_PREVIEW_BLOCKS: usize = 64;
pub(super) const MAX_RESOURCE_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_BLOB_BYTES: usize = 8 * 1024 * 1024;

/// Exactly one protocol page or resource read. No operation traverses pages or replays.
#[derive(Debug, Clone)]
pub(crate) enum McpResourceOperation {
    List { cursor: Option<String> },
    Templates { cursor: Option<String> },
    Read { uri: String },
}

impl McpResourceOperation {
    fn method(&self) -> &'static str {
        match self {
            Self::List { .. } => "resources/list",
            Self::Templates { .. } => "resources/templates/list",
            Self::Read { .. } => "resources/read",
        }
    }

    fn request(&self) -> Result<ClientRequest, &'static str> {
        match self {
            Self::List { cursor } | Self::Templates { cursor } => {
                validate_cursor(cursor.as_deref())?;
                let mut params = PaginatedRequestParams::default();
                params.cursor.clone_from(cursor);
                Ok(match self {
                    Self::List { .. } => ClientRequest::ListResourcesRequest(
                        ListResourcesRequest::with_param(params),
                    ),
                    _ => ClientRequest::ListResourceTemplatesRequest(
                        ListResourceTemplatesRequest::with_param(params),
                    ),
                })
            }
            Self::Read { uri } => {
                if uri.is_empty() || uri.len() > MAX_URI_BYTES {
                    return Err("MCP resource URI must contain 1 to 8192 bytes");
                }
                // The URI belongs exclusively to this peer. No filesystem or URL API sees it.
                Ok(ClientRequest::ReadResourceRequest(
                    ReadResourceRequest::new(ReadResourceRequestParams::new(uri.clone())),
                ))
            }
        }
    }
}

impl McpConnection {
    /// Resolves the transport once, verifies its own negotiated capability,
    /// and sends exactly one request through the shared physical request owner.
    pub(crate) async fn resource_request(
        &self,
        operation: McpResourceOperation,
        context: &ToolExecutionContext<'_>,
    ) -> ToolExecutionResult {
        let started = Instant::now();
        let request = match operation.request() {
            Ok(request) => request,
            Err(error) => return failed_mcp(error, started),
        };
        if context.cancellation.is_cancelled() {
            return cancelled(context, started);
        }
        let transport = match self.validate_resources(&context.cancellation).await {
            Ok(transport) => transport,
            Err(_) if context.cancellation.is_cancelled() => return cancelled(context, started),
            Err(error @ super::McpError::Unsupported(_)) => {
                let mut result = failed_mcp(&error.to_string(), started);
                result.content.push(ToolResultContent::Json {
                    value: serde_json::json!({"error": {"code": "unsupported"}}),
                });
                return result;
            }
            Err(error) => return failed_mcp(&error.to_string(), started),
        };
        let runtime = transport.runtime();
        let outcome = runtime
            .dispatch_owned_request(
                request,
                McpRequestOwnership::resource(operation.method()),
                context,
                transport.generation(),
                started,
            )
            .await;
        let mut result = runtime
            .resource_outcome(
                outcome,
                &operation,
                context,
                transport.generation(),
                started,
            )
            .await;
        match &mut result.status {
            ToolExecutionStatus::Failed { error }
            | ToolExecutionStatus::OutcomeUnknown { detail: error } => {
                *error = bound_error(error);
            }
            _ => {}
        }
        result
    }
}

impl McpServerRuntime {
    async fn resource_outcome(
        &self,
        outcome: McpPhysicalOutcome,
        operation: &McpResourceOperation,
        context: &ToolExecutionContext<'_>,
        generation: u64,
        started: Instant,
    ) -> ToolExecutionResult {
        match outcome {
            McpPhysicalOutcome::RefusedByCancellation { .. } => cancelled(context, started),
            McpPhysicalOutcome::Refused { result, .. } => *result,
            McpPhysicalOutcome::CancelledPostFrontier { requested, .. } => mcp_empty_terminal(
                post_dispatch_cancellation_status(requested, &self.generation_tag(generation)),
                started,
            ),
            McpPhysicalOutcome::Observed { response, .. } => match response {
                McpResponseOutcome::Answered(answered) => match *answered {
                    Ok(response) => {
                        translate_resource_response(response, operation, context, started)
                    }
                    Err(rmcp::service::ServiceError::McpError(error)) => {
                        translate_resource_error(error, &self.credentials, started)
                    }
                    Err(error) => {
                        self.resource_unknown(
                            &super::diagnostics::service_error(&error, &self.credentials),
                            generation,
                            started,
                        )
                        .await
                    }
                },
                McpResponseOutcome::ChannelEnded => {
                    self.resource_unknown(
                        "response channel ended without a correlated reply",
                        generation,
                        started,
                    )
                    .await
                }
            },
        }
    }

    async fn resource_unknown(
        &self,
        error: &str,
        generation: u64,
        started: Instant,
    ) -> ToolExecutionResult {
        let detail = self.poisoned_protocol_violation().await.unwrap_or_else(|| {
            format!(
                "MCP resource request produced no correlated remote response ({}): {}",
                self.generation_tag(generation),
                error
            )
        });
        mcp_empty_terminal(
            ToolExecutionStatus::OutcomeUnknown {
                detail: bound_error(&detail),
            },
            started,
        )
    }
}

/// Redact source-owned secrets before any diagnostic or metadata bound can
/// split them. Only protocol error data is sanitized; successful remote JSON
/// keeps its ordinary data semantics, including keys named `artifactId`.
fn translate_resource_error(
    error: rmcp::ErrorData,
    credentials: &crate::credentials::SourceCredentials,
    started: Instant,
) -> ToolExecutionResult {
    let error = super::diagnostics::protocol_error(error, credentials);
    let mut result = failed_mcp(&error.to_string(), started);
    let data = error
        .data
        .filter(|value| bounded_json(value, MAX_METADATA_BYTES).is_ok());
    result.content.push(ToolResultContent::Json {
        value: serde_json::json!({
            "error": {"code": error.code, "message": bound_error(&error.message), "data": data}
        }),
    });
    result
}

fn cancelled(context: &ToolExecutionContext<'_>, started: Instant) -> ToolExecutionResult {
    mcp_empty_terminal(
        ToolExecutionStatus::Cancelled {
            reason: context.cancellation.reason(),
            phase: ToolCancellationPhase::DuringExecution,
        },
        started,
    )
}

fn validate_cursor(cursor: Option<&str>) -> Result<(), &'static str> {
    if cursor.is_some_and(|cursor| cursor.is_empty() || cursor.len() > MAX_CURSOR_BYTES) {
        Err("MCP resource cursor must contain 1 to 4096 bytes")
    } else {
        Ok(())
    }
}

fn translate_resource_response(
    response: ServerResult,
    operation: &McpResourceOperation,
    context: &ToolExecutionContext<'_>,
    started: Instant,
) -> ToolExecutionResult {
    let result = match (operation, response) {
        (McpResourceOperation::List { cursor }, ServerResult::ListResourcesResult(page)) => {
            resource_page(
                page.resources.len(),
                cursor.as_deref(),
                page.next_cursor.as_deref(),
                &page,
            )
        }
        (
            McpResourceOperation::Templates { cursor },
            ServerResult::ListResourceTemplatesResult(page),
        ) => resource_page(
            page.resource_templates.len(),
            cursor.as_deref(),
            page.next_cursor.as_deref(),
            &page,
        ),
        (McpResourceOperation::Read { .. }, ServerResult::ReadResourceResult(page)) => {
            return match translate_resource_page(&page, context, started) {
                Ok(result) => result,
                Err(error) => failed_mcp(&error, started),
            };
        }
        _ => Err("unexpected MCP resource response".to_owned()),
    };
    match result {
        Ok(value) => {
            // Pages are already fully bounded. Preserve structured pagination
            // (including its opaque cursor) rather than truncating it as text.
            let mut result = mcp_empty_terminal(ToolExecutionStatus::Success, started);
            result.content.push(ToolResultContent::Json { value });
            result
        }
        Err(error) => failed_mcp(&error, started),
    }
}

fn resource_page<T: serde::Serialize>(
    count: usize,
    cursor: Option<&str>,
    next_cursor: Option<&str>,
    page: &T,
) -> Result<serde_json::Value, String> {
    if count > MAX_PAGE_ITEMS {
        return Err("MCP resource page exceeds the 256 descriptor limit".into());
    }
    validate_cursor(next_cursor).map_err(str::to_owned)?;
    if next_cursor.is_some() && next_cursor == cursor {
        return Err("MCP resource page returned the request cursor again".into());
    }
    bounded_json(page, crate::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES)?;
    serde_json::to_value(page).map_err(|error| error.to_string())
}

/// Count serialized bytes without allocating an unbounded second payload.
fn bounded_json<T: serde::Serialize>(value: &T, limit: usize) -> Result<(), String> {
    struct Counter {
        remaining: usize,
    }
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.remaining = self.remaining.checked_sub(bytes.len()).ok_or_else(|| {
                std::io::Error::other("MCP resource metadata or page exceeds its byte limit")
            })?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Counter { remaining: limit }, value).map_err(|error| error.to_string())
}

/// Validate the entire response before allocating identities. The index borrows
/// at most one preview page. Later blobs are validated one at a time and their
/// original base64 remains in the peer response until the result is sealed.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceDescriptor<'a> {
    uri: &'a str,
    mime_type: &'a Option<String>,
    #[serde(rename = "_meta")]
    meta: &'a Option<rmcp::model::MetaObject>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<usize>,
}

fn validate_resource_contents(
    contents: &[ResourceContents],
) -> Result<Vec<ResourceDescriptor<'_>>, String> {
    let mut remaining = MAX_RESOURCE_BYTES;
    let mut preview = Vec::with_capacity(contents.len().min(RESOURCE_PREVIEW_BLOCKS));
    for content in contents {
        let (uri, mime_type, meta, text, blob) = match content {
            ResourceContents::TextResourceContents {
                uri,
                mime_type,
                meta,
                text,
            } => (uri, mime_type, meta, Some(text.as_str()), None),
            ResourceContents::BlobResourceContents {
                uri,
                mime_type,
                meta,
                blob,
            } => (uri, mime_type, meta, None, Some(blob)),
            _ => return Err("unsupported MCP resource content variant".into()),
        };
        if uri.len() > MAX_URI_BYTES {
            return Err("MCP resource content URI exceeds its byte limit".into());
        }
        bounded_json(&(mime_type, meta), MAX_METADATA_BYTES)?;
        let size = if let Some(blob) = blob {
            if blob.len() > MAX_BLOB_BYTES.div_ceil(3) * 4 {
                return Err("MCP resource blob exceeds the decoded byte limit".into());
            }
            let padding = if blob.ends_with("==") {
                2
            } else {
                usize::from(blob.ends_with('='))
            };
            let decoded = (blob.len() / 4 * 3).saturating_sub(padding);
            if decoded > MAX_BLOB_BYTES {
                return Err("MCP resource blob exceeds the decoded byte limit".into());
            }
            if decoded > remaining {
                return Err("MCP resource contents exceed the aggregate byte limit".into());
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(blob)
                .map_err(|error| format!("invalid MCP resource blob: {error}"))?;
            if bytes.len() > MAX_BLOB_BYTES {
                return Err("MCP resource blob exceeds the decoded byte limit".into());
            }
            Some(bytes.len())
        } else {
            None
        };
        remaining = remaining
            .checked_sub(size.unwrap_or_else(|| text.map_or(0, str::len)))
            .ok_or("MCP resource contents exceed the aggregate byte limit")?;
        if preview.len() < RESOURCE_PREVIEW_BLOCKS {
            preview.push(ResourceDescriptor {
                uri,
                mime_type,
                meta,
                text,
                size,
            });
        }
    }
    Ok(preview)
}

#[derive(serde::Serialize)]
struct ResourceResult<'a, T> {
    contents: &'a [T],
}

fn translate_resource_page(
    page: &rmcp::model::ReadResourceResult,
    context: &ToolExecutionContext<'_>,
    started: Instant,
) -> Result<ToolExecutionResult, String> {
    use crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES;
    use crate::tools::output::{TextPreviewCapture, ToolOutputWriter};
    use crate::tools::types::TruncationState;
    let contents = &page.contents;
    let descriptors = validate_resource_contents(contents)?;
    let mut capture = TextPreviewCapture::new(FOREGROUND_TOOL_RESULT_PREVIEW_BYTES);
    let mut writer = ToolOutputWriter::over_sink(|text| {
        capture.push(text);
        Ok(())
    });
    serde_json::to_writer(
        &mut writer,
        &ResourceResult {
            contents: &descriptors,
        },
    )
    .map_err(|error| error.to_string())?;
    writer.finish()?;
    let (preview, truncated) = capture.finish();
    let mut result = mcp_empty_terminal(ToolExecutionStatus::Success, started);
    result.content.push(if truncated {
        ToolResultContent::Text(crate::message::content::TextBlock { text: preview })
    } else {
        ToolResultContent::Json {
            value: serde_json::from_str(&preview).map_err(|error| error.to_string())?,
        }
    });
    let mut omitted = truncated
        || descriptors.len() < contents.len()
        || page.meta.is_some()
        || page.ttl_ms.is_some()
        || page.cache_scope.is_some();
    let mut ref_bytes = FOREGROUND_TOOL_RESULT_PREVIEW_BYTES;
    for (descriptor, content) in descriptors.iter().zip(contents) {
        let ResourceContents::BlobResourceContents { blob, .. } = content else {
            continue;
        };
        let Some(remaining) = ref_bytes.checked_sub(
            descriptor.uri.len() + descriptor.mime_type.as_ref().map_or(0, String::len),
        ) else {
            omitted = true;
            break;
        };
        ref_bytes = remaining;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(blob)
            .map_err(|error| format!("invalid MCP resource blob: {error}"))?;
        let artifact_id = match write_artifact(context.artifacts, &bytes) {
            Ok(id) => id,
            Err(error) => {
                result.status = ToolExecutionStatus::Failed {
                    error: bound_error(&format!("MCP resource artifact storage failed: {error}")),
                };
                return Ok(result);
            }
        };
        result
            .artifacts
            .push(crate::message::content::FileReference {
                artifact_id,
                name: Some(descriptor.uri.to_owned()),
                mime_type: descriptor.mime_type.clone(),
                description: Some(format!("MCP resource content ({} bytes)", bytes.len())),
            });
    }
    if omitted {
        let original = crate::tools::artifacts::result_json(
            context.artifacts,
            "mcp-resource.json",
            |writer| serde_json::to_writer(writer, page).map_err(std::io::Error::other),
        )
        .map_err(|error| format!("MCP resource original storage failed: {error}"))?;
        result.artifacts.insert(0, original);
        result.truncation = Some(TruncationState {
            truncated: true,
            original_bytes: None,
        });
    }
    Ok(result)
}

/// Exercise the real Resource adapter while testing another runtime owner's
/// integration without a second transport fixture or production API.
#[cfg(all(test, feature = "mcp-fixture"))]
pub(crate) fn translate_fixture_resource(
    uri: &str,
    context: &ToolExecutionContext<'_>,
) -> ToolExecutionResult {
    let page = super::fixture::resources::ResourceFixtureState::contents(
        ReadResourceRequestParams::new(uri),
    )
    .expect("known fixture resource");
    translate_resource_response(
        ServerResult::ReadResourceResult(page),
        &McpResourceOperation::Read {
            uri: uri.to_owned(),
        },
        context,
        Instant::now(),
    )
}

#[cfg(all(test, feature = "mcp-fixture"))]
mod tests;

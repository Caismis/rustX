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

const MAX_METADATA_BYTES: usize = 16 * 1024;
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
                if uri.is_empty() {
                    return Err("MCP resource URI must not be empty");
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

fn translate_resource_response(
    response: ServerResult,
    operation: &McpResourceOperation,
    context: &ToolExecutionContext<'_>,
    started: Instant,
) -> ToolExecutionResult {
    let translated = match (operation, response) {
        (McpResourceOperation::List { .. }, ServerResult::ListResourcesResult(page)) => {
            project_page(&page, &page, context, started)
        }
        (
            McpResourceOperation::Templates { .. },
            ServerResult::ListResourceTemplatesResult(page),
        ) => project_page(&page, &page, context, started),
        (McpResourceOperation::Read { .. }, ServerResult::ReadResourceResult(page)) => {
            translate_resource_page(&page, context, started)
        }
        _ => Err("unexpected MCP resource response".to_owned()),
    };
    translated.unwrap_or_else(|error| failed_mcp(&error, started))
}

fn original_page(
    page: &impl serde::Serialize,
    context: &ToolExecutionContext<'_>,
) -> Result<crate::message::content::FileReference, String> {
    let mut file =
        crate::tools::artifacts::result_json(context.artifacts, "mcp-resource.json", |writer| {
            serde_json::to_writer(writer, page).map_err(std::io::Error::other)
        })
        .map_err(|error| format!("MCP resource received but original storage failed: {error}"))?;
    file.description = Some("Complete MCP resource response".into());
    Ok(file)
}

fn programmatic_page(
    page: &impl serde::Serialize,
) -> Result<crate::tools::invocation::ProgrammaticResultContent, String> {
    Ok(
        crate::tools::invocation::ProgrammaticResultContent::Complete {
            structured_content: Some(
                serde_json::to_value(page).map_err(|error| error.to_string())?,
            ),
            content: Vec::new(),
        },
    )
}

fn project_page(
    page: &impl serde::Serialize,
    display: &impl serde::Serialize,
    context: &ToolExecutionContext<'_>,
    started: Instant,
) -> Result<ToolExecutionResult, String> {
    use crate::tools::limits::FOREGROUND_TOOL_RESULT_PREVIEW_BYTES;
    use crate::tools::output::{TextPreviewCapture, ToolOutputWriter};
    use crate::tools::types::{ManagedOutputContinuation, TruncationState};
    let mut result = mcp_empty_terminal(ToolExecutionStatus::Success, started);
    if let Some(output) = context.programmatic_output {
        output.publish(None, programmatic_page(page)?);
        return Ok(result);
    }
    let mut capture = TextPreviewCapture::new(FOREGROUND_TOOL_RESULT_PREVIEW_BYTES);
    let mut writer = ToolOutputWriter::over_sink(|text| {
        capture.push(text);
        Ok(())
    });
    serde_json::to_writer(&mut writer, display).map_err(|error| error.to_string())?;
    writer.finish()?;
    let total = capture.total();
    let (preview, truncated) = capture.finish();
    if truncated {
        result.content.push(ToolResultContent::Text(
            crate::message::content::TextBlock { text: preview },
        ));
        result.truncation = Some(TruncationState {
            truncated: true,
            original_bytes: Some(total),
        });
        match original_page(page, context) {
            Ok(original) => result.artifacts.push(original),
            Err(error) => {
                result.managed_output = Some(Box::new(ManagedOutputContinuation::Unavailable {
                    diagnostic: bound_error(&error),
                }));
            }
        }
    } else {
        result.content.push(ToolResultContent::Json {
            value: serde_json::to_value(display).map_err(|error| error.to_string())?,
        });
    }
    Ok(result)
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

/// Text blocks retain their native shape. Binary data is decoded to files for
/// direct use, and only its descriptor enters the model's text preview.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum ResourceDescriptor<'a> {
    Text(&'a ResourceContents),
    Binary {
        uri: &'a str,
        #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
        mime_type: &'a Option<String>,
        #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
        meta: &'a Option<rmcp::model::MetaObject>,
        size: usize,
    },
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourcePreview<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    result_type: &'a Option<rmcp::model::ResultType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttl_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_scope: &'a Option<rmcp::model::CacheScope>,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    meta: &'a Option<rmcp::model::MetaObject>,
    contents: Vec<ResourceDescriptor<'a>>,
}

/// Validate every blob before reserving the first artifact identity. Decode
/// into a sink here so validation never retains a second response body.
fn validate_resource_contents(
    contents: &[ResourceContents],
) -> Result<Vec<ResourceDescriptor<'_>>, String> {
    let mut remaining = MAX_RESOURCE_BYTES;
    let mut descriptors = Vec::with_capacity(contents.len());
    for content in contents {
        let (descriptor, bytes) = match content {
            ResourceContents::TextResourceContents { text, .. } => {
                (ResourceDescriptor::Text(content), text.len())
            }
            ResourceContents::BlobResourceContents {
                uri,
                mime_type,
                meta,
                blob,
            } => {
                if blob.len() > MAX_BLOB_BYTES.div_ceil(3) * 4 {
                    return Err("MCP resource blob exceeds the decoded byte limit".into());
                }
                let mut decoder = base64::read::DecoderReader::new(
                    blob.as_bytes(),
                    &base64::engine::general_purpose::STANDARD,
                );
                let size = std::io::copy(&mut decoder, &mut std::io::sink())
                    .map_err(|error| format!("invalid MCP resource blob: {error}"))?;
                let size = usize::try_from(size).map_err(|error| error.to_string())?;
                if size > MAX_BLOB_BYTES {
                    return Err("MCP resource blob exceeds the decoded byte limit".into());
                }
                (
                    ResourceDescriptor::Binary {
                        uri,
                        mime_type,
                        meta,
                        size,
                    },
                    size,
                )
            }
            _ => return Err("unsupported MCP resource content variant".into()),
        };
        remaining = remaining
            .checked_sub(bytes)
            .ok_or("MCP resource contents exceed the aggregate byte limit")?;
        descriptors.push(descriptor);
    }
    Ok(descriptors)
}

fn translate_resource_page(
    page: &rmcp::model::ReadResourceResult,
    context: &ToolExecutionContext<'_>,
    started: Instant,
) -> Result<ToolExecutionResult, String> {
    let display = ResourcePreview {
        result_type: &page.result_type,
        ttl_ms: page.ttl_ms,
        cache_scope: &page.cache_scope,
        meta: &page.meta,
        contents: validate_resource_contents(&page.contents)?,
    };
    if context.programmatic_output.is_some() {
        return project_page(page, &display, context, started);
    }
    let mut files = Vec::new();
    for content in &page.contents {
        let ResourceContents::BlobResourceContents {
            uri,
            mime_type,
            blob,
            ..
        } = content
        else {
            continue;
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(blob)
            .map_err(|error| format!("invalid MCP resource blob: {error}"))?;
        let artifact_id = match write_artifact(context.artifacts, &bytes) {
            Ok(id) => id,
            Err(error) => {
                let mut result = failed_mcp(
                    &format!("MCP resource received but artifact storage failed: {error}"),
                    started,
                );
                result.artifacts = files;
                return Ok(result);
            }
        };
        files.push(crate::message::content::FileReference {
            artifact_id,
            name: Some(uri.clone()),
            mime_type: mime_type.clone(),
            description: Some(format!("MCP resource content ({} bytes)", bytes.len())),
        });
    }
    let mut result = project_page(page, &display, context, started)?;
    result.artifacts.extend(files);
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

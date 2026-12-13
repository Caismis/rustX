//! Typed projection of canonical message and Tool content.
//!
//! This is the positive allowlist #364 replaces blanket redaction with.
//! Every function here names the canonical fields it copies, and a canonical
//! type that grows a new field does not silently start crossing the
//! boundary: the match arm has to be written.
//!
//! What crosses: canonical User, Assistant and Tool content the model itself
//! saw — text, reasoning text, refusals, structured Tool arguments and
//! results, and durable artifact references.
//!
//! What never crosses: provider continuation state (opaque provider-internal
//! resumption data with no inspection value), and every value that is not
//! reached by an explicit arm below.

use super::bounds::{TRACE_DETAIL_BLOCKS, TraceJson, TraceText, identity_fits};
use crate::observation::trace::{TraceArtifact, TraceContentBlock, TraceToolOutcome};
use rustx_types::message::content::{FileReference, ImageReference};
use rustx_types::message::types::{
    AssistantContentBlock, ToolMessageBlock, UserContentBlock, UserSource,
};
use rustx_types::tools::types::{ToolExecutionResult, ToolExecutionStatus, ToolResultContent};

/// The provenance namespace of one canonical User message.
///
/// Only the namespace crosses; an extension's internal identity and an
/// agent's routing details stay inside the runtime.
#[must_use]
pub const fn user_source_label(source: &UserSource) -> &'static str {
    match source {
        UserSource::Human => "human",
        UserSource::Agent { .. } => "agent",
        UserSource::Fleet => "fleet",
        UserSource::ExternalSystem => "external_system",
        UserSource::Runtime => "runtime",
        UserSource::Extension { .. } => "certified_extension",
    }
}

/// Projects an artifact reference without its storage location.
fn image_artifact(image: &ImageReference) -> TraceArtifact {
    TraceArtifact {
        artifact_id: image.artifact_id.clone(),
        image: true,
        name: None,
        mime_type: None,
    }
}

fn file_artifact(file: &FileReference) -> TraceArtifact {
    TraceArtifact {
        artifact_id: file.artifact_id.clone(),
        image: false,
        // Display metadata recorded by the producing Tool. It is a label, and
        // it never decides whether the artifact is an image: canonical block
        // type does that, so a file named `.png` stays a file.
        name: file.name.clone(),
        mime_type: file.mime_type.clone(),
    }
}

pub(super) struct InputProjection<'a> {
    pub images: Option<&'a rustx_types::model::images::ResolvedImages>,
}

impl InputProjection<'_> {
    fn text(&self, value: &str) -> TraceText {
        if self.images.is_some() {
            TraceText {
                text: value.to_owned(),
                truncated: false,
            }
        } else {
            TraceText::detail(value)
        }
    }

    fn image(&self, value: &ImageReference) -> TraceContentBlock {
        TraceContentBlock::Image {
            artifact: image_artifact(value),
            alt: value.alt.clone(),
            frozen_bytes: self
                .images
                .and_then(|images| images.get(&value.artifact_id))
                .map(|image| u32::try_from(image.len()).expect("bounded frozen image")),
        }
    }

    fn limit(&self) -> usize {
        if self.images.is_some() {
            usize::MAX
        } else {
            TRACE_DETAIL_BLOCKS
        }
    }

    fn admits_id(&self, id: &str) -> bool {
        self.images.is_some() || identity_fits(id)
    }

    pub(super) fn user(&self, content: &[UserContentBlock]) -> (Vec<TraceContentBlock>, bool) {
        let blocks: Vec<_> = content
            .iter()
            .take(self.limit())
            .filter_map(|block| match block {
                UserContentBlock::Text(value) => Some(TraceContentBlock::Text {
                    text: self.text(&value.text),
                }),
                UserContentBlock::Image(value) if self.admits_id(value.artifact_id.as_str()) => {
                    Some(self.image(value))
                }
                UserContentBlock::File(value) if self.admits_id(value.artifact_id.as_str()) => {
                    Some(TraceContentBlock::File {
                        artifact: file_artifact(value),
                        description: value.description.clone(),
                    })
                }
                UserContentBlock::UploadedFile(value) => Some(TraceContentBlock::Upload {
                    name: value.name.clone(),
                    batch_id: Some(value.batch_id.clone()),
                }),
                UserContentBlock::Image(_) | UserContentBlock::File(_) => None,
            })
            .collect();
        let truncated = blocks.len() < content.len();
        (blocks, truncated)
    }

    pub(super) fn assistant(
        &self,
        content: &[AssistantContentBlock],
    ) -> (Vec<TraceContentBlock>, bool) {
        let blocks: Vec<_> = content
            .iter()
            .take(self.limit())
            .filter_map(|block| match block {
                AssistantContentBlock::Text(value) => Some(TraceContentBlock::Text {
                    text: self.text(&value.text),
                }),
                AssistantContentBlock::Refusal(value) => Some(TraceContentBlock::Refusal {
                    text: self.text(&value.text),
                }),
                AssistantContentBlock::Reasoning(value) => Some(TraceContentBlock::Reasoning {
                    text: self.text(value.text.as_deref().unwrap_or_default()),
                    text_absent: value.text.is_none(),
                    has_provider_state: value.provider_state.is_some(),
                }),
                AssistantContentBlock::ToolCall(call)
                    if self.admits_id(call.id.as_str())
                        && self.admits_id(call.tool_id.as_str()) =>
                {
                    Some(TraceContentBlock::ToolCall {
                        call_id: call.id.clone(),
                        tool_id: call.tool_id.clone(),
                        name: call.name.clone(),
                        arguments: if self.images.is_some() {
                            TraceJson {
                                value: call.arguments.clone(),
                                truncated: false,
                            }
                        } else {
                            TraceJson::bounded(&call.arguments)
                        },
                    })
                }
                AssistantContentBlock::Image(value)
                    if self.admits_id(value.artifact_id.as_str()) =>
                {
                    Some(self.image(value))
                }
                AssistantContentBlock::ToolCall(_) | AssistantContentBlock::Image(_) => None,
            })
            .collect();
        let truncated = blocks.len() < content.len();
        (blocks, truncated)
    }

    pub(super) fn tool(
        &self,
        call_id: &rustx_types::runtime::identity::ToolCallId,
        tool_id: &rustx_types::runtime::identity::ToolId,
        result: &ToolExecutionResult,
    ) -> (Vec<TraceContentBlock>, bool, bool) {
        use rustx_types::tools::types::{ModelToolResultContent, ModelToolResultPart};
        if !self.admits_id(call_id.as_str()) || !self.admits_id(tool_id.as_str()) {
            return (Vec::new(), true, false);
        }
        let parts = match result.model_visible_content() {
            Ok(ModelToolResultContent::Text(text)) => vec![ModelToolResultPart::Text(text)],
            Ok(ModelToolResultContent::Parts(parts)) => parts,
            Err(_) => return (Vec::new(), false, true),
        };
        let truncated = parts.len() > self.limit();
        let mut blocks = Vec::new();
        for part in parts.into_iter().take(self.limit()) {
            let block = match part {
                ModelToolResultPart::Text(text) if self.images.is_some() => {
                    TraceContentBlock::Text {
                        text: TraceText {
                            text,
                            truncated: false,
                        },
                    }
                }
                ModelToolResultPart::Text(text) => TraceContentBlock::Text {
                    text: self.text(&text),
                },
                ModelToolResultPart::Image(image) if self.admits_id(image.artifact_id.as_str()) => {
                    self.image(&image)
                }
                ModelToolResultPart::Image(_) => return (Vec::new(), true, false),
            };
            blocks.push(block);
        }
        (
            vec![TraceContentBlock::ToolResult {
                call_id: call_id.clone(),
                tool_id: tool_id.clone(),
                outcome: tool_outcome(&result.status),
                blocks,
                truncated,
            }],
            truncated,
            false,
        )
    }
}

#[must_use]
pub fn user_blocks(content: &[UserContentBlock]) -> (Vec<TraceContentBlock>, bool) {
    InputProjection { images: None }.user(content)
}

#[must_use]
pub fn assistant_blocks(content: &[AssistantContentBlock]) -> (Vec<TraceContentBlock>, bool) {
    InputProjection { images: None }.assistant(content)
}

/// The typed outcome class of one canonical Tool status.
#[must_use]
pub const fn tool_outcome(status: &ToolExecutionStatus) -> TraceToolOutcome {
    match status {
        ToolExecutionStatus::Success => TraceToolOutcome::Success,
        ToolExecutionStatus::Failed { .. } => TraceToolOutcome::Failed,
        ToolExecutionStatus::Denied { .. } => TraceToolOutcome::Denied,
        ToolExecutionStatus::Cancelled { .. } => TraceToolOutcome::Cancelled,
        ToolExecutionStatus::TimedOut => TraceToolOutcome::TimedOut,
        ToolExecutionStatus::OutcomeUnknown { .. } => TraceToolOutcome::OutcomeUnknown,
    }
}

/// The typed human-readable detail of one canonical Tool status.
///
/// Each arm names the exact typed field it reads. Nothing is produced by
/// `Debug`-formatting a status, so an internal field added to one of these
/// variants cannot start leaking through a formatter.
#[must_use]
pub fn tool_status_detail(status: &ToolExecutionStatus) -> Option<String> {
    match status {
        ToolExecutionStatus::Success | ToolExecutionStatus::TimedOut => None,
        ToolExecutionStatus::Failed { error } => Some(error.clone()),
        ToolExecutionStatus::Denied { reason } => Some(reason.clone()),
        ToolExecutionStatus::Cancelled { reason, phase } => Some(format!(
            "{} ({})",
            cancellation_label(*reason),
            cancellation_phase_label(*phase)
        )),
        ToolExecutionStatus::OutcomeUnknown { detail } => Some(detail.clone()),
    }
}

const fn cancellation_label(
    reason: rustx_types::runtime::types::CancellationReason,
) -> &'static str {
    use rustx_types::runtime::types::CancellationReason as R;
    match reason {
        R::UserRequested => "cancelled by user request",
        R::RuntimeShutdown => "cancelled by runtime shutdown",
        R::ParentCancelled => "cancelled because its parent was cancelled",
        R::SubagentExecutionDeadlineExceeded => "cancelled by the Subagent execution deadline",
    }
}

const fn cancellation_phase_label(
    phase: rustx_types::tools::types::ToolCancellationPhase,
) -> &'static str {
    use rustx_types::tools::types::ToolCancellationPhase as P;
    match phase {
        P::BeforeStart => "before execution started",
        P::DuringExecution => "proven stopped after start",
    }
}

/// Projects canonical Tool result content blocks.
#[must_use]
pub fn tool_result_blocks(result: &ToolExecutionResult) -> (Vec<TraceContentBlock>, bool) {
    let mut truncated = result.content.len() > TRACE_DETAIL_BLOCKS;
    let mut blocks = Vec::new();
    for content in result.content.iter().take(TRACE_DETAIL_BLOCKS) {
        let projected = match content {
            ToolResultContent::Text(text) => Some(TraceContentBlock::Text {
                text: TraceText::detail(&text.text),
            }),
            // Tool-owned structured output stays structured, so the browser
            // can offer a JSON reader instead of an escaped string.
            ToolResultContent::Json { value } => Some(TraceContentBlock::Json {
                value: TraceJson::bounded(value),
            }),
            ToolResultContent::Image(image) if identity_fits(image.artifact_id.as_str()) => {
                Some(TraceContentBlock::Image {
                    artifact: image_artifact(image),
                    alt: image.alt.clone(),
                    frozen_bytes: None,
                })
            }
            ToolResultContent::File(file) if identity_fits(file.artifact_id.as_str()) => {
                Some(TraceContentBlock::File {
                    artifact: file_artifact(file),
                    description: None,
                })
            }
            ToolResultContent::Image(_) | ToolResultContent::File(_) => {
                truncated = true;
                None
            }
        };
        if let Some(block) = projected {
            blocks.push(block);
        }
    }
    (blocks, truncated)
}

/// Projects one canonical Tool message as a request-context item.
/// Returns None when a mandatory correlation identity exceeds the bound.
#[must_use]
pub fn tool_result_block(message: &ToolMessageBlock) -> Option<TraceContentBlock> {
    projected_tool_result_block(&message.tool_call_id, &message.tool_id, &message.result)
}

/// Render typed model-visible content without assigning execution identity or statistics.
#[must_use]
pub fn projected_tool_result_block(
    call_id: &rustx_types::runtime::identity::ToolCallId,
    tool_id: &rustx_types::runtime::identity::ToolId,
    result: &ToolExecutionResult,
) -> Option<TraceContentBlock> {
    if !identity_fits(call_id.as_str()) || !identity_fits(tool_id.as_str()) {
        return None;
    }
    let (blocks, truncated) = tool_result_blocks(result);
    Some(TraceContentBlock::ToolResult {
        call_id: call_id.clone(),
        tool_id: tool_id.clone(),
        outcome: tool_outcome(&result.status),
        blocks,
        truncated,
    })
}

/// Canonical artifact references of one Tool result, first occurrence wins.
///
/// Content references precede the result's separately owned artifact list, so
/// an identity that appears as both an Image content block and a generic
/// artifact keeps its image typing. Filenames and paths never decide type.
pub fn tool_result_artifacts(result: &ToolExecutionResult) -> (Vec<TraceArtifact>, bool) {
    let mut seen = std::collections::HashSet::new();
    let mut artifacts: Vec<TraceArtifact> = Vec::new();
    let mut truncated =
        result.content.len() > TRACE_DETAIL_BLOCKS || result.artifacts.len() > TRACE_DETAIL_BLOCKS;
    let candidates = result
        .content
        .iter()
        .take(TRACE_DETAIL_BLOCKS)
        .filter_map(|content| match content {
            ToolResultContent::Image(image) => Some(image_artifact(image)),
            ToolResultContent::File(file) => Some(file_artifact(file)),
            ToolResultContent::Text(_) | ToolResultContent::Json { .. } => None,
        })
        .chain(
            result
                .artifacts
                .iter()
                .take(TRACE_DETAIL_BLOCKS)
                .map(file_artifact),
        );
    for artifact in candidates {
        if !identity_fits(artifact.artifact_id.as_str()) {
            truncated = true;
            continue;
        }
        if !seen.insert(artifact.artifact_id.clone()) {
            continue;
        }
        if artifacts.len() < TRACE_DETAIL_BLOCKS {
            artifacts.push(artifact);
        } else {
            truncated = true;
        }
    }
    (artifacts, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_types::runtime::identity::{ArtifactId, ToolCallId, ToolId};

    #[test]
    fn each_identity_bound_omission_independently_marks_partial() {
        let oversized = "x".repeat(super::super::bounds::TRACE_IDENTITY_BYTES + 1);
        let image = ImageReference {
            artifact_id: ArtifactId::new(&oversized),
            alt: None,
        };
        let file = FileReference {
            artifact_id: ArtifactId::new(&oversized),
            name: None,
            mime_type: None,
            description: None,
        };
        for block in [
            UserContentBlock::Image(image.clone()),
            UserContentBlock::File(file.clone()),
        ] {
            assert_eq!(user_blocks(&[block]), (vec![], true));
        }
        for (call_id, tool_id) in [(&oversized[..], "tool"), ("call", &oversized[..])] {
            let call = rustx_types::tools::types::ToolCall {
                id: ToolCallId::new(call_id),
                tool_id: ToolId::new(tool_id),
                name: "tool".into(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            };
            assert_eq!(
                assistant_blocks(&[AssistantContentBlock::ToolCall(call)]),
                (vec![], true)
            );
        }
        assert_eq!(
            assistant_blocks(&[AssistantContentBlock::Image(image.clone())]),
            (vec![], true)
        );
        for block in [
            ToolResultContent::Image(image),
            ToolResultContent::File(file),
        ] {
            let result = ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: vec![block],
                duration_ms: 0,
                exit_code: None,
                artifacts: vec![],
                truncation: None,
                workflow: None,
                managed_output: None,
            };
            assert_eq!(tool_result_blocks(&result), (vec![], true));
        }
    }
}

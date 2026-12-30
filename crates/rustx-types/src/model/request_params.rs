//! Opaque provider request parameters and their exact-number validation.

use serde::{Deserialize, Serialize};
use std::fmt;

/// An opaque provider request-parameter object.
///
/// Values are preserved exactly as parsed; rustX never rewrites, coerces, or
/// interprets them.
pub type RequestParams = serde_json::Map<String, serde_json::Value>;

/// Which configuration layer a set of request parameters came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestParamsLayer {
    /// The native parameters of a Model without profiles.
    ModelParams,
    /// A declared Model Profile's parameters.
    ModelProfile,
    /// The session's request-parameter overrides.
    SessionOverrides,
    /// Shared auxiliary model request-parameter overrides.
    AuxiliaryOverrides,
    /// The effective parameters at final wire construction.
    EffectiveRequest,
}

impl fmt::Display for RequestParamsLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ModelParams => "model request parameters",
            Self::ModelProfile => "model profile request parameters",
            Self::SessionOverrides => "session request-parameter overrides",
            Self::AuxiliaryOverrides => "auxiliary request-parameter overrides",
            Self::EffectiveRequest => "effective request parameters",
        })
    }
}

/// One configured collision with a runtime-owned protected wire key.
///
/// One configured request-parameter number that does not survive a binary64
/// round trip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InexactNumber {
    /// The configuration layer that declared it.
    pub layer: RequestParamsLayer,
}

impl fmt::Display for InexactNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} carry a JSON number that is not exactly representable as an IEEE 754 binary64 value",
            self.layer
        )
    }
}

impl std::error::Error for InexactNumber {}

pub use rustx_bounded_json::exact_json_number;

/// Validates that every number of one configuration layer, at any depth, is
/// an [`exact_json_number`].
///
/// # Errors
///
/// Returns [`InexactNumber`] naming the layer; never the value or its key.
pub fn validate_request_params_numbers(
    params: &RequestParams,
    layer: RequestParamsLayer,
) -> Result<(), InexactNumber> {
    if numbers_are_exact(params) {
        Ok(())
    } else {
        Err(InexactNumber { layer })
    }
}

/// Whether every number of `params`, at any depth, is an
/// [`exact_json_number`].
#[must_use]
pub fn numbers_are_exact(params: &RequestParams) -> bool {
    fn exact(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Number(number) => exact_json_number(&number.to_string()),
            serde_json::Value::Array(values) => values.iter().all(exact),
            serde_json::Value::Object(map) => map.values().all(exact),
            _ => true,
        }
    }
    params.values().all(exact)
}

/// Applies one top-level shallow overlay.
///
/// A nested object or array value replaces the previous value atomically;
/// rustX never deep-merges configuration.
pub fn overlay_shallow(base: &mut RequestParams, overlay: &RequestParams) {
    for (key, value) in overlay {
        base.insert(key.clone(), value.clone());
    }
}

/// Adds required modalities and returns the number of input image references.
pub fn append_input_modalities<'a>(
    messages: impl IntoIterator<Item = &'a crate::model::input::ModelInputMessage>,
    required: &mut Vec<crate::model::capabilities::Modality>,
) -> usize {
    use crate::message::types::{AssistantContentBlock, UserContentBlock};
    use crate::model::projected::ModelMessageView;
    use crate::tools::types::ToolResultContent;

    let mut references = 0;
    let mut require = |modality: crate::model::capabilities::Modality| {
        if !required.contains(&modality) {
            required.push(modality);
        }
    };
    for message in messages {
        match message.view() {
            ModelMessageView::User(user) => {
                for content in user {
                    match content {
                        UserContentBlock::Text(_)
                        | UserContentBlock::RuntimeArchive(_)
                        | UserContentBlock::UploadedFile(_) => {
                            require(crate::model::capabilities::Modality::Text);
                        }
                        UserContentBlock::Image(_) => {
                            references += 1;
                            require(crate::model::capabilities::Modality::Image);
                        }
                        UserContentBlock::File(_) => {
                            require(crate::model::capabilities::Modality::File);
                        }
                    }
                }
            }
            ModelMessageView::Assistant(assistant) => {
                for content in assistant {
                    match content {
                        AssistantContentBlock::Image(_) => {
                            require(crate::model::capabilities::Modality::Image);
                        }
                        AssistantContentBlock::Text(_)
                        | AssistantContentBlock::Refusal(_)
                        | AssistantContentBlock::Reasoning(_)
                        | AssistantContentBlock::ToolCall(_) => {
                            require(crate::model::capabilities::Modality::Text);
                        }
                    }
                }
            }
            ModelMessageView::Tool(_, result) => {
                for content in &result.content {
                    match content {
                        ToolResultContent::Image(_) => {
                            references += 1;
                            require(crate::model::capabilities::Modality::Image);
                        }
                        ToolResultContent::File(_) => {
                            require(crate::model::capabilities::Modality::File);
                        }
                        ToolResultContent::Text(_) | ToolResultContent::Json { .. } => {
                            require(crate::model::capabilities::Modality::Text);
                        }
                    }
                }
            }
            ModelMessageView::RequestOnly(_) => require(crate::model::capabilities::Modality::Text),
        }
    }
    references
}

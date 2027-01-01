use rustx_declarations::model::protocol::ModelProtocol;
use rustx_declarations::model::request_params::{
    RequestParams, RequestParamsLayer, overlay_shallow,
};
use rustx_model::capabilities::{Modality, ModelCapabilities};
use rustx_model::error::{ModelError, ModelErrorKind};
use std::fmt;
/// One configured collision with a runtime-owned protected wire key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedKeyCollision {
    /// The protocol whose protected set was violated.
    pub protocol: ModelProtocol,
    /// The colliding top-level key.
    pub key: String,
    /// The configuration layer that declared it.
    pub layer: RequestParamsLayer,
}

impl fmt::Display for ProtectedKeyCollision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} declares runtime-owned protected wire key {:?} of protocol {}",
            self.layer,
            self.key,
            protocol_name(self.protocol)
        )
    }
}

impl std::error::Error for ProtectedKeyCollision {}

/// The runtime-owned protected wire keys of one protocol.
///
/// These are derived from what the adapters actually construct:
///
/// - **Chat Completions**: `model`, `messages`, `tools`, `stream`,
///   `stream_options`, and *both* max-token spellings (`max_tokens` and
///   `max_completion_tokens`), so a second contradictory maximum can never
///   be injected next to the one the compat metadata selected.
/// - **Responses**: `model`, `input`, `instructions`, `tools`, `stream`,
///   `max_output_tokens`, plus the continuation-semantics trio `store`,
///   `previous_response_id`, and `include` (the encrypted-reasoning
///   `include` value is what makes stateless replay possible).
/// - **Anthropic Messages**: `model`, `messages`, `system`, `tools`,
///   `stream`, `max_tokens`.
#[must_use]
pub const fn protected_keys(protocol: ModelProtocol) -> &'static [&'static str] {
    match protocol {
        ModelProtocol::OpenAiChatCompletions => &[
            "max_completion_tokens",
            "max_tokens",
            "messages",
            "model",
            "stream",
            "stream_options",
            "tools",
        ],
        ModelProtocol::OpenAiResponses => &[
            "include",
            "input",
            "instructions",
            "max_output_tokens",
            "model",
            "previous_response_id",
            "store",
            "stream",
            "tools",
        ],
        ModelProtocol::AnthropicMessages => &[
            "max_tokens",
            "messages",
            "model",
            "stream",
            "system",
            "tools",
        ],
    }
}

/// Validates that one configuration layer declares no protected wire key.
///
/// # Errors
///
/// Returns the first [`ProtectedKeyCollision`] in deterministic key order.
pub fn validate_request_params_layer(
    params: &RequestParams,
    protocol: ModelProtocol,
    layer: RequestParamsLayer,
) -> Result<(), ProtectedKeyCollision> {
    let protected = protected_keys(protocol);
    for key in params.keys() {
        if protected.contains(&key.as_str()) {
            return Err(ProtectedKeyCollision {
                protocol,
                key: key.clone(),
                layer,
            });
        }
    }
    Ok(())
}

/// Overlays the effective request parameters onto a final provider request
/// body.
///
/// This is the last defence of the protected-key contract: it runs after the
/// adapter has placed every runtime-owned structural field, so an invalid
/// internal state cannot silently overwrite one.
///
/// # Errors
///
/// Returns [`ModelErrorKind::InvalidRequest`] when the translated request is
/// not a JSON object or when the effective parameters declare a protected
/// key.
pub fn finalize_provider_request(
    request: serde_json::Value,
    params: &RequestParams,
    protocol: ModelProtocol,
) -> Result<serde_json::Value, ModelError> {
    let serde_json::Value::Object(mut object) = request else {
        return Err(ModelError {
            kind: ModelErrorKind::InvalidRequest,
            message: "a translated provider request must be a JSON object".to_owned(),
            retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
            retry_after_ms: None,
            provider_code: None,
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        });
    };
    validate_request_params_layer(params, protocol, RequestParamsLayer::EffectiveRequest).map_err(
        |collision| ModelError {
            kind: ModelErrorKind::InvalidRequest,
            message: collision.to_string(),
            retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
            retry_after_ms: None,
            provider_code: None,
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    )?;
    overlay_shallow(&mut object, params);
    Ok(serde_json::Value::Object(object))
}

pub(crate) fn validate_required_modalities(
    required: &[Modality],
    capabilities: &ModelCapabilities,
) -> Result<(), ModelError> {
    for modality in required {
        if !capabilities.input_modalities.contains(modality) {
            return Err(ModelError {
                kind: ModelErrorKind::Unsupported,
                message: format!(
                    "the effective model capabilities do not support {modality:?} input; \
                     the request is rejected before any provider request"
                ),
                retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
                retry_after_ms: None,
                provider_code: None,
                context_overflow: None,
                malformed_tool_proposal: None,
                timeout_phase: None,
                generation: None,
            });
        }
    }
    Ok(())
}

#[must_use]
pub fn render_runtime_archive(guidance: &str) -> String {
    format!("[Runtime archive instructions]\n{guidance}")
}

#[must_use]
pub fn protocol_name(protocol: ModelProtocol) -> String {
    serde_json::to_value(protocol)
        .ok()
        .and_then(|value| value.as_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| format!("{protocol:?}"))
}

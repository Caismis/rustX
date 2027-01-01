//! Deterministic local capability validation for model requests.
//!
//! This is the runtime/model invocation boundary: everything rustX can know
//! locally is decided here, **before** a provider request is opened, so the
//! provider is never the first validator of a known rustX mismatch. It
//! validates protocol agreement, effective-capability agreement with the
//! canonical content of the request, continuation variant agreement, and
//! tool identity integrity. Provider-specific restrictions that cannot be
//! known locally still surface later as normalized `InvalidRequest` or
//! `Unsupported` provider errors.

use std::collections::BTreeMap;

use crate::request::validate_required_modalities;
use rustx_identity::ToolId;
use rustx_model::error::{ModelError, ModelErrorKind};
use rustx_transcript::runtime::continuation::ProviderContinuationState;
use {rustx_declarations::model::protocol::ModelProtocol, rustx_model::types::ModelRequest};

/// Tools validated for one request, resolved by model-facing name.
#[derive(Debug, Clone, Default)]
pub struct ValidatedTools {
    table: std::sync::Arc<ToolCatalog>,
    pub(super) correlation: rustx_model::adapter::correlation::Plan,
    pub(super) continuation_boundary: Option<usize>,
}

#[derive(Default)]
pub(super) struct ToolCatalog {
    definitions: std::sync::OnceLock<Vec<rustx_transcript::tools::types::ModelToolDefinition>>,
    by_name: BTreeMap<String, ToolId>,
    wire: [std::sync::OnceLock<std::sync::Arc<serde_json::value::RawValue>>; 3],
}
impl std::fmt::Debug for ToolCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolCatalog")
            .field("by_name", &self.by_name)
            .finish_non_exhaustive()
    }
}
impl ToolCatalog {
    fn matches(&self, definitions: &[rustx_transcript::tools::types::ModelToolDefinition]) -> bool {
        let Some(cached) = self.definitions.get() else {
            return self.by_name.is_empty() && definitions.is_empty();
        };
        cached.len() == definitions.len()
            && cached.iter().zip(definitions).all(|(a, b)| {
                a.id == b.id
                    && a.name == b.name
                    && a.description == b.description
                    && std::sync::Arc::ptr_eq(&a.input_schema, &b.input_schema)
            })
    }
}

impl ValidatedTools {
    pub(super) fn encoded_tools<T: serde::Serialize>(
        &self,
        protocol: ModelProtocol,
        limit: Option<usize>,
        definitions: &[rustx_transcript::tools::types::ModelToolDefinition],
        encode: impl FnOnce() -> T,
    ) -> Result<Option<std::sync::Arc<serde_json::value::RawValue>>, ModelError> {
        if self.is_empty() {
            return Ok(None);
        }
        let index = match protocol {
            ModelProtocol::OpenAiChatCompletions => 0,
            ModelProtocol::OpenAiResponses => 1,
            ModelProtocol::AnthropicMessages => 2,
        };
        let slot = &self.table.wire[index];
        if let Some(raw) = slot.get() {
            if limit.is_some_and(|limit| raw.get().len() > limit) {
                return Err(wire_budget_error());
            }
            return Ok(Some(raw.clone()));
        }
        let raw = super::cache::encode_raw(&encode(), limit)?;
        #[cfg(test)]
        super::cache::work(|work| work.catalog_bytes += raw.get().len());
        self.table.definitions.get_or_init(|| definitions.to_vec());
        let _ = slot.set(raw);
        Ok(slot.get().cloned())
    }

    /// The tool names in deterministic (sorted) order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.table.by_name.keys().map(String::as_str)
    }

    /// Whether the request exposed no tool to the model at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.table.by_name.is_empty()
    }

    /// Resolves a model-facing tool name to its canonical [`ToolId`].
    #[must_use]
    pub fn resolve(&self, name: &str) -> Option<&ToolId> {
        self.table.by_name.get(name)
    }
}

/// Validates everything rustX can know locally about a request for the given
/// protocol.
///
/// Returns the resolved tool table on success, or a normalized
/// [`ModelError`]. Validation failures happen before any provider request.
///
/// # Errors
///
/// Returns `InvalidRequest` when the request protocol does not match the
/// adapter protocol, when the continuation variant does not match the
/// protocol, or when tool identities are empty or ambiguous.
pub fn validate_request(
    request: &ModelRequest,
    protocol: ModelProtocol,
) -> Result<ValidatedTools, ModelError> {
    #[cfg(feature = "issue-387-profile")]
    let _profile =
        rustx_model::adapter::profile::phase(rustx_model::adapter::profile::Phase::Validate);
    if request.protocol() != protocol {
        return Err(invalid_request(format!(
            "request protocol {} does not match adapter protocol {}",
            serde_name(request.protocol()),
            serde_name(protocol)
        )));
    }

    super::structured::validate_request(request)?;

    let (required, images) = super::cache::admission(&request.messages);
    validate_required_modalities(&required, &request.invocation.capabilities)?;
    if images != 0 || !request.images.is_empty() {
        rustx_model::images::validate_request_images(request).map_err(invalid_request)?;
    }

    let boundary = {
        #[cfg(feature = "issue-387-profile")]
        let _profile = rustx_model::adapter::profile::phase(
            rustx_model::adapter::profile::Phase::Continuation,
        );
        validate_continuation(request, protocol)?
    };
    let correlation =
        super::correlation::request_plan(request, boundary).map_err(invalid_request)?;
    let mut tools = validate_tools(request)?;
    tools.continuation_boundary = boundary;
    tools.correlation = correlation;
    Ok(tools)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! { static PREFLIGHTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(target_os = "linux")]
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn take_preflights() -> usize {
    PREFLIGHTS.with(|v| v.replace(0))
}
/// One immutable request and its transport bytes. Only the adapter boundary
/// constructs this value; cloning a logical retry shares both allocations.
#[derive(Clone)]
pub struct PreparedModelRequest {
    pub(super) input: std::sync::Arc<ModelRequest>,
    pub(super) body: bytes::Bytes,
    pub(super) tools: std::sync::Arc<ValidatedTools>,
    pub(super) gateway_session_id: Option<super::gateway_headers::GatewaySessionId>,
    #[cfg(any(test, feature = "test-support"))]
    body_lifetime: std::sync::Weak<()>,
}

impl PreparedModelRequest {
    #[must_use]
    pub fn with_conversation_id(
        mut self,
        conversation_id: &rustx_identity::ConversationId,
    ) -> Self {
        self.gateway_session_id =
            Some(super::gateway_headers::GatewaySessionId::from_conversation_id(conversation_id));
        self
    }

    pub fn input(&self) -> &ModelRequest {
        &self.input
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn encoded_body(&self) -> &[u8] {
        &self.body
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn ownership_probe(&self) -> PreparedOwnershipProbe {
        PreparedOwnershipProbe {
            body: (self.body.as_ptr() as usize, self.body.len()),
            body_lifetime: self.body_lifetime.clone(),
            input: std::sync::Arc::downgrade(&self.input),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub struct PreparedOwnershipProbe {
    pub body: (usize, usize),
    pub body_lifetime: std::sync::Weak<()>,
    pub input: std::sync::Weak<ModelRequest>,
}

#[cfg(any(test, feature = "test-support"))]
fn track_body_lifetime(body: Vec<u8>) -> (bytes::Bytes, std::sync::Weak<()>) {
    struct TrackedBody {
        bytes: Vec<u8>,
        _lifetime: std::sync::Arc<()>,
    }
    impl AsRef<[u8]> for TrackedBody {
        fn as_ref(&self) -> &[u8] {
            &self.bytes
        }
    }
    let lifetime = std::sync::Arc::new(());
    let probe = std::sync::Arc::downgrade(&lifetime);
    let bytes = bytes::Bytes::from_owner(TrackedBody {
        bytes: body,
        _lifetime: lifetime,
    });
    (bytes, probe)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static PREPARATION_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn take_preparation_work() -> (usize, usize) {
    PREPARATION_WORK.with(|work| work.replace((0, 0)))
}

/// # Errors
/// Returns a validation or encoding error before dispatch.
pub fn prepare_request(
    request: ModelRequest,
    protocol: ModelProtocol,
) -> Result<PreparedModelRequest, ModelError> {
    prepare_request_with_limit(request, protocol, None)
}

/// # Errors
/// Rejects invalid requests and encoded bodies exceeding the supplied limit.
pub fn prepare_request_with_limit(
    request: ModelRequest,
    protocol: ModelProtocol,
    body_limit: Option<usize>,
) -> Result<PreparedModelRequest, ModelError> {
    #[cfg(feature = "issue-387-profile")]
    let _request = rustx_model::adapter::profile::RequestScope::new(protocol, "prepare");
    #[cfg(any(test, feature = "test-support"))]
    PREFLIGHTS.with(|v| v.set(v.get() + 1));
    let tools = validate_request(&request, protocol)?;
    let wire = translate_prepared(&request, &tools, body_limit)?;
    #[cfg(feature = "issue-387-profile")]
    let _encoding =
        rustx_model::adapter::profile::phase(rustx_model::adapter::profile::Phase::HttpEncode);
    #[cfg(any(test, feature = "test-support"))]
    PREPARATION_WORK.with(|work| work.update(|(translated, encoded)| (translated, encoded + 1)));
    let body = if let Some(limit) = body_limit {
        rustx_bounded_json::encode_capped_bytes(&wire, limit)
    } else {
        let mut body = Vec::with_capacity(wire.capacity_hint());
        serde_json::to_writer(&mut body, &wire).map(|()| body)
    }
    .map_err(|error| wire_encoding_error(&error))?;
    #[cfg(any(test, feature = "test-support"))]
    let (body, body_lifetime) = track_body_lifetime(body);
    #[cfg(not(any(test, feature = "test-support")))]
    let body = body.into();
    Ok(PreparedModelRequest {
        input: std::sync::Arc::new(request),
        body,
        tools: std::sync::Arc::new(tools),
        gateway_session_id: None,
        #[cfg(any(test, feature = "test-support"))]
        body_lifetime,
    })
}

/// Adapter-owned preflight, including opaque native replay, without dispatch.
/// No SDK or wire values escape the adapter boundary.
#[cfg(any(test, feature = "test-support"))]
/// # Errors
/// Returns the provider translation error for rejected input.
pub fn validate_prepared_request(request: &ModelRequest) -> Result<(), ModelError> {
    prepared_wire_request(request).map(|_| ())
}

/// Count the actual final translated shape, including nested JSON escaping and
/// base64 images, before durable admission. The frozen retry input translates
/// identically; no SDK/wire value escapes this adapter-owned boundary.
/// # Errors
/// Rejects invalid translations or bodies exceeding the encoded byte limit.
pub fn validate_bounded_prepared_request(
    request: &ModelRequest,
    limit: usize,
) -> Result<usize, ModelError> {
    let translated = prepared_wire_request_with_limit(request, Some(limit))?;
    rustx_session::context_resources::bounded_encoded_len(&translated, limit).map_err(|_| {
        let mut error = invalid_request("translated provider request exceeds byte budget".into());
        error.kind = ModelErrorKind::ContextWindowExceeded;
        error
    })
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum PreparedWireRequest<'a> {
    Chat(super::openai::chat_completions::WireRequest<'a>),
    Responses(super::openai::responses::WireRequest<'a>),
    Anthropic(super::anthropic::mapping::WireRequest<'a>),
}

impl PreparedWireRequest<'_> {
    fn capacity_hint(&self) -> usize {
        match self {
            Self::Chat(request) => request.capacity_hint(),
            Self::Responses(request) => request.capacity_hint(),
            Self::Anthropic(request) => request.capacity_hint(),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
fn prepared_wire_request(request: &ModelRequest) -> Result<PreparedWireRequest<'_>, ModelError> {
    prepared_wire_request_with_limit(request, None)
}

fn prepared_wire_request_with_limit(
    request: &ModelRequest,
    limit: Option<usize>,
) -> Result<PreparedWireRequest<'_>, ModelError> {
    #[cfg(any(test, feature = "test-support"))]
    PREFLIGHTS.with(|v| v.set(v.get() + 1));
    #[cfg(feature = "issue-387-profile")]
    let _request =
        rustx_model::adapter::profile::RequestScope::new(request.protocol(), "preflight");
    let tools = validate_request(request, request.protocol())?;
    translate_prepared(request, &tools, limit)
}

fn translate_prepared<'a>(
    request: &'a ModelRequest,
    tools: &ValidatedTools,
    limit: Option<usize>,
) -> Result<PreparedWireRequest<'a>, ModelError> {
    #[cfg(any(test, feature = "test-support"))]
    PREPARATION_WORK.with(|work| work.update(|(translated, encoded)| (translated + 1, encoded)));
    match request.protocol() {
        ModelProtocol::OpenAiChatCompletions => {
            super::openai::chat_completions::translate_request_with_limit(request, tools, limit)
                .map(PreparedWireRequest::Chat)
        }
        ModelProtocol::OpenAiResponses => super::openai::responses::translate_request_with_limit(
            request,
            tools,
            request.invocation.compat.responses_storage,
            limit,
        )
        .map(PreparedWireRequest::Responses),
        ModelProtocol::AnthropicMessages => {
            super::anthropic::mapping::translate_request_with_limit(request, tools, limit)
                .map(PreparedWireRequest::Anthropic)
        }
    }
}

fn validate_continuation(
    request: &ModelRequest,
    protocol: ModelProtocol,
) -> Result<Option<usize>, ModelError> {
    let boundary = request.continuation_boundary().map_err(invalid_request)?;
    if let Some(boundary) = boundary
        && let rustx_model::projected::ModelMessageView::Assistant(content) =
            request.messages[boundary].view()
        && !content.iter().any(|block| {
            matches!(block,
            rustx_transcript::message::types::AssistantContentBlock::Reasoning(reasoning)
            if reasoning.belongs_to(request.invocation.replay_origin().as_ref())
                && reasoning.provider_state.as_ref() == request.continuation.as_ref())
        })
    {
        return Err(invalid_request(
            "continuation belongs to a different model or provider binding".into(),
        ));
    }
    match (&request.continuation, protocol) {
        (None, _) => Ok(boundary),
        (Some(_state), ModelProtocol::OpenAiChatCompletions) => Err(invalid_request(
            "OpenAI Chat Completions has no Responses-style continuation; \
             continuation state must be None"
                .to_owned(),
        )),
        (Some(state), ModelProtocol::OpenAiResponses) => {
            if matches!(state, ProviderContinuationState::OpenAiResponses(_)) {
                Ok(boundary)
            } else {
                Err(invalid_request(
                    "continuation state must be OpenAiResponses for the \
                     OpenAiResponses protocol"
                        .to_owned(),
                ))
            }
        }
        (Some(state), ModelProtocol::AnthropicMessages) => {
            if matches!(state, ProviderContinuationState::Anthropic(_)) {
                Ok(boundary)
            } else {
                Err(invalid_request(
                    "continuation state must be Anthropic for the \
                     AnthropicMessages protocol"
                        .to_owned(),
                ))
            }
        }
    }
}

fn validate_tools(request: &ModelRequest) -> Result<ValidatedTools, ModelError> {
    #[cfg(feature = "issue-387-profile")]
    let _profile =
        rustx_model::adapter::profile::phase(rustx_model::adapter::profile::Phase::Tools);
    let mut cache = crate::adapter::cache::lock(&request.messages);
    if let Some(table) = cache
        .tools
        .as_ref()
        .filter(|table| table.matches(&request.tools))
    {
        return Ok(ValidatedTools {
            table: table.clone(),
            ..ValidatedTools::default()
        });
    }
    let mut by_name: BTreeMap<String, ToolId> = BTreeMap::new();
    for tool in &request.tools {
        if tool.name.is_empty() {
            return Err(invalid_request(
                "tool definitions must carry a non-empty model-facing name".to_owned(),
            ));
        }
        if tool.id.as_str().is_empty() {
            return Err(invalid_request(format!(
                "tool {:?} must carry a non-empty ToolId",
                tool.name
            )));
        }
        if by_name.insert(tool.name.clone(), tool.id.clone()).is_some() {
            return Err(invalid_request(format!(
                "duplicate model-facing tool name {:?}; tool names must be \
                 unambiguous before a request is sent",
                tool.name
            )));
        }
    }
    let table = std::sync::Arc::new(ToolCatalog {
        definitions: std::sync::OnceLock::new(),
        by_name,
        wire: std::array::from_fn(|_| std::sync::OnceLock::new()),
    });
    cache.tools = Some(table.clone());
    Ok(ValidatedTools {
        table,
        ..ValidatedTools::default()
    })
}

pub(super) fn wire_budget_error() -> ModelError {
    let mut error = invalid_request("translated provider request exceeds byte budget".into());
    error.kind = ModelErrorKind::ContextWindowExceeded;
    error
}
pub(super) fn wire_encoding_error(error: &serde_json::Error) -> ModelError {
    if error.is_io() {
        wire_budget_error()
    } else {
        invalid_request(format!("failed to encode provider request: {error}"))
    }
}

fn invalid_request(message: String) -> ModelError {
    ModelError {
        kind: ModelErrorKind::InvalidRequest,
        message,
        retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
        retry_after_ms: None,
        provider_code: None,
        context_overflow: None,
        malformed_tool_proposal: None,
        timeout_phase: None,
        generation: None,
    }
}

fn serde_name(protocol: ModelProtocol) -> String {
    serde_json::to_string(&protocol).unwrap_or_else(|_| format!("{protocol:?}"))
}

#[cfg(test)]
mod tests {
    use super::validate_request;
    use rustx_identity::ToolId;
    use rustx_model::error::ModelErrorKind;
    use rustx_transcript::runtime::continuation::{
        AnthropicContinuation, OpenAiResponsesContinuation, ProviderContinuationState,
    };
    use rustx_transcript::tools::types::ModelToolDefinition;
    use {rustx_declarations::model::protocol::ModelProtocol, rustx_model::types::ModelRequest};

    #[test]
    fn classification_history_uses_data_in_all_actual_provider_requests() {
        for protocol in [
            ModelProtocol::OpenAiChatCompletions,
            ModelProtocol::OpenAiResponses,
            ModelProtocol::AnthropicMessages,
        ] {
            for (index, source) in crate::classification::classification_history_messages()
                .iter()
                .enumerate()
            {
                let input = crate::classification::prepare_history(source);
                if index == 2 {
                    assert!(
                        input.is_err(),
                        "ToolCall must be refused before adapter entry"
                    );
                    continue;
                }
                let text = input.unwrap();
                let mut request =
                    rustx_session::sqlite::test_support::simple_request(protocol, "test", "unused");
                request.messages = [rustx_model::input::ModelInputMessage::RequestOnly(
                    rustx_model::input::RequestOnlyModelContext::AuxiliaryQuestion {
                        text: text.clone(),
                    },
                )]
                .into_iter()
                .collect();
                let mut wire =
                    serde_json::to_value(super::prepared_wire_request(&request).unwrap()).unwrap();
                assert_eq!(
                    rustx_model::adapter::correlation::observed_correlations(&mut wire, protocol),
                    Vec::<(bool, String)>::new(),
                );
                let encoded = serde_json::to_string(&wire).unwrap();
                assert!(encoded.contains(source.id().as_str()));
                assert!(encoded.contains("data"));
                match protocol {
                    ModelProtocol::OpenAiChatCompletions | ModelProtocol::AnthropicMessages => {
                        assert!(
                            wire["messages"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .all(|m| m["role"] != "tool")
                        );
                    }
                    ModelProtocol::OpenAiResponses => assert!(
                        wire["input"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .all(|m| m["type"] != "function_call_output")
                    ),
                }
            }
        }
    }

    #[test]
    fn provider_translation_reuses_one_image_proof_for_repeated_occurrences() {
        use rustx_identity::ArtifactId;
        use rustx_model::images::{FrozenImage, take_decodes};
        use rustx_transcript::message::content::ImageReference;
        use rustx_transcript::message::types::{MessageBlock, UserContentBlock};
        use {rustx_model::capabilities::Modality, rustx_model::input::ModelInputMessage};

        for protocol in [
            ModelProtocol::OpenAiChatCompletions,
            ModelProtocol::OpenAiResponses,
            ModelProtocol::AnthropicMessages,
        ] {
            let mut request =
                rustx_session::sqlite::test_support::simple_request(protocol, "test", "input");
            request
                .invocation
                .capabilities
                .input_modalities
                .insert(Modality::Image);
            let id = ArtifactId::new("repeat");
            let block = UserContentBlock::Image(ImageReference {
                artifact_id: id.clone(),
                alt: None,
            });
            let ModelInputMessage::Canonical(MessageBlock::User(user)) = &mut request.messages[0]
            else {
                panic!("fixture starts with User input");
            };
            user.content.extend(vec![block; 101]);
            let mut bytes = Vec::new();
            png::Encoder::new(&mut bytes, 1, 1)
                .write_header()
                .unwrap()
                .write_image_data(&[0])
                .unwrap();
            take_decodes();
            let image = FrozenImage::new(bytes).unwrap();
            request.images.insert(id.clone(), image.clone());
            for max_images in [16, 50, 100] {
                let mut routed = request.clone();
                let budget = rustx_model::images::ImageRequestBudget {
                    max_images,
                    ..Default::default()
                };
                routed.invocation.capabilities.image_budget = Some(budget);
                assert!(super::validate_request(&routed, protocol).is_err());
                let mut messages = routed.messages.to_vec();
                let selection = budget
                    .select(
                        messages.iter().map(Ok),
                        |key| Ok(routed.images[key].clone()),
                    )
                    .unwrap();
                rustx_model::images::project_with_changes(&mut messages, selection, |_, _| {});
                routed.messages = messages.into();
                let prepared = super::prepare_request(routed, protocol).unwrap();
                assert_eq!(prepared.input().images[&id].as_ptr(), image.as_ptr());
                let body = std::str::from_utf8(&prepared.body).unwrap();
                assert_eq!(body.matches("iVBORw0KGgo").count(), max_images);
                assert_eq!(body.matches("image count budget").count(), 101 - max_images);
            }
            assert_eq!(take_decodes(), 1);
        }
    }

    #[test]
    fn prepared_retry_shares_input_and_one_encoded_body() {
        for protocol in [
            ModelProtocol::OpenAiChatCompletions,
            ModelProtocol::OpenAiResponses,
            ModelProtocol::AnthropicMessages,
        ] {
            let _ = super::take_preparation_work();
            let request =
                rustx_session::sqlite::test_support::simple_request(protocol, "test", "input");
            let prepared = super::prepare_request(request, protocol).unwrap();
            let retry = prepared.clone();
            assert!(std::sync::Arc::ptr_eq(&prepared.input, &retry.input));
            assert_eq!(prepared.body.as_ptr(), retry.body.as_ptr());
            let input = std::sync::Arc::downgrade(&prepared.input);
            drop(prepared);
            assert!(input.upgrade().is_some());
            drop(retry);
            assert!(input.upgrade().is_none());
            assert_eq!(super::take_preparation_work(), (1, 1));
        }
    }

    #[test]
    fn openai_borrowed_wire_matches_expected_request_shape_for_large_frozen_input() {
        use rustx_model::capabilities::{
            ChatMaxTokensField, ChatStreamUsage, ResponsesStorageMode,
        };
        use serde_json::json;

        for protocol in [
            ModelProtocol::OpenAiChatCompletions,
            ModelProtocol::OpenAiResponses,
        ] {
            let text = "Unicode 🦀 text with JSON punctuation \n".repeat(256);
            let mut request =
                rustx_session::sqlite::test_support::simple_request(protocol, "fixture", &text);
            let message = request.messages[0].clone();
            request.messages.extend(std::iter::repeat_n(message, 127));
            request.effective_system_prompt = "system".into();
            request.invocation.compat.chat_max_tokens_field = ChatMaxTokensField::MaxTokens;
            request.invocation.compat.chat_stream_usage = ChatStreamUsage::Supported;
            request.invocation.compat.responses_storage = ResponsesStorageMode::Stateless;
            request.invocation.request_params.insert(
                "metadata".into(),
                json!({"native": {"escaped": text, "nullable":null}}),
            );
            let mut definition = tool("lookup", "tool-lookup");
            definition.input_schema = json!({"type":"object", "$comment":text}).into();
            request.tools.push(definition);
            let legacy = if protocol == ModelProtocol::OpenAiChatCompletions {
                let mut messages = vec![json!({"role":"system", "content":"system"})];
                messages.extend(std::iter::repeat_n(
                    json!({"role":"user", "content":[{"type":"text","text":text}]}),
                    128,
                ));
                json!({"model":"fixture", "messages":messages, "stream":true,
                    "stream_options":{"include_usage":true}, "max_tokens":request.max_output_tokens(),
                    "tools":[{"type":"function", "function":{"name":"lookup",
                        "description":"d", "parameters":request.tools[0].input_schema}}]})
            } else {
                let item = json!({"type":"message","role":"user","content":[{"type":"input_text","text":text}]});
                json!({"model":"fixture", "input":vec![item;128], "stream":true,
                    "instructions":"system", "store":false, "include":["reasoning.encrypted_content"],
                    "max_output_tokens":request.max_output_tokens(), "tools":[{"type":"function",
                        "name":"lookup","description":"d","parameters":request.tools[0].input_schema,"strict":false}]})
            };
            let expected = crate::request::finalize_provider_request(
                legacy,
                request.request_params(),
                protocol,
            )
            .unwrap();
            let prepared = super::prepare_request(request, protocol).unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&prepared.body).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn bounded_preflight_counts_nested_tool_json_and_escaping_on_every_protocol() {
        use rustx_identity::{MessageId, ToolCallId};
        use rustx_transcript::message::types::{
            AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, MessageBlock,
            ToolCallOccurrenceRef, ToolMessageBlock,
        };
        for protocol in [
            ModelProtocol::OpenAiChatCompletions,
            ModelProtocol::OpenAiResponses,
            ModelProtocol::AnthropicMessages,
        ] {
            let hostile = "\0\n\"\\🙂".repeat(16_384);
            let mut input =
                rustx_session::sqlite::test_support::simple_request(protocol, "test", &hostile);
            input.messages.push(
                MessageBlock::Assistant(AssistantMessageBlock {
                    aborted: false,
                    id: MessageId::new("assistant"),
                    content: vec![AssistantContentBlock::ToolCall(
                        rustx_transcript::tools::types::ToolCall {
                            id: ToolCallId::new("call"),
                            tool_id: ToolId::new("tool"),
                            name: "tool".into(),
                            arguments: serde_json::json!({"nested": {"text": hostile}}),
                            arguments_error: None,
                        },
                    )],
                })
                .into(),
            );
            input.messages.push(
                MessageBlock::Tool(ToolMessageBlock {
                    id: MessageId::new("result"),
                    tool_call_id: ToolCallId::new("call"),
                    tool_id: ToolId::new("tool"),
                    occurrence: ToolCallOccurrenceRef::new(
                        MessageId::new("assistant"),
                        ContentBlockIndex::new(0),
                    ),
                    result: rustx_session::sqlite::test_support::success_result(&hostile).into(),
                })
                .into(),
            );
            let wire = super::prepared_wire_request(&input).unwrap();
            let bytes = serde_json::to_vec(&wire).unwrap().len();
            assert_eq!(
                super::validate_bounded_prepared_request(&input, bytes).unwrap(),
                bytes
            );
            assert_eq!(
                super::validate_bounded_prepared_request(&input, bytes - 1)
                    .unwrap_err()
                    .kind,
                ModelErrorKind::ContextWindowExceeded
            );
            println!(
                "{protocol:?}: frozen_bytes={} translated_bytes={bytes}",
                serde_json::to_vec(&input).unwrap().len()
            );
        }
    }

    #[test]
    fn ambiguous_unresolved_wire_ids_fail_complete_adapter_preflight() {
        use rustx_identity::{MessageId, ToolCallId};
        use rustx_transcript::message::types::{
            AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, MessageBlock,
            ToolCallOccurrenceRef, ToolMessageBlock,
        };
        use rustx_transcript::tools::types::ToolCall;
        for protocol in [
            ModelProtocol::OpenAiChatCompletions,
            ModelProtocol::OpenAiResponses,
            ModelProtocol::AnthropicMessages,
        ] {
            let mut input =
                rustx_session::sqlite::test_support::simple_request(protocol, "test", "input");
            let call = ToolCall {
                id: ToolCallId::new("repeat"),
                tool_id: ToolId::new("tool"),
                name: "tool".into(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            };
            input.messages.push(
                MessageBlock::Assistant(AssistantMessageBlock {
                    aborted: false,
                    id: MessageId::new("assistant"),
                    content: vec![
                        AssistantContentBlock::ToolCall(call.clone()),
                        AssistantContentBlock::ToolCall(call),
                    ],
                })
                .into(),
            );
            for block in [1, 0] {
                input.messages.push(
                    MessageBlock::Tool(ToolMessageBlock {
                        id: MessageId::new(format!("result-{block}")),
                        tool_call_id: ToolCallId::new("repeat"),
                        tool_id: ToolId::new("tool"),
                        occurrence: ToolCallOccurrenceRef::new(
                            MessageId::new("assistant"),
                            ContentBlockIndex::new(block),
                        ),
                        result: rustx_session::sqlite::test_support::success_result("result")
                            .into(),
                    })
                    .into(),
                );
            }
            let error = super::validate_prepared_request(&input)
                .expect_err("raw wire IDs cannot disambiguate two pending physical occurrences");
            assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
            assert!(error.message.contains("correlation"));
        }
    }

    fn request() -> ModelRequest {
        ModelRequest {
            prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(
            ),
            response_schema: None,
            response_byte_limit: None,
            continuation_source: None,
            images: std::collections::BTreeMap::new(),
            invocation: rustx_model::invocation_config::ModelInvocationConfig {
                replay_binding: Some("test-binding".into()),
                model: "m".to_owned(),
                protocol: ModelProtocol::OpenAiResponses,
                max_output_tokens: 512,
                request_params: rustx_declarations::model::request_params::RequestParams::new(),
                capabilities: rustx_model::capabilities::ModelCapabilities::text_only(),
                compat: rustx_model::capabilities::ModelCompat::default(),
            },
            messages: rustx_model::selected_input::SelectedModelInput::default(),
            tools: Vec::new(),
            effective_system_prompt: String::new(),
            continuation: None,
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn reconciled_coverage_replays_only_complete_native_units() {
        use rustx_identity::{ConversationId, MessageId, RequestId};
        use rustx_model::accepted::AcceptedOutputContinuationSource;
        use rustx_transcript::message::types::{
            AssistantContentBlock, AssistantMessageBlock, MessageBlock, ReasoningBlock,
            UserContentBlock,
        };
        let states = [
            (
                ModelProtocol::OpenAiResponses,
                ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stored {
                    previous_response_id: "accepted-response".into(),
                }),
                None,
                true,
            ),
            (
                ModelProtocol::OpenAiResponses,
                ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stored {
                    previous_response_id: "accepted-response".into(),
                }),
                Some("readable stored reasoning"),
                true,
            ),
            (
                ModelProtocol::OpenAiResponses,
                ProviderContinuationState::OpenAiResponses(
                    OpenAiResponsesContinuation::Stateless {
                        items: vec![
                            serde_json::json!({"type":"reasoning", "id":"rs-real", "encrypted_content":"exact-encrypted-state"}),
                        ].into(),
                    },
                ),
                None,
                true,
            ),
            (
                ModelProtocol::OpenAiResponses,
                ProviderContinuationState::OpenAiResponses(
                    OpenAiResponsesContinuation::Stateless {
                        items: vec![
                            serde_json::json!({"type":"reasoning", "id":"rs-incomplete", "summary":[]}),
                        ].into(),
                    },
                ),
                None,
                false,
            ),
            (
                ModelProtocol::AnthropicMessages,
                ProviderContinuationState::Anthropic(AnthropicContinuation {
                    opaque: serde_json::json!({"type":"thinking", "thinking":"original thinking", "signature":"real-native-signature"}).into(),
                }),
                Some("original thinking"),
                true,
            ),
        ];
        for (protocol, state, text, replayable) in states {
            let mut input = rustx_session::sqlite::test_support::simple_request(
                protocol,
                "test",
                "covered input",
            );
            let output = MessageBlock::Assistant(AssistantMessageBlock {
                aborted: false,
                id: MessageId::new("actual-output"),
                content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
                    origin: input.invocation.replay_origin(),
                    text: text.map(str::to_owned),
                    provider_state: Some(state.clone()),
                })],
            });
            let source = AcceptedOutputContinuationSource::from_accepted_output(
                RequestId::new("actual-request"),
                &ConversationId::generate(),
                input.messages.semantic_fingerprint(),
                &output,
            )
            .unwrap();
            input.messages.push(output.clone().into());
            input.continuation = Some(state);
            input.continuation_source = Some(source);
            assert!(
                !input.reconcile_continuation().unwrap(),
                "unchanged coverage stays native"
            );
            let rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(user)) =
                &mut input.messages[0]
            else {
                panic!("user")
            };
            user.content = vec![UserContentBlock::Text(
                rustx_transcript::message::content::TextBlock {
                    text: "request-local transformed input".into(),
                },
            )];
            assert!(input.reconcile_continuation().unwrap());
            assert!(input.continuation.is_none());
            assert_eq!(
                input.messages[1].as_canonical(),
                Some(&output),
                "native history remains immutable"
            );
            if replayable {
                super::validate_prepared_request(&input).unwrap();
            } else {
                let error = super::validate_prepared_request(&input).unwrap_err();
                assert_eq!(error.kind, rustx_model::error::ModelErrorKind::Unsupported);
                assert!(
                    error
                        .message
                        .contains("complete supported native replay unit"),
                    "{error:?}"
                );
            }
            assert!(
                !input.reconcile_continuation().unwrap(),
                "retry uses the reconciled version"
            );
        }
    }

    fn tool(name: &str, id: &str) -> ModelToolDefinition {
        ModelToolDefinition {
            id: ToolId::new(id),
            name: name.to_owned(),
            description: "d".to_owned(),
            input_schema: serde_json::json!({"type": "object"}).into(),
        }
    }

    #[test]
    fn protocol_mismatch_is_invalid_request() {
        let mut r = request();
        r.invocation.protocol = ModelProtocol::AnthropicMessages;
        let error = validate_request(&r, ModelProtocol::OpenAiResponses).expect_err("must fail");
        assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
    }

    #[test]
    fn chat_completions_rejects_any_continuation() {
        for state in [
            ProviderContinuationState::OpenAiResponses(OpenAiResponsesContinuation::Stored {
                previous_response_id: "resp_1".to_owned(),
            }),
            ProviderContinuationState::Anthropic(AnthropicContinuation {
                opaque: serde_json::json!({}).into(),
            }),
        ] {
            let mut r = request();
            r.invocation.protocol = ModelProtocol::OpenAiChatCompletions;
            r.continuation = Some(state);
            let error =
                validate_request(&r, ModelProtocol::OpenAiChatCompletions).expect_err("must fail");
            assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
        }
    }

    #[test]
    fn responses_rejects_non_responses_continuation() {
        let mut r = request();
        r.continuation = Some(ProviderContinuationState::Anthropic(
            AnthropicContinuation {
                opaque: serde_json::json!({"signature": "s"}).into(),
            },
        ));
        let error = validate_request(&r, ModelProtocol::OpenAiResponses).expect_err("must fail");
        assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
    }

    #[test]
    fn anthropic_rejects_non_anthropic_continuation() {
        let mut r = request();
        r.invocation.protocol = ModelProtocol::AnthropicMessages;
        r.continuation = Some(ProviderContinuationState::OpenAiResponses(
            OpenAiResponsesContinuation::Stateless {
                items: Vec::new().into(),
            },
        ));
        let error = validate_request(&r, ModelProtocol::AnthropicMessages).expect_err("must fail");
        assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
    }

    #[test]
    fn duplicate_tool_names_are_rejected() {
        let mut r = request();
        r.tools = vec![tool("dup", "tool-a"), tool("dup", "tool-b")];
        let error = validate_request(&r, ModelProtocol::OpenAiResponses).expect_err("must fail");
        assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
        assert!(error.message.contains("dup"));
    }

    #[test]
    fn empty_tool_name_is_rejected() {
        let mut r = request();
        r.tools = vec![tool("", "tool-a")];
        let error = validate_request(&r, ModelProtocol::OpenAiResponses).expect_err("must fail");
        assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
    }

    #[test]
    fn empty_tool_id_is_rejected() {
        let mut r = request();
        r.tools = vec![tool("name", "")];
        let error = validate_request(&r, ModelProtocol::OpenAiResponses).expect_err("must fail");
        assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
    }

    #[test]
    fn valid_tools_resolve_by_name() {
        let mut r = request();
        r.tools = vec![tool("list", "tool-list"), tool("read", "tool-read")];
        let tools = validate_request(&r, ModelProtocol::OpenAiResponses).expect("must pass");
        assert_eq!(tools.resolve("list").map(ToolId::as_str), Some("tool-list"));
        assert_eq!(tools.resolve("read").map(ToolId::as_str), Some("tool-read"));
        assert_eq!(tools.resolve("missing"), None);
        assert_eq!(
            tools.names().collect::<Vec<_>>(),
            vec!["list", "read"],
            "names resolve in deterministic sorted order"
        );
    }
}

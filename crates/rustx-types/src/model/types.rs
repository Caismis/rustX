//! Shared model vocabulary types.
use serde::{Deserialize, Serialize};

/// The model interaction protocol an adapter must speak.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum ModelProtocol {
    /// `OpenAI` Chat Completions API.
    #[serde(rename = "openai_chat_completions")]
    OpenAiChatCompletions,
    /// `OpenAI` Responses API.
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    /// `Anthropic` Messages API.
    AnthropicMessages,
}

/// Ordered semantic content identity, independent of canonical/projected/request occurrence IDs.
/// # Panics
/// Runtime-owned semantic content must serialize.
#[must_use]
pub fn semantic_messages_fingerprint<'a>(
    messages: impl IntoIterator<Item = &'a crate::model::input::ModelInputMessage>,
) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for message in messages {
        append_semantic_message(&mut digest, message);
    }
    format!("{:x}", digest.finalize())
}

pub fn append_semantic_message(
    digest: &mut sha2::Sha256,
    message: &crate::model::input::ModelInputMessage,
) {
    append_semantic_view(digest, &message.view());
}

#[must_use]
pub fn semantic_view_fingerprint(view: &crate::model::projected::ModelMessageView<'_>) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    append_semantic_view(&mut digest, view);
    format!("{:x}", digest.finalize())
}

fn append_semantic_view(
    digest: &mut sha2::Sha256,
    view: &crate::model::projected::ModelMessageView<'_>,
) {
    use sha2::Digest;
    struct SemanticWriter<'a>(&'a mut sha2::Sha256);
    impl std::io::Write for SemanticWriter<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            #[cfg(any(test, feature = "test-fixtures"))]
            crate::model::hash_work::record(0, bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(SemanticWriter(&mut *digest), &SemanticView(view))
        .expect("semantic input serializes");
    digest.update([0]);
}

// Match the insertion order of the original json! objects. preserve_order is
// explicit in Cargo.toml because this byte representation is durable evidence.
pub struct SemanticView<'a>(pub &'a crate::model::projected::ModelMessageView<'a>);

impl Serialize for SemanticView<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use crate::model::projected::ModelMessageView;
        use crate::tools::types::ModelToolResultContent;
        use serde::ser::SerializeMap;

        let mut object = serializer.serialize_map(None)?;
        match self.0 {
            ModelMessageView::User(content) => {
                object.serialize_entry("role", &"user")?;
                object.serialize_entry("content", content)?;
            }
            ModelMessageView::Assistant(content) => {
                object.serialize_entry("role", &"assistant")?;
                object.serialize_entry("content", content)?;
            }
            ModelMessageView::Tool(call_id, result) => {
                object.serialize_entry("role", &"tool")?;
                object.serialize_entry("call_id", call_id)?;
                match result.model_visible_content() {
                    Ok(ModelToolResultContent::Parts(parts)) => {
                        object.serialize_entry("parts", &parts)?;
                    }
                    Ok(ModelToolResultContent::Text(text)) => {
                        object.serialize_entry("text", &text)?;
                        object.serialize_entry("media", &[(); 0])?;
                    }
                    Err(_) => object.serialize_entry("unsupported_content", &true)?,
                }
            }
            ModelMessageView::RequestOnly(context) => {
                let role = if context.is_assistant() {
                    "assistant"
                } else {
                    "user"
                };
                object.serialize_entry("role", &role)?;
                match context {
                    super::input::RequestOnlyModelContext::AuxiliaryQuestion { text }
                    | super::input::RequestOnlyModelContext::AuxiliaryAnswer { text }
                    | super::input::RequestOnlyModelContext::RuntimeFeedback { text } => {
                        object.serialize_entry("text", text)?;
                    }
                    super::input::RequestOnlyModelContext::UnresolvedOutputCarryover(carryover) => {
                        object.serialize_entry("text", &carryover.render())?;
                    }
                }
            }
        }
        object.end()
    }
}

/// Providers do not expose identical token metrics; this is the stable
/// common core. Provider SDK usage objects never appear here.
/// Missing provider metrics remain absent; a reported zero is `Some(0)`.
/// These are native u64 quantities, not byte offsets. Observation transports
/// use the existing exact decimal codec without narrowing provider evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ModelUsage {
    /// Input tokens consumed by the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    /// Output tokens produced by the response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// Total tokens, where the provider reports or can derive them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    /// Optional normalized usage details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<UsageDetails>,
}

impl ModelUsage {
    /// Whether all normalized core metrics were observed or exactly derived.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.input_tokens.is_some() && self.output_tokens.is_some() && self.total_tokens.is_some()
    }
}

/// Optional normalized token details where providers expose them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UsageDetails {
    /// Tokens consumed by reasoning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    /// Input tokens served from cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    /// Input tokens written to the provider cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
}

use crate::model::input::ModelInputMessage;
use crate::model::invocation_config::ModelInvocationConfig;
use crate::runtime::continuation::ProviderContinuationState;
use crate::tools::types::ModelToolDefinition;

/// Opaque, process-local authorization for one Compaction prompt fallback.
/// It is never serialized and cannot be constructed by external callers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromptFallbackAuthorization {
    provenance: Option<std::any::TypeId>,
    operation_id: Option<crate::runtime::identity::CompactionOperationId>,
    fingerprint: Option<String>,
}

/// A provider-neutral model request.
///
/// A request has final provider-neutral values plus an explicit effective
/// system prompt. The separation is deliberate:
///
/// - **ordered model input** — the complete projected canonical messages plus
///   any explicitly request-only context, and compiled model-facing tool
///   definitions;
/// - **request-time system content** — the exact Effective System Prompt;
/// - **immutable resolved invocation configuration** —
///   [`ModelInvocationConfig`], the one channel through which provider wire
///   configuration reaches an adapter.
///
/// Provider request schemas remain adapter concerns, provider wire
/// parameters never enter canonical history or message types, and semantic
/// context is settled before an adapter is called.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRequest {
    /// Process-local proof installed only by the admitted Auxiliary owner.
    #[serde(skip)]
    pub prompt_fallback_authorization: PromptFallbackAuthorization,
    /// Frozen per-call output contract. Ordinary text requests leave this absent.
    /// Prompt preparation retains the schema for the same local validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_schema: Option<super::structured::PreparedResponseSchema>,
    /// Native per-response transport allocation budget, before provider parsing.
    /// It is neither provider input nor durable semantic evidence.
    #[serde(skip)]
    pub response_byte_limit: Option<usize>,
    /// Resolved managed images for transport only; never serialized into durable records.
    #[serde(skip)]
    pub images: crate::model::images::ResolvedImages,
    /// The immutable resolved invocation configuration of this request:
    /// model identity, protocol, output budget, opaque provider request
    /// parameters, effective capabilities, and structural compat metadata.
    pub invocation: ModelInvocationConfig,
    /// The already ordered provider-neutral input items to send. Canonical
    /// items retain their Ledger identity; request-only items are explicitly
    /// noncanonical and have no `MessageId`.
    pub messages: super::selected_input::SelectedModelInput,
    /// Compiled model-facing tool definitions the model may call. Runtime
    /// execution, replay, and origin policy never reach provider adapters.
    #[serde(default)]
    pub tools: Vec<ModelToolDefinition>,
    /// The exact request-time Effective System Prompt assembled by rustX.
    #[serde(default)]
    pub effective_system_prompt: String,
    /// Provider continuation state, when continuing an earlier generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<ProviderContinuationState>,
    /// Actual accepted output and covered input that authorize native continuation.
    pub continuation_source: Option<crate::runtime::continuation::AcceptedOutputContinuationSource>,
}

impl ModelRequest {
    pub fn authorize_prompt_fallback<Owner: 'static>(
        &mut self,
        operation_id: crate::runtime::identity::CompactionOperationId,
    ) {
        self.prompt_fallback_authorization = PromptFallbackAuthorization {
            provenance: Some(std::any::TypeId::of::<Owner>()),
            operation_id: Some(operation_id),
            fingerprint: Some(self.semantic_input_fingerprint()),
        };
    }

    pub fn has_prompt_fallback_authorization<Owner: 'static>(
        &self,
        operation_id: &crate::runtime::identity::CompactionOperationId,
    ) -> bool {
        self.prompt_fallback_authorization.provenance == Some(std::any::TypeId::of::<Owner>())
            && self.prompt_fallback_authorization.operation_id.as_ref() == Some(operation_id)
            && self.prompt_fallback_authorization.fingerprint.as_deref()
                == Some(self.semantic_input_fingerprint().as_str())
    }

    /// Map the actual accepted output into this input and prove remote coverage.
    /// # Errors
    /// Missing/ambiguous output or reordered/omitted covered input fails explicitly.
    pub fn continuation_boundary(&self) -> Result<Option<usize>, String> {
        let Some((boundary, source)) = self.accepted_output_boundary()? else {
            return Ok(None);
        };
        if self.messages.prefix_semantic_fingerprint(boundary) != source.covered_input_fingerprint {
            return Err("continuation does not cover the compiled historical input".into());
        }
        Ok(Some(boundary))
    }

    /// Reconcile coverage after request-local semantic materialization. The adapter
    /// must independently validate complete native replay before snapshot freeze.
    pub fn reconcile_continuation(&mut self) -> Result<bool, String> {
        let Some((boundary, source)) = self.accepted_output_boundary()? else {
            return Ok(false);
        };
        if self.messages.prefix_semantic_fingerprint(boundary) == source.covered_input_fingerprint {
            return Ok(false);
        }
        self.continuation = None;
        self.continuation_source = None;
        Ok(true)
    }

    fn accepted_output_boundary(
        &self,
    ) -> Result<
        Option<(
            usize,
            &crate::runtime::continuation::AcceptedOutputContinuationSource,
        )>,
        String,
    > {
        let (Some(state), Some(source)) = (&self.continuation, &self.continuation_source) else {
            return if self.continuation.is_none() && self.continuation_source.is_none() {
                Ok(None)
            } else {
                Err("native continuation has no actual accepted output source".into())
            };
        };
        if state != &source.native_state {
            return Err("continuation state differs from the actual accepted native output".into());
        }
        let mut boundary = None;
        for index in self
            .messages
            .continuation_candidates(&source.assistant.message_id)
        {
            let message = &self.messages[index];
            let scoped = match message {
                ModelInputMessage::Canonical(message) => source.assistant.matches(message),
                ModelInputMessage::Derived(message) => message
                    .sources
                    .contains(&source.assistant)
                    .map_err(|e| e.to_string())?,
                ModelInputMessage::RequestOnly(_) => false,
            };
            if scoped
                && semantic_messages_fingerprint(std::slice::from_ref(message))
                    == source.accepted_output_fingerprint
                && boundary.replace(index).is_some()
            {
                return Err("ambiguous accepted-output continuation mapping".into());
            }
        }
        let boundary =
            boundary.ok_or("continuation accepted output is absent or semantically changed")?;
        Ok(Some((boundary, source)))
    }
    /// The provider-facing model identifier of this request.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.invocation.model
    }

    /// The protocol the adapter must speak.
    #[must_use]
    pub const fn protocol(&self) -> ModelProtocol {
        self.invocation.protocol
    }

    /// The runtime-resolved effective maximum output tokens.
    ///
    /// Real provider integration proved that an adapter cannot faithfully
    /// represent "no runtime output limit" when the provider requires an
    /// explicit generation maximum (Anthropic requires `max_tokens`). The
    /// runtime resolves the effective limit before the adapter boundary; no
    /// adapter-local default exists.
    #[must_use]
    pub const fn max_output_tokens(&self) -> u32 {
        self.invocation.max_output_tokens
    }

    /// The effective opaque provider request parameters.
    #[must_use]
    pub const fn request_params(&self) -> &crate::model::request_params::RequestParams {
        &self.invocation.request_params
    }
}

/// Normalized token accounting for one generation.
///
impl ModelRequest {
    /// SHA-256 of provider-visible semantic content, excluding execution identities.
    /// # Panics
    /// Panics only if the runtime-owned semantic fields cannot serialize.
    #[must_use]
    pub fn semantic_input_fingerprint(&self) -> String {
        self.semantic_input_fingerprint_with_messages(&self.messages.semantic_fingerprint())
    }

    #[must_use]
    pub fn semantic_input_fingerprint_with_messages(&self, messages: &str) -> String {
        fingerprint_metadata(&(
            messages,
            &self.images,
            &self.effective_system_prompt,
            &self.tools,
            &self.invocation,
            &self.continuation,
            &self.response_schema,
        ))
    }
}

// The tuple is already in durable fingerprint order. Serialize directly into
// the digest, including opaque values whose key order is part of the bytes.
pub fn fingerprint_metadata(fields: &impl Serialize) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, fields).expect("semantic input serializes");
    format!("{:x}", digest.finalize())
}
#[cfg(test)]
mod tests {
    use super::{ModelProtocol, ModelUsage, UsageDetails};
    #[test]
    #[allow(clippy::too_many_lines)] // One fixture covering every content representation.
    fn borrowed_fingerprint_bytes_match_the_original_value_representation() {
        use crate::message::content::{FileReference, ImageReference, TextBlock, UploadedFileRef};
        use crate::message::types::{AssistantContentBlock, ReasoningBlock, UserContentBlock};
        use crate::model::input::RequestOnlyModelContext;
        use crate::model::projected::ModelMessageView;
        use crate::runtime::continuation::{
            OpenAiResponsesContinuation, ProviderContinuationState,
        };
        use crate::runtime::identity::{ArtifactId, ToolCallId, ToolId};
        use crate::tools::types::{
            ModelToolResultContent, ToolCall, ToolExecutionResult, ToolResultContent,
        };
        use serde_json::json;

        let image = ImageReference {
            artifact_id: ArtifactId::new("art-image"),
            alt: Some("水\n\"".into()),
        };
        let file = FileReference {
            artifact_id: ArtifactId::new("art-file"),
            name: Some("doc".into()),
            mime_type: Some("text/plain".into()),
            description: Some("details".into()),
        };
        let user = [
            UserContentBlock::UploadedFile(UploadedFileRef {
                batch_id: "batch".into(),
                name: "file.txt".into(),
            }),
            UserContentBlock::Text(TextBlock {
                text: "hi\n\u{1b}水".into(),
            }),
            UserContentBlock::Image(image.clone()),
            UserContentBlock::File(file.clone()),
        ];
        let assistant = [
            AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: None,
                text: Some("reason".into()),
                provider_state: Some(ProviderContinuationState::OpenAiResponses(
                    OpenAiResponsesContinuation::Stateless {
                        items: std::sync::Arc::new(vec![json!({"z": [-0.0, 1.25], "a": "\t"})]),
                    },
                )),
            }),
            AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("call-id"),
                tool_id: ToolId::new("tool-id"),
                name: "tool".into(),
                arguments: json!({"z": 9_007_199_254_740_993_u64, "a": [true, 1e-12]}),
                arguments_error: Some("EOF while parsing\n\nReceived arguments:\n{".into()),
            }),
            AssistantContentBlock::Image(image.clone()),
        ];
        let temporary = RequestOnlyModelContext::AuxiliaryAnswer {
            text: "reply\n水".into(),
        };
        for (view, expected) in [
            (
                ModelMessageView::User(&user),
                json!({"role": "user", "content": user}),
            ),
            (
                ModelMessageView::Assistant(&assistant),
                json!({"role": "assistant", "content": assistant}),
            ),
            (
                ModelMessageView::RequestOnly(&temporary),
                json!({"role": "assistant", "text": temporary.render()}),
            ),
        ] {
            assert_eq!(
                serde_json::to_vec(&super::SemanticView(&view)).unwrap(),
                serde_json::to_vec(&expected).unwrap()
            );
        }

        let id = ToolCallId::new("call-id");
        for content in [
            vec![ToolResultContent::Json {
                value: json!({"z": 1, "a": 2}),
            }],
            vec![ToolResultContent::Image(image)],
            vec![ToolResultContent::File(file)],
        ] {
            let result: ToolExecutionResult = serde_json::from_value(json!({
                "status": {"type": "success"}, "content": content, "duration_ms": 0
            }))
            .unwrap();
            let expected = match result.model_visible_content() {
                Ok(ModelToolResultContent::Parts(parts)) => {
                    json!({"role": "tool", "call_id": id, "parts": parts})
                }
                Ok(ModelToolResultContent::Text(text)) => {
                    json!({"role": "tool", "call_id": id, "text": text, "media": []})
                }
                Err(_) => json!({"role": "tool", "call_id": id, "unsupported_content": true}),
            };
            let view = ModelMessageView::Tool(&id, &result);
            assert_eq!(
                serde_json::to_vec(&super::SemanticView(&view)).unwrap(),
                serde_json::to_vec(&expected).unwrap()
            );
        }
    }

    #[test]
    fn streaming_metadata_digest_matches_the_original_buffered_digest() {
        use serde_json::json;
        use sha2::Digest;

        let metadata = (
            "messages",
            json!({"z": "水\n", "a": [1.25, 9_007_199_254_740_993_u64]}),
        );
        let before = sha2::Sha256::digest(serde_json::to_vec(&metadata).unwrap());
        assert_eq!(
            super::fingerprint_metadata(&metadata),
            format!("{before:x}")
        );
    }

    /// Protocol discriminators are stable strings, never Rust debug output.
    #[test]
    fn protocol_discriminators_are_stable() {
        let cases = [
            (
                ModelProtocol::OpenAiChatCompletions,
                "openai_chat_completions",
            ),
            (ModelProtocol::OpenAiResponses, "openai_responses"),
            (ModelProtocol::AnthropicMessages, "anthropic_messages"),
        ];
        for (protocol, expected) in cases {
            let value = serde_json::to_value(protocol).expect("serialize protocol");
            assert_eq!(value, expected);
            let decoded: ModelProtocol =
                serde_json::from_value(value).expect("deserialize protocol");
            assert_eq!(decoded, protocol);
        }
    }

    /// Usage round-trips including optional details.
    #[test]
    fn usage_round_trip() {
        let usage = ModelUsage {
            input_tokens: Some(120),
            output_tokens: Some(42),
            total_tokens: Some(162),
            details: Some(UsageDetails {
                reasoning_tokens: Some(10),
                cached_input_tokens: Some(40),
                cache_write_input_tokens: None,
            }),
        };
        let json = serde_json::to_string(&usage).expect("serialize usage");
        let decoded: ModelUsage = serde_json::from_str(&json).expect("deserialize usage");
        assert_eq!(decoded, usage);
    }
}

#[cfg(test)]
mod continuation_work_tests {
    use super::*;
    use crate::message::types::{
        AssistantContentBlock, AssistantMessageBlock, MessageBlock, ReasoningBlock,
    };
    use crate::model::projected::CanonicalMessageRef;
    use crate::model::selected_input::take_hash_work;
    use crate::runtime::continuation::{
        AcceptedOutputContinuationSource, AnthropicContinuation, ProviderContinuationState,
    };
    use crate::runtime::identity::{ConversationId, MessageId, RequestId};

    #[test]
    fn continuation_hashes_only_identity_candidates_and_checks_the_prefix() {
        let mut request = crate::model::snapshot::tests::simple_request(
            ModelProtocol::AnthropicMessages,
            "fixture",
            "prefix",
        );
        let state = ProviderContinuationState::Anthropic(AnthropicContinuation {
            opaque: serde_json::json!({"type":"redacted_thinking","data":"a".repeat(8192)}).into(),
        });
        let output = MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("accepted"),
            content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: None,
                text: None,
                provider_state: Some(state.clone()),
            })],
        });
        let scope = ConversationId::generate();
        let source = AcceptedOutputContinuationSource::from_accepted_output(
            RequestId::new("previous"),
            &scope,
            request.messages.semantic_fingerprint(),
            &output,
        )
        .unwrap();
        request.continuation = Some(state);
        request.continuation_source = Some(source);
        request
            .messages
            .push(ModelInputMessage::Canonical(output.clone()));
        for index in 0..64 {
            let MessageBlock::Assistant(mut unrelated) = output.clone() else {
                unreachable!()
            };
            unrelated.id = MessageId::new(format!("unrelated-{index}"));
            request
                .messages
                .push(ModelInputMessage::Canonical(MessageBlock::Assistant(
                    unrelated,
                )));
        }
        take_hash_work();
        assert_eq!(request.continuation_boundary().unwrap(), Some(1));
        let (original, semantic) = take_hash_work();
        assert_eq!(original, serde_json::to_vec(&output).unwrap().len());
        assert!(semantic > 8192);
        let mut changed = request.clone();
        changed.messages[0] = crate::model::snapshot::tests::simple_request(
            ModelProtocol::AnthropicMessages,
            "fixture",
            "changed prefix",
        )
        .messages[0]
            .clone();
        assert!(changed.continuation_boundary().is_err());
        request
            .messages
            .push(ModelInputMessage::Canonical(output.clone()));
        assert!(
            request
                .continuation_boundary()
                .unwrap_err()
                .contains("ambiguous")
        );
        let MessageBlock::Assistant(mut wrong) = output.clone() else {
            unreachable!()
        };
        wrong.content.clear();
        assert!(!CanonicalMessageRef::of(&scope, &output).matches(&MessageBlock::Assistant(wrong)));
    }

    /// Repeated continuation validation must not rescan or rehash the covered
    /// prefix: the candidate index and the incremental semantic digest live in
    /// the selected input's shared preparation cell.
    #[test]
    fn continuation_validation_is_incremental_across_calls_and_appends() {
        let mut request = crate::model::snapshot::tests::simple_request(
            ModelProtocol::AnthropicMessages,
            "fixture",
            "prefix",
        );
        let state = ProviderContinuationState::Anthropic(AnthropicContinuation {
            opaque: serde_json::json!({"type":"redacted_thinking","data":"a".repeat(8192)}).into(),
        });
        let output = MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("accepted"),
            content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: None,
                text: None,
                provider_state: Some(state.clone()),
            })],
        });
        for index in 0..128 {
            let MessageBlock::Assistant(mut unrelated) = output.clone() else {
                unreachable!()
            };
            unrelated.id = MessageId::new(format!("unrelated-{index}"));
            request
                .messages
                .push(ModelInputMessage::Canonical(MessageBlock::Assistant(
                    unrelated,
                )));
        }
        let scope = ConversationId::generate();
        let source = AcceptedOutputContinuationSource::from_accepted_output(
            RequestId::new("previous"),
            &scope,
            request.messages.semantic_fingerprint(),
            &output,
        )
        .unwrap();
        request.continuation = Some(state);
        request.continuation_source = Some(source);
        request
            .messages
            .push(ModelInputMessage::Canonical(output.clone()));
        // First validation warms the incremental state: the covered prefix is
        // the 129 owners accepted before the produced output.
        assert_eq!(request.continuation_boundary().unwrap(), Some(129));
        // The marginal cost of one more call hashes only the matched candidate;
        // it never re-scans or rehashes the covered prefix.
        take_hash_work();
        assert_eq!(request.continuation_boundary().unwrap(), Some(129));
        let one_call = take_hash_work();
        assert!(one_call.0 > 0 && one_call.1 > 0);
        // Request prepare and snapshot freeze re-enter this path repeatedly.
        take_hash_work();
        for _ in 0..4 {
            assert_eq!(request.continuation_boundary().unwrap(), Some(129));
            assert!(!request.reconcile_continuation().unwrap());
        }
        assert_eq!(take_hash_work(), (8 * one_call.0, 8 * one_call.1));
        // Appending a suffix does not raise the marginal validation cost.
        let MessageBlock::Assistant(mut suffix) = output.clone() else {
            unreachable!()
        };
        suffix.id = MessageId::new("suffix");
        request
            .messages
            .push(ModelInputMessage::Canonical(MessageBlock::Assistant(
                suffix,
            )));
        take_hash_work();
        assert_eq!(request.continuation_boundary().unwrap(), Some(129));
        assert_eq!(take_hash_work(), one_call);
        // A covered-prefix edit revokes the incremental caches: the request
        // fixture fingerprint no longer matches the covered input.
        let mut changed = request.clone();
        changed.messages[0] = crate::model::snapshot::tests::simple_request(
            ModelProtocol::AnthropicMessages,
            "fixture",
            "changed prefix",
        )
        .messages[0]
            .clone();
        assert!(changed.continuation_boundary().is_err());
    }

    /// One occurrence citing the same accepted-output source twice is evidence
    /// duplication, not an ambiguous mapping; two distinct occurrences citing
    /// it once each remains ambiguous.
    #[test]
    fn duplicated_provenance_on_one_occurrence_is_not_ambiguous() {
        use crate::model::projected::{
            DerivedModelMessage, ProjectedMessage, SemanticTransformation,
        };
        let mut request = crate::model::snapshot::tests::simple_request(
            ModelProtocol::AnthropicMessages,
            "fixture",
            "prefix",
        );
        let state = ProviderContinuationState::Anthropic(AnthropicContinuation {
            opaque: serde_json::json!({"type":"redacted_thinking","data":"a".repeat(64)}).into(),
        });
        let output = MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("accepted"),
            content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: None,
                text: None,
                provider_state: Some(state.clone()),
            })],
        });
        let scope = ConversationId::generate();
        let source = AcceptedOutputContinuationSource::from_accepted_output(
            RequestId::new("previous"),
            &scope,
            request.messages.semantic_fingerprint(),
            &output,
        )
        .unwrap();
        request.continuation = Some(state);
        request.continuation_source = Some(source);
        let MessageBlock::Assistant(accepted) = output.clone() else {
            unreachable!()
        };
        let derived = |count: usize| {
            ModelInputMessage::Derived(DerivedModelMessage {
                message: ProjectedMessage::Assistant {
                    content: accepted.content.clone(),
                },
                sources: std::iter::repeat_n(
                    request
                        .continuation_source
                        .as_ref()
                        .unwrap()
                        .assistant
                        .clone(),
                    count,
                )
                .collect(),
                checkpoint_sources: [].into(),
                transformations: vec![SemanticTransformation::Summary],
            })
        };
        // A single occurrence carrying the same provenance twice maps exactly
        // once and produces the accepted-output boundary.
        request.messages.push(derived(2));
        assert_eq!(request.continuation_boundary().unwrap(), Some(1));
        // A second distinct occurrence citing the same source is ambiguous.
        request.messages.push(derived(1));
        assert!(
            request
                .continuation_boundary()
                .unwrap_err()
                .contains("ambiguous")
        );
    }
}

//! Issue #42: opaque provider request parameters, runtime-protected wire
//! keys, and effective capabilities at the real adapter boundary.
//!
//! Every wire assertion runs against a local deterministic fixture HTTP
//! server and inspects the **exact request body the adapter sent**, so a
//! claim about "what reaches the provider" is never inferred from an
//! intermediate Rust value.

use rustx_model::capabilities::{
    ChatMaxTokensField, ChatStreamUsage, Modality, ResponsesStorageMode,
};
use {
    rustx::model::invocation::{adapter_capabilities, effective_capabilities},
    rustx_declarations::model::request_params::{RequestParamsLayer, overlay_shallow},
    rustx_host::request::{finalize_provider_request, validate_request_params_layer},
};
use {
    rustx_declarations::model::protocol::ModelProtocol,
    rustx_declarations::model::request_params::RequestParams,
    rustx_host::adapter::ModelAdapter,
    rustx_host::adapter::anthropic::AnthropicMessagesAdapter,
    rustx_host::adapter::openai::{OpenAiChatCompletionsAdapter, OpenAiResponsesAdapter},
    rustx_model::capabilities::{ModelCapabilities, ModelCompat},
    rustx_model::error::ModelErrorKind,
    rustx_model::event::ModelEvent,
    rustx_model::types::ModelRequest,
    rustx_provider::anthropic::config::AnthropicAdapterConfig,
    rustx_provider::openai::config::OpenAiAdapterConfig,
};

enum Protocol {
    Chat,
    Responses,
    Anthropic,
}

impl Protocol {
    const ALL: [Self; 3] = [Self::Chat, Self::Responses, Self::Anthropic];

    fn model_protocol(&self) -> ModelProtocol {
        match self {
            Self::Chat => ModelProtocol::OpenAiChatCompletions,
            Self::Responses => ModelProtocol::OpenAiResponses,
            Self::Anthropic => ModelProtocol::AnthropicMessages,
        }
    }

    const fn fixture(&self) -> (&'static str, &'static str) {
        match self {
            Self::Chat => ("openai_chat", "plain_text.sse"),
            Self::Responses => ("openai_responses", "plain_text.sse"),
            Self::Anthropic => ("anthropic", "text.sse"),
        }
    }

    async fn server(&self) -> crate::common::FixtureServer {
        let (dir, name) = self.fixture();
        crate::common::FixtureServer::start(move |_attempt, _head| {
            crate::common::sse_fixture(dir, name)
        })
        .await
    }

    fn adapter(&self, server: &crate::common::FixtureServer) -> Box<dyn ModelAdapter> {
        match self {
            Self::Chat => Box::new(OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new(
                "fixture-key",
                server.url("/v1"),
            ))),
            Self::Responses => Box::new(OpenAiResponsesAdapter::new(OpenAiAdapterConfig::new(
                "fixture-key",
                server.url("/v1"),
            ))),
            Self::Anthropic => Box::new(AnthropicMessagesAdapter::new(
                AnthropicAdapterConfig::new("fixture-key", server.url("")),
            )),
        }
    }
}

fn params(value: serde_json::Value) -> RequestParams {
    crate::common::request_params(value)
}

async fn wire_body(protocol: &Protocol, request_params: RequestParams) -> serde_json::Value {
    let server = protocol.server().await;
    let mut request = crate::common::simple_request(protocol.model_protocol(), "wire-test", "hi");
    request.invocation.request_params = request_params;
    let events = crate::common::collect_events(protocol.adapter(&server).as_ref(), request).await;
    assert!(
        matches!(events.last(), Some(ModelEvent::Completed { .. })),
        "{} must complete: {}",
        server.request_body(0),
        crate::common::describe_events(&events)
    );
    serde_json::from_str(&server.request_body(0)).expect("the provider request body is JSON")
}

#[tokio::test]
async fn returned_thinking_is_parsed_without_a_reasoning_declaration() {
    for protocol in Protocol::ALL {
        let (dir, name) = match protocol {
            Protocol::Chat => ("openai_chat", "reasoning_then_text.sse"),
            Protocol::Responses => ("openai_responses", "reasoning_then_text.sse"),
            Protocol::Anthropic => ("anthropic", "thinking.sse"),
        };
        let server =
            crate::common::FixtureServer::start(move |_, _| crate::common::sse_fixture(dir, name))
                .await;
        let request = crate::common::simple_request(protocol.model_protocol(), "wire-test", "hi");
        assert!(request.invocation.request_params.is_empty());
        let events =
            crate::common::collect_events(protocol.adapter(&server).as_ref(), request).await;
        assert!(
            events.iter().any(
                |event| matches!(event, ModelEvent::ReasoningDelta { text, .. } if !text.is_empty())
            ),
            "{}",
            crate::common::describe_events(&events)
        );
        assert!(
            matches!(events.last(), Some(ModelEvent::Completed { .. })),
            "{}",
            crate::common::describe_events(&events)
        );
        let body: serde_json::Value = serde_json::from_str(&server.request_body(0)).unwrap();
        assert!(body.get("thinking").is_none());
        assert!(body.get("reasoning_enabled").is_none());
    }
}

#[tokio::test]
async fn extension_keys_reach_the_wire_unchanged_on_every_protocol() {
    let extension = serde_json::json!({
        "temperature": 0.7,
        "top_p": 0.95,
        "top_k": 40,
        "min_p": 0.05,
        "repetition_penalty": 1.1,
        "chat_template_kwargs": {"enable_thinking": false},
        "provider": {"order": ["alpha", "beta"], "allow_fallbacks": false},
        "stop": ["END", "STOP"],
        "some_future_provider_knob": "value"
    });
    for protocol in Protocol::ALL {
        let body = wire_body(&protocol, params(extension.clone())).await;
        for (key, value) in extension.as_object().expect("object") {
            assert_eq!(
                &body[key],
                value,
                "{key} must reach the {:?} wire unchanged",
                protocol.model_protocol()
            );
        }
        assert!(
            body.get("extra_body").is_none(),
            "there is no invented extra_body nesting level"
        );
    }
}

#[tokio::test]
async fn overlay_is_shallow_and_atomic_end_to_end() {
    let mut base = params(serde_json::json!({
        "routing": {"a": 1, "b": 2},
        "stop": ["a", "b", "c"],
        "keep": true
    }));
    overlay_shallow(
        &mut base,
        &params(serde_json::json!({"routing": {"c": 3}, "stop": ["z"]})),
    );
    assert_eq!(
        serde_json::Value::Object(base.clone()),
        serde_json::json!({"routing": {"c": 3}, "stop": ["z"], "keep": true}),
        "a nested object is replaced whole and an array is atomic"
    );

    let body = wire_body(&Protocol::Chat, base).await;
    assert_eq!(body["routing"], serde_json::json!({"c": 3}));
    assert_eq!(body["stop"], serde_json::json!(["z"]));
    assert_eq!(body["keep"], serde_json::json!(true));
}

#[tokio::test]
async fn runtime_owned_fields_survive_the_overlay() {
    let body = wire_body(
        &Protocol::Responses,
        params(serde_json::json!({"temperature": 0.1, "reasoning": {"effort": "high"}})),
    )
    .await;
    assert_eq!(body["model"], "wire-test");
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_output_tokens"], 512);
    assert!(body["input"].is_array());
    assert_eq!(body["reasoning"], serde_json::json!({"effort": "high"}));
}

#[test]
fn protected_key_collisions_fail_at_every_layer() {
    let layers = [
        RequestParamsLayer::ModelParams,
        RequestParamsLayer::ModelProfile,
        RequestParamsLayer::SessionOverrides,
        RequestParamsLayer::AuxiliaryOverrides,
    ];
    let cases = [
        (ModelProtocol::OpenAiChatCompletions, "messages"),
        (ModelProtocol::OpenAiChatCompletions, "max_tokens"),
        (
            ModelProtocol::OpenAiChatCompletions,
            "max_completion_tokens",
        ),
        (ModelProtocol::OpenAiChatCompletions, "stream_options"),
        (ModelProtocol::OpenAiResponses, "store"),
        (ModelProtocol::OpenAiResponses, "previous_response_id"),
        (ModelProtocol::OpenAiResponses, "include"),
        (ModelProtocol::OpenAiResponses, "instructions"),
        (ModelProtocol::AnthropicMessages, "system"),
        (ModelProtocol::AnthropicMessages, "max_tokens"),
    ];
    for layer in layers {
        for (protocol, key) in cases {
            let value = params(serde_json::json!({key: "hijack"}));
            let error = validate_request_params_layer(&value, protocol, layer)
                .expect_err("a protected key must be rejected");
            assert_eq!(error.key, key);
            assert_eq!(error.layer, layer);
        }
    }
}

#[tokio::test]
async fn final_construction_refuses_a_protected_key() {
    for protocol in Protocol::ALL {
        let key = match protocol.model_protocol() {
            ModelProtocol::OpenAiChatCompletions | ModelProtocol::AnthropicMessages => "messages",
            ModelProtocol::OpenAiResponses => "input",
        };
        let error = finalize_provider_request(
            serde_json::json!({"model": "m", key: []}),
            &params(serde_json::json!({key: "hijack"})),
            protocol.model_protocol(),
        )
        .expect_err("a protected key must be refused at construction");
        assert_eq!(error.kind, ModelErrorKind::InvalidRequest);
        assert!(error.message.contains(key));
    }
}

#[tokio::test]
async fn chat_compat_selects_one_max_token_spelling() {
    for (field, present, absent) in [
        (
            ChatMaxTokensField::MaxCompletionTokens,
            "max_completion_tokens",
            "max_tokens",
        ),
        (
            ChatMaxTokensField::MaxTokens,
            "max_tokens",
            "max_completion_tokens",
        ),
    ] {
        let server = crate::common::FixtureServer::start(|_attempt, _head| {
            crate::common::sse_fixture("openai_chat", "plain_text.sse")
        })
        .await;
        let mut request =
            crate::common::simple_request(ModelProtocol::OpenAiChatCompletions, "wire-test", "hi");
        request.invocation.compat.chat_max_tokens_field = field;
        let adapter = OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new(
            "fixture-key",
            server.url("/v1"),
        ));
        let events = crate::common::collect_events(&adapter, request).await;
        assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
        let body: serde_json::Value =
            serde_json::from_str(&server.request_body(0)).expect("JSON body");
        assert_eq!(body[present], 512, "{field:?} writes {present}");
        assert!(
            body.get(absent).is_none(),
            "{field:?} must never also write {absent}: {body}"
        );
    }
}

#[tokio::test]
async fn chat_compat_can_suppress_stream_usage_options() {
    for (usage, expect_options) in [
        (ChatStreamUsage::Supported, true),
        (ChatStreamUsage::Unsupported, false),
    ] {
        let server = crate::common::FixtureServer::start(|_attempt, _head| {
            crate::common::sse_fixture("openai_chat", "plain_text.sse")
        })
        .await;
        let mut request =
            crate::common::simple_request(ModelProtocol::OpenAiChatCompletions, "wire-test", "hi");
        request.invocation.compat.chat_stream_usage = usage;
        let adapter = OpenAiChatCompletionsAdapter::new(OpenAiAdapterConfig::new(
            "fixture-key",
            server.url("/v1"),
        ));
        let events = crate::common::collect_events(&adapter, request).await;
        assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
        let body: serde_json::Value =
            serde_json::from_str(&server.request_body(0)).expect("JSON body");
        assert_eq!(
            body.get("stream_options").is_some(),
            expect_options,
            "{usage:?} -> {body}"
        );
    }
}

#[tokio::test]
async fn responses_compat_owns_storage_structure() {
    for (mode, stored) in [
        (ResponsesStorageMode::Stored, true),
        (ResponsesStorageMode::Stateless, false),
    ] {
        let server = crate::common::FixtureServer::start(|_attempt, _head| {
            crate::common::sse_fixture("openai_responses", "plain_text.sse")
        })
        .await;
        let mut request =
            crate::common::simple_request(ModelProtocol::OpenAiResponses, "wire-test", "hi");
        request.invocation.compat.responses_storage = mode;
        let adapter =
            OpenAiResponsesAdapter::new(OpenAiAdapterConfig::new("fixture-key", server.url("/v1")));
        let events = crate::common::collect_events(&adapter, request).await;
        assert!(matches!(events.last(), Some(ModelEvent::Completed { .. })));
        let body: serde_json::Value =
            serde_json::from_str(&server.request_body(0)).expect("JSON body");
        assert_eq!(body["store"], stored);
        assert_eq!(
            body.get("include").is_some(),
            !stored,
            "stateless replay requires the encrypted-reasoning include value: {body}"
        );
    }
}

#[test]
fn effective_capabilities_intersect_the_raw_claim() {
    let generous = ModelCapabilities {
        input_modalities: [Modality::Text, Modality::Image, Modality::File]
            .into_iter()
            .collect(),
        output_modalities: [Modality::Text, Modality::Image].into_iter().collect(),
        image_budget: None,
        json_schema_output: true,
    };
    for protocol in [
        ModelProtocol::OpenAiChatCompletions,
        ModelProtocol::OpenAiResponses,
        ModelProtocol::AnthropicMessages,
    ] {
        let effective = effective_capabilities(&generous, protocol);
        assert!(effective.json_schema_output);
        assert!(effective.input_modalities.contains(&Modality::Text));
        assert!(
            effective.input_modalities.contains(&Modality::Image),
            "all implemented image paths are advertised"
        );
        assert!(
            !effective.input_modalities.contains(&Modality::File),
            "canonical file input must resolve as unsupported"
        );
        assert_eq!(
            effective,
            adapter_capabilities(protocol).intersect(&generous)
        );
    }

    let restricted = ModelCapabilities::text_only();
    let effective = effective_capabilities(&restricted, ModelProtocol::OpenAiChatCompletions);
    assert_eq!(effective, restricted);

    assert!(!effective.json_schema_output);
    assert!(!generous.intersect(&restricted).json_schema_output);
    assert!(!restricted.intersect(&generous).json_schema_output);
}

#[tokio::test]
async fn unsupported_input_is_rejected_before_any_provider_request() {
    use rustx::runtime::identity::MessageId;
    use rustx_transcript::message::types::{
        InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
    };

    for protocol in Protocol::ALL {
        let server = protocol.server().await;
        let mut request =
            crate::common::simple_request(protocol.model_protocol(), "wire-test", "hi");
        request.messages = vec![rustx_model::input::ModelInputMessage::Canonical(
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("msg-image-1"),
                content: vec![UserContentBlock::Image(
                    rustx_transcript::message::content::ImageReference {
                        artifact_id: rustx::runtime::identity::ArtifactId::new("artifact-1"),
                        alt: None,
                    },
                )],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            }),
        )]
        .into();
        let events =
            crate::common::collect_events(protocol.adapter(&server).as_ref(), request).await;
        assert_eq!(
            events.len(),
            1,
            "a rejected request emits only its terminal"
        );
        match events.first() {
            Some(ModelEvent::Failed { error }) => {
                assert_eq!(error.kind, ModelErrorKind::Unsupported);
            }
            other => panic!("expected a terminal Failed, got {other:?}"),
        }
        assert_eq!(
            server.attempt_count(),
            0,
            "the provider must never be the first validator of a known mismatch"
        );
    }
}

#[tokio::test]
async fn tools_are_sent_by_default_when_present() {
    for protocol in Protocol::ALL {
        let server = protocol.server().await;
        let mut request =
            crate::common::simple_request(protocol.model_protocol(), "wire-test", "hi");
        request.invocation.capabilities = ModelCapabilities::text_only();
        let events =
            crate::common::collect_events(protocol.adapter(&server).as_ref(), request).await;
        assert!(
            matches!(events.last(), Some(ModelEvent::Completed { .. })),
            "a request without tools remains usable"
        );
        let body: serde_json::Value =
            serde_json::from_str(&server.request_body(0)).expect("JSON body");
        assert!(body.get("tools").is_none(), "no tool definitions are sent");

        let server = protocol.server().await;
        let mut request =
            crate::common::simple_request(protocol.model_protocol(), "wire-test", "hi");
        request.invocation.capabilities = ModelCapabilities::text_only();
        request.tools = vec![crate::common::model_tool("list_directory", "tool-list")];
        let events =
            crate::common::collect_events(protocol.adapter(&server).as_ref(), request).await;
        assert!(
            matches!(events.last(), Some(ModelEvent::Completed { .. })),
            "{}",
            crate::common::describe_events(&events)
        );
        assert_eq!(server.attempt_count(), 1);
        let body: serde_json::Value =
            serde_json::from_str(&server.request_body(0)).expect("JSON body");
        let tools = body["tools"].as_array().expect("tool definitions are sent");
        assert_eq!(tools.len(), 1);
        let name = match protocol {
            Protocol::Chat => &tools[0]["function"]["name"],
            Protocol::Responses | Protocol::Anthropic => &tools[0]["name"],
        };
        assert_eq!(name, "list_directory");
    }
}

#[test]
fn the_invocation_configuration_is_credential_free_and_serializable() {
    let invocation = rustx_model::invocation_config::ModelInvocationConfig {
        replay_binding: Some("test-binding".into()),
        model: "wire-test".to_owned(),
        protocol: ModelProtocol::AnthropicMessages,
        max_output_tokens: 256,
        request_params: params(serde_json::json!({"temperature": 0.2})),
        capabilities: ModelCapabilities::text_only(),
        compat: ModelCompat::default(),
    };
    let json = serde_json::to_string(&invocation).expect("serialize");
    assert!(!json.contains("api_key") && !json.contains("apiKey"));
    let decoded: rustx_model::invocation_config::ModelInvocationConfig =
        serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded, invocation);

    let request = ModelRequest {
        prompt_fallback_authorization: rustx_model::types::PromptFallbackAuthorization::default(),
        response_schema: None,
        response_byte_limit: None,
        continuation_source: None,
        images: std::collections::BTreeMap::new(),
        invocation,
        messages: rustx_model::selected_input::SelectedModelInput::default(),
        tools: Vec::new(),
        effective_system_prompt: String::new(),
        continuation: None,
    };
    assert_eq!(request.max_output_tokens(), 256);
    assert_eq!(request.model(), "wire-test");
}

/// Issue #456: a Model Profile authored as a JSON-encoded string in source TOML
/// resolves through the one model-resolution contract and reaches the final
/// provider body exactly, on every protocol, through the resolved adapter.
///
/// The final body is compared whole against the same invocation sent without
/// opaque parameters: the selected profile's complete object, overlaid by the
/// explicit overrides, is the *only* difference, nested values and JSON `null`
/// included. The output budget is the profile's default, spelled by the
/// adapter in its protocol's own field.
#[tokio::test]
async fn profile_presets_authored_as_json_strings_reach_exact_wire_bodies() {
    use {
        rustx::model::catalog::{MapCredentialEnvironment, ModelCatalog},
        rustx_declarations::model::catalog::ModelRef,
    };
    use {
        rustx::model::invocation::ModelBindingRegistry,
        rustx_declarations::model::session::ModelSelection,
    };
    for protocol in Protocol::ALL {
        let server = protocol.server().await;
        let (base_url, name, budget_field) = match protocol {
            Protocol::Chat => (
                server.url("/v1"),
                "openai_chat_completions",
                "max_completion_tokens",
            ),
            Protocol::Responses => (server.url("/v1"), "openai_responses", "max_output_tokens"),
            Protocol::Anthropic => (server.url(""), "anthropic_messages", "max_tokens"),
        };
        let source = format!(
            r#"
[providers.p]
protocol = "{name}"
base_url = "{base_url}"
api_key = "fixture-key"
[models."p/m"]
provider = "p"
id = "wire-test"
context_window = 128000
max_output_tokens = 8192
default_profile = "deep"
[models."p/m".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."p/m".profiles.deep]
max_output_tokens = 2048
request_params = '''
{{ "vendor": {{"mode": "deep", "budget": [1, null, {{"x": null}}]}},
   "explicit_null": null }}
'''
[models."p/m".profiles.quick]
request_params = '{{"temperature":0.2}}'
"#
        );
        let mut bodies = Vec::new();
        for (position, order) in [
            None,
            Some("[\"quick\", \"deep\"]"),
            Some("[\"deep\", \"quick\"]"),
        ]
        .into_iter()
        .enumerate()
        {
            let source = order.map_or_else(
                || source.clone(),
                |order| {
                    source.replace(
                        "default_profile = \"deep\"",
                        &format!("default_profile = \"deep\"\nreasoning_profile_order = {order}"),
                    )
                },
            );
            let catalog = ModelCatalog::from_toml_slice(source.as_bytes()).expect("catalog");
            let registry = ModelBindingRegistry::new(
                catalog
                    .resolve(&MapCredentialEnvironment::default())
                    .expect("resolved"),
            )
            .expect("registry");
            let mut selection = ModelSelection::of(ModelRef::parse("p/m").expect("reference"));
            selection.request_params =
                params(serde_json::json!({"metadata": {"trace": null}, "seed": 7}));
            let invocation = registry
                .resolve(&selection)
                .expect("default profile resolves");
            assert_eq!(invocation.profile().expect("profile").as_str(), "deep");

            let mut request =
                crate::common::simple_request(protocol.model_protocol(), "unused", "hi");
            request.invocation = invocation.invocation_config();
            let mut baseline = request.clone();
            baseline.invocation.request_params = RequestParams::new();
            for request in [request, baseline] {
                let events =
                    crate::common::collect_events(invocation.adapter().as_ref(), request).await;
                assert!(
                    matches!(events.last(), Some(ModelEvent::Completed { .. })),
                    "{}",
                    crate::common::describe_events(&events)
                );
            }
            let body: serde_json::Value =
                serde_json::from_str(&server.request_body(position * 2)).expect("JSON body");
            let baseline: serde_json::Value =
                serde_json::from_str(&server.request_body(position * 2 + 1)).expect("JSON body");
            bodies.push(body.clone());
            let opaque = serde_json::json!({
                "vendor": {"mode": "deep", "budget": [1, null, {"x": null}]},
                "explicit_null": null,
                "metadata": {"trace": null},
                "seed": 7
            });
            let mut expected = baseline.as_object().expect("object").clone();
            for (key, value) in opaque.as_object().expect("object") {
                assert!(
                    !expected.contains_key(key),
                    "{key} is not a runtime-owned field"
                );
                expected.insert(key.clone(), value.clone());
            }
            assert_eq!(body, serde_json::Value::Object(expected), "{name}");
            assert_eq!(body["model"], "wire-test", "{name}");
            assert_eq!(body["stream"], true, "{name}");
            assert_eq!(
                body[budget_field], 2048,
                "{name}: the profile default budget"
            );

            selection.max_output_tokens = Some(4096);
            assert_eq!(
                registry
                    .resolve(&selection)
                    .expect("budget")
                    .invocation_config()
                    .max_output_tokens,
                4096
            );
            for key in [
                "max_tokens",
                "max_completion_tokens",
                "max_output_tokens",
                "model",
                "stream",
            ] {
                let protected = rustx_host::request::protected_keys(protocol.model_protocol());
                if !protected.contains(&key) {
                    continue;
                }
                let mut contested = ModelSelection::of(ModelRef::parse("p/m").expect("reference"));
                contested.request_params = params(serde_json::json!({key: 1}));
                assert!(
                    matches!(
                        registry.resolve(&contested),
                        Err(rustx::model::ModelInvocationError::ProtectedKey(_))
                    ),
                    "{name}: {key}"
                );
            }
        }
        assert_eq!(
            bodies[0], bodies[1],
            "configured order changes no wire parameters"
        );
        assert_eq!(
            bodies[0], bodies[2],
            "reordering changes no wire parameters"
        );
    }
}

//! Regression tests for the unified model-visible context boundary.
//!
//! Skill guidance and Agent Status are settled before these adapters run. Skill
//! guidance is request-time system capability context, while Agent Status is a
//! canonical context fact. The adapters receive one frozen Effective System
//! Prompt and perform protocol translation only.

use rustx::message::content::TextBlock;
use rustx::message::types::{
    AssistantMessageBlock, InboundKind, MessageBlock, UserContentBlock, UserMessageBlock,
    UserSource,
};
use rustx::model::{ModelProtocol, ModelRequest, RequestIdentity, RequestSnapshot};
use rustx::runtime::identity::{AttemptId, CapabilityRevision, MessageId, TurnId};

const SYSTEM_TEXT: &str = "You are a helpful agent.";
const SKILL_TEXT: &str = "## Skills\n\n- pdf: Create PDF documents.\n";

fn request(protocol: ModelProtocol) -> ModelRequest {
    ModelRequest {
        prompt_fallback_authorization: rustx::model::types::PromptFallbackAuthorization::default(),
        response_schema: None,
        response_byte_limit: None,
        continuation_source: None,
        images: std::collections::BTreeMap::new(),
        invocation: crate::common::invocation(protocol, "m6-test"),
        messages: vec![
            rustx::model::ModelInputMessage::Canonical(MessageBlock::Assistant(
                AssistantMessageBlock {
                    aborted: false,
                    id: MessageId::new("msg-agent-1"),
                    content: vec![rustx::message::types::AssistantContentBlock::Text(
                        TextBlock {
                            text: "earlier turn".to_owned(),
                        },
                    )],
                },
            )),
            rustx::model::ModelInputMessage::Canonical(MessageBlock::User(UserMessageBlock {
                id: MessageId::new("msg-user-1"),
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "hello".to_owned(),
                })],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            })),
        ]
        .into(),
        tools: Vec::new(),
        effective_system_prompt: format!("{SYSTEM_TEXT}\n\n{SKILL_TEXT}"),
        continuation: None,
    }
}

#[tokio::test]
async fn anthropic_receives_only_the_frozen_effective_prompt() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        crate::common::sse_fixture("anthropic", "text.sse")
    })
    .await;
    let adapter = rustx::model::AnthropicMessagesAdapter::new(
        rustx::model::AnthropicAdapterConfig::new("test-key", server.url("")),
    );
    let events =
        crate::common::collect_events(&adapter, request(ModelProtocol::AnthropicMessages)).await;
    assert!(matches!(
        events.last(),
        Some(rustx::model::ModelEvent::Completed { .. })
    ));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let system = body["system"].as_array().expect("system array");
    assert_eq!(system.len(), 1);
    assert_eq!(system[0]["text"], format!("{SYSTEM_TEXT}\n\n{SKILL_TEXT}"));
    let messages = serde_json::to_string(&body["messages"]).expect("messages serialize");
    assert!(!messages.contains(SKILL_TEXT));
}

#[tokio::test]
async fn chat_completions_translates_the_prompt_without_mutating_user_facts() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        crate::common::sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let adapter = rustx::model::OpenAiChatCompletionsAdapter::new(
        rustx::model::OpenAiAdapterConfig::new("test-key", server.url("/v1")),
    );
    let events =
        crate::common::collect_events(&adapter, request(ModelProtocol::OpenAiChatCompletions))
            .await;
    assert!(matches!(
        events.last(),
        Some(rustx::model::ModelEvent::Completed { .. })
    ));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    let messages = body["messages"].as_array().expect("messages array");
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(
        messages[0]["content"],
        format!("{SYSTEM_TEXT}\n\n{SKILL_TEXT}")
    );
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[2]["role"], "user");
    assert!(!messages[2].to_string().contains(SKILL_TEXT));
}

#[tokio::test]
async fn responses_keeps_the_prompt_across_a_continuation_boundary() {
    let server = crate::common::FixtureServer::start(|_attempt, _head| {
        crate::common::sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let adapter = rustx::model::OpenAiResponsesAdapter::new(
        rustx::model::OpenAiAdapterConfig::new("test-key", server.url("/v1")),
    );
    let mut request = request(ModelProtocol::OpenAiResponses);
    request.continuation = Some(
        rustx::runtime::continuation::ProviderContinuationState::OpenAiResponses(
            rustx::runtime::continuation::OpenAiResponsesContinuation::Stored {
                previous_response_id: "resp_1".to_owned(),
            },
        ),
    );
    crate::common::bind_accepted_continuation_source(&mut request, 0);
    let events = crate::common::collect_events(&adapter, request).await;
    assert!(matches!(
        events.last(),
        Some(rustx::model::ModelEvent::Completed { .. })
    ));
    let body: serde_json::Value =
        serde_json::from_str(&server.request_body(0)).expect("request body is JSON");
    assert_eq!(body["previous_response_id"], "resp_1");
    assert_eq!(
        body["instructions"],
        format!("{SYSTEM_TEXT}\n\n{SKILL_TEXT}")
    );
}

#[tokio::test]
async fn empty_effective_prompt_emits_no_system_authority_in_any_protocol() {
    let chat_server = crate::common::FixtureServer::start(|_attempt, _head| {
        crate::common::sse_fixture("openai_chat", "plain_text.sse")
    })
    .await;
    let mut chat_request = request(ModelProtocol::OpenAiChatCompletions);
    chat_request.effective_system_prompt.clear();
    let chat = rustx::model::OpenAiChatCompletionsAdapter::new(
        rustx::model::OpenAiAdapterConfig::new("test-key", chat_server.url("/v1")),
    );
    crate::common::collect_events(&chat, chat_request).await;
    let chat_body: serde_json::Value =
        serde_json::from_str(&chat_server.request_body(0)).expect("chat body");
    assert!(
        chat_body["messages"]
            .as_array()
            .expect("chat messages")
            .iter()
            .all(|message| message["role"] != "system")
    );

    let responses_server = crate::common::FixtureServer::start(|_attempt, _head| {
        crate::common::sse_fixture("openai_responses", "plain_text.sse")
    })
    .await;
    let mut responses_request = request(ModelProtocol::OpenAiResponses);
    responses_request.effective_system_prompt.clear();
    let responses = rustx::model::OpenAiResponsesAdapter::new(
        rustx::model::OpenAiAdapterConfig::new("test-key", responses_server.url("/v1")),
    );
    crate::common::collect_events(&responses, responses_request).await;
    let responses_body: serde_json::Value =
        serde_json::from_str(&responses_server.request_body(0)).expect("responses body");
    assert!(responses_body.get("instructions").is_none());

    let anthropic_server = crate::common::FixtureServer::start(|_attempt, _head| {
        crate::common::sse_fixture("anthropic", "text.sse")
    })
    .await;
    let mut anthropic_request = request(ModelProtocol::AnthropicMessages);
    anthropic_request.effective_system_prompt.clear();
    let anthropic = rustx::model::AnthropicMessagesAdapter::new(
        rustx::model::AnthropicAdapterConfig::new("test-key", anthropic_server.url("")),
    );
    crate::common::collect_events(&anthropic, anthropic_request).await;
    let anthropic_body: serde_json::Value =
        serde_json::from_str(&anthropic_server.request_body(0)).expect("anthropic body");
    assert!(anthropic_body.get("system").is_none());
}

#[test]
fn effective_prompt_is_part_of_projection_measurement() {
    let engine = rustx::context::ContextEngine::new(
        rustx::context::ContextConfig {
            context_window_tokens: 2_000,
            reserve_tokens: 0,
            keep_recent_tokens: 0,
        },
        std::sync::Arc::new(rustx::context::DefaultTokenEstimator),
    )
    .expect("engine");
    let without = engine.build_projection_input(
        rustx::conversation::SurfaceRevision::INITIAL,
        rustx::model::SelectedModelInput::default(),
        &[],
        None,
        "",
    );
    let with_prompt = engine.build_projection_input(
        rustx::conversation::SurfaceRevision::INITIAL,
        rustx::model::SelectedModelInput::default(),
        &[],
        None,
        SKILL_TEXT,
    );
    assert!(with_prompt.estimated_input.input_tokens > without.estimated_input.input_tokens);
    assert_ne!(with_prompt.fingerprint(), without.fingerprint());
}

#[test]
fn request_snapshot_reconstructs_exactly_after_live_state_changes() {
    let mut conversation = rustx::conversation::ConversationState::new();
    conversation
        .commit(MessageBlock::User(UserMessageBlock {
            id: MessageId::new("historical-user"),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "historical input".to_owned(),
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        }))
        .expect("commit historical message");
    let historical_revision = conversation.revision();
    let mut snapshot = RequestSnapshot::new(rustx::runtime::types::ApprovalMode::FullAccess,
        RequestIdentity {
            attempt_id: AttemptId::new("attempt-snapshot"),
            turn: TurnId::new("turn-1"),
            retry_number: 0,
        },
            rustx::context::resources::LedgerFrontier((historical_revision).get()),
        "## Skills\n\n<available_skills>\n  <skill>\n    <name>pdf</name>\n    <description>PDF guidance.</description>\n    <location>/workspace/.agents/skills/pdf/SKILL.md</location>\n  </skill>\n</available_skills>"
            .to_owned(),
        Vec::new(),
        rustx::runtime::RuntimeResourceRevision::new(1),
        crate::common::invocation(ModelProtocol::OpenAiChatCompletions, "frozen-model"),
        128_000,
        None,
        Vec::new(),
        CapabilityRevision::new(7),
        rustx::context::ContextGeneration {
            id: 1,
            contributors: Vec::new(),
        },
        None,
        Vec::new(),
    );
    snapshot
        .freeze_input(
            &rustx::runtime::identity::ConversationId::new(
                "conv_5cdad274-a06f-7a35-8b6c-e0beb9470e1f",
            ),
            &rustx::model::ModelRequest {
                prompt_fallback_authorization:
                    rustx::model::types::PromptFallbackAuthorization::default(),
                response_schema: None,
                response_byte_limit: None,
                continuation_source: None,
                images: rustx::model::images::ResolvedImages::new(),
                invocation: snapshot.invocation.clone(),
                messages: rustx::model::input::canonical_input(
                    &conversation.active_messages().unwrap(),
                )
                .into(),
                tools: snapshot.tool_definitions.clone(),
                effective_system_prompt: snapshot.effective_system_prompt.clone(),
                continuation: snapshot.continuation.clone(),
            },
        )
        .unwrap();
    let expected = snapshot
        .reconstruct(&conversation)
        .expect("historical request reconstructs");

    conversation
        .commit(MessageBlock::User(UserMessageBlock {
            id: MessageId::new("live-user"),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "live state must not leak backward".to_owned(),
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        }))
        .expect("commit later live message");
    assert_ne!(conversation.revision(), historical_revision);

    let rebuilt = snapshot
        .reconstruct(&conversation)
        .expect("historical request remains reconstructable");
    assert_eq!(rebuilt, expected);
    assert_eq!(
        rebuilt.effective_system_prompt,
        "## Skills\n\n<available_skills>\n  <skill>\n    <name>pdf</name>\n    <description>PDF guidance.</description>\n    <location>/workspace/.agents/skills/pdf/SKILL.md</location>\n  </skill>\n</available_skills>",
        "historical reconstruction uses the frozen prompt and never rediscovers Skills"
    );
    assert_eq!(rebuilt.messages.len(), 1);
    assert_eq!(rebuilt.messages[0], expected.messages[0]);

    let encoded = serde_json::to_string(&snapshot).expect("serialize snapshot");
    let decoded: RequestSnapshot = serde_json::from_str(&encoded).expect("deserialize snapshot");
    assert_eq!(decoded, snapshot, "the frozen boundary is reconstructable");
}

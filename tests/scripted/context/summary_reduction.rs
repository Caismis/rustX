//! A smaller primary can require reducing an existing Summary on its own.
use super::super::support;
use std::sync::Arc;
use std::time::Duration;

use rustx::context::{DefaultTokenEstimator, TokenEstimator, bytes_to_tokens};
use rustx::durable::ProjectionStore;
use rustx::message::content::TextBlock;
use rustx::message::types::{
    ContentBlockIndex, InboundKind, MessageBlock, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx::model::catalog::ModelRef;
use rustx::model::session::{AuxiliaryModelPolicy, SessionModelConfig, SessionModelState};
use rustx::model::{ModelAdapter, ModelEvent, ModelFinishReason, ModelProtocol, RequestParams};
use rustx::runtime::identity::{ConversationId, MessageId};
use rustx::runtime_client::types::{RequestId, RuntimeClientRequest};
use rustx::runtime_client::{EventDelivery, RUNTIME_CLIENT_PROTOCOL_VERSION, RuntimeClientEvent};
use support::fake::{FakeModel, FakeStep};
use support::model::{FixtureModel, ScriptedAdapterFactory, fixture_registry};
use support::runtime_client_fixture::RuntimeClientFixture;

fn completion(text: String) -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text,
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]
}

fn summary(goal: &str, critical_context: &[String]) -> Vec<FakeStep> {
    completion(
        serde_json::json!({
            "goal": goal,
            "constraints_and_preferences": [],
            "progress": {"done": [], "in_progress": [], "blocked": []},
            "key_decisions": [], "next_steps": [], "critical_context": critical_context
        })
        .to_string(),
    )
}

// Price cumulative components so rounding happens once, as in admission.
fn report_input(request: &rustx::model::ModelRequest) -> u64 {
    let estimator = DefaultTokenEstimator;
    let messages = bytes_to_tokens(
        request
            .messages
            .visible_bytes(0..request.messages.len())
            .unwrap(),
    );
    let fixed = if request.model() == "summary" {
        let empty = crate::context::summarizer::summary_model_input("");
        // serialized_bytes also includes the empty tool array.
        bytes_to_tokens(DefaultTokenEstimator::serialized_bytes(&empty.messages, "", &[]) - 2)
    } else {
        0
    };
    let with_tools = estimator.estimate_selected(&request.messages, "", &request.tools);
    let with_system = estimator.estimate_selected(
        &request.messages,
        &request.effective_system_prompt,
        &request.tools,
    );
    let total = estimator.estimate_frozen_request(request);
    eprintln!(
        "{} estimated tokens: instruction/wrapper={fixed} remaining messages={} tools={} system={} native schema={} total={total} reserved output={}",
        request.model(),
        messages - fixed,
        with_tools - messages,
        with_system - with_tools,
        total - with_system,
        request.max_output_tokens()
    );
    total
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // One runtime proves model switching, reduction and fresh-input retention.
async fn smaller_primary_reduces_summary_only_history_and_preserves_fresh_input() {
    // Scripted facts check handoff plumbing only. Semantic quality needs a live model.
    let handoff = "37 tests passed. Handoff to Li pending. Do not deploy.";
    let adapter = Arc::new(FakeModel::new(vec![
        summary(
            &format!("OLD-SUMMARY {handoff} {}", "s".repeat(3_800)),
            &["c".repeat(3_800)],
        ),
        summary(
            &format!("SHORTER-ONE {handoff} {}", "s".repeat(3_750)),
            &["c".repeat(3_750)],
        ),
        summary(
            &format!("SHORTER-TWO {handoff} {}", "s".repeat(3_700)),
            &["c".repeat(3_700)],
        ),
        summary(&format!("REDUCED-SUMMARY {handoff}"), &[]),
        completion("finished".into()),
    ]));
    let models = [
        FixtureModel::text("fixture/large", ModelProtocol::OpenAiChatCompletions)
            .with_context_window(100_000)
            .with_max_output_tokens(128),
        FixtureModel::text("fixture/small", ModelProtocol::OpenAiChatCompletions)
            .with_context_window(2_048)
            .with_max_output_tokens(128),
        FixtureModel::text("fixture/summary", ModelProtocol::OpenAiChatCompletions)
            .with_context_window(100_000)
            .with_max_output_tokens(4_096),
    ];
    let registry = fixture_registry(
        &models,
        &ScriptedAdapterFactory::new(adapter.clone() as Arc<dyn ModelAdapter>),
    );
    let config = |model: &str| SessionModelConfig {
        auxiliary: AuxiliaryModelPolicy::Explicit {
            model: ModelRef::parse("fixture/summary").unwrap(),
            profile: crate::model::AuxiliaryProfileSelection::ModelDefault,
            request_params: RequestParams::new(),
            max_output_tokens: None,
        },
        ..SessionModelConfig::of(ModelRef::parse(model).unwrap())
    };
    let session = SessionModelState::new(registry, config("fixture/large")).unwrap();
    let history = vec![MessageBlock::User(UserMessageBlock {
        id: MessageId::new("old-history"),
        content: vec![UserContentBlock::Text(TextBlock {
            text: format!("OLD-HISTORY {handoff} {}", "h".repeat(20_000)),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    })];
    let conversation = "conv_01900000-0000-7000-8000-000000000481";
    let fixture = RuntimeClientFixture::builder(conversation)
        .session_model(session)
        .durable_history(history)
        .build()
        .await;
    let host = &fixture.host;
    let (attachment, _) = host.attach(RUNTIME_CLIENT_PROTOCOL_VERSION).unwrap();
    fixture
        .runtime
        .compact_context(None, None)
        .await
        .expect("first checkpoint");
    host.projection_settled().await;
    let store = rustx::durable::SqliteConversationStore::open(
        ConversationId::new(conversation),
        &fixture
            .workspace_root()
            .parent()
            .unwrap()
            .join("conversation.sqlite"),
    )
    .unwrap();
    let original_coverage = store
        .projection_head()
        .unwrap()
        .unwrap()
        .candidate
        .prefix_coverage
        .unwrap();
    let before = store.projected_history().unwrap();
    assert_eq!(
        before.messages.len(),
        1,
        "checkpoint contains only the Summary"
    );
    assert!(matches!(
        &before.messages[0],
        rustx::model::ModelInputMessage::Derived(_)
    ));
    let start = rustx::context::checkpoint::ProjectionActivationId(0);
    assert_eq!(store.projection_timeline(start, 64).unwrap().len(), 1);
    host.model_set(config("fixture/small")).unwrap();
    let subscription = attachment
        .subscribe_events(host.checkpoint().unwrap().cursor)
        .unwrap();
    let response = attachment
        .handle_request_async(RuntimeClientRequest::SubmitInbound {
            id: RequestId::new(1),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "FRESH-INPUT".into(),
            })],
        })
        .await;
    assert!(response.error.is_none(), "{response:?}");
    let outcome = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let EventDelivery::Event(event) = subscription.next().await else {
                panic!("subscription closed")
            };
            if let Some(outcome) = event.event.facts().iter().find_map(|fact| match fact {
                RuntimeClientEvent::AttemptSettled { outcome, .. } => Some(outcome.clone()),
                _ => None,
            }) {
                break outcome;
            }
        }
    })
    .await
    .expect("attempt settles");
    assert!(
        matches!(
            outcome,
            rustx::runtime_client::event::RuntimeClientOutcome::Completed { .. }
        ),
        "{outcome:?}"
    );
    let requests = adapter.requests();
    assert_eq!(requests.len(), 5, "four Summary calls and one primary");
    let estimates = requests.iter().map(report_input).collect::<Vec<_>>();
    for (request, marker) in
        requests
            .iter()
            .zip(["OLD-HISTORY", "OLD-SUMMARY", "SHORTER-ONE", "SHORTER-TWO"])
    {
        assert_eq!(request.model(), "summary");
        let input = serde_json::to_string(&request.messages).unwrap();
        assert!(input.contains(marker) && input.contains(handoff));
        assert!(!input.contains("FRESH-INPUT"));
        assert!(request.response_byte_limit.is_some());
    }
    assert!(estimates[3] < estimates[2]);
    assert_eq!(requests[4].model(), "small");
    assert!(estimates[4] + u64::from(requests[4].max_output_tokens()) <= 2_048);
    let wire = serde_json::to_string(&requests[4].messages).unwrap();
    assert!(wire.contains(handoff));
    assert!(wire.contains("REDUCED-SUMMARY"));
    assert!(wire.contains("FRESH-INPUT"));
    assert!(!wire.contains("OLD-SUMMARY"));
    assert_eq!(store.projection_timeline(start, 64).unwrap().len(), 2);
    let reduced_coverage = store
        .projection_head()
        .unwrap()
        .unwrap()
        .candidate
        .prefix_coverage
        .unwrap();
    assert_eq!(reduced_coverage.root, original_coverage.root);
    assert_eq!(
        reduced_coverage.retired_through, original_coverage.retired_through,
        "current-owner reduction preserves coverage rather than inventing advancement"
    );
    let after = store.projected_history().unwrap();
    assert!(
        after.messages.iter().any(|message| matches!(
            message.as_canonical(),
            Some(MessageBlock::User(user)) if user.content.iter().any(|block| matches!(
                block, UserContentBlock::Text(text) if text.text == "FRESH-INPUT"
            ))
        )),
        "fresh input remains an active canonical message"
    );
}

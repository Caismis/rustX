use super::super::{common, support};

use std::sync::Arc;
use std::time::Duration;

use rustx::model::session::{AuxiliaryModelPolicy, SessionModelConfig, SessionModelState};
use rustx::model::snapshot::RequestSnapshot;
use rustx::session_view::{
    RuntimeAttachment, ViewCursor, ViewDelivery, ViewError, ViewHost, ViewSubscription,
};
use rustx::tools::executor::ToolRegistry;
use rustx_declarations::model::catalog::ModelRef;
use rustx_model::types::ModelRequest;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    AssistantContentBlock, ContentBlockIndex, ContextKind, InboundKind, MessageBlock,
    UserContentBlock,
};
use rustx_transcript::runtime::continuation::{AnthropicContinuation, ProviderContinuationState};
use support::fake::{
    FakeModel, FakeStep, FakeTool, ScriptedCall, model_release, success_result, tool_call_events,
};
use support::model::{
    FixtureModel, ScriptedAdapterFactory, fixture_registry, scripted_session_model,
};
use support::session_view_fixture::ViewFixture;
use {
    rustx::context::{AgentStatusClock, AgentStatusConfig, AgentStatusEngine},
    rustx_transcript::message::types::AgentStatusModuleId,
};
use {
    rustx_declarations::model::protocol::ModelProtocol,
    rustx_declarations::model::request_params::RequestParams,
    rustx_host::adapter::ModelAdapter,
    rustx_model::error::{ModelError, ModelErrorKind},
    rustx_model::event::ModelEvent,
    rustx_transcript::model::finish::ModelFinishReason,
};

const LIVENESS: Duration = Duration::from_mins(2);

#[derive(Debug, Clone, Copy)]
struct FixedStatusClock;

impl AgentStatusClock for FixedStatusClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-08-07T12:00:00Z")
            .expect("fixed clock")
            .with_timezone(&chrono::Utc)
    }
}

fn counting_status_engine(seam: rustx::context::AgentStatusTestSeam) -> AgentStatusEngine {
    AgentStatusEngine::new(AgentStatusConfig::default(), Arc::new(FixedStatusClock))
        .with_test_seam(seam)
}

use rustx::runtime::identity::AttemptId;
use rustx::session_view::checkpoint::ViewCheckpoint;
async fn completed(
    subscription: &ViewSubscription,
    previous: Option<AttemptId>,
) -> Arc<ViewCheckpoint> {
    tokio::time::timeout(LIVENESS, async {
        loop {
            let (ViewDelivery::View { view, .. } | ViewDelivery::Delta { view, .. }) =
                subscription.next().await
            else {
                panic!("latest view")
            };
            if let Some(attempt) = &view.snapshot.attempt
                && attempt.attempt_id != previous
                && let rustx::session_view::ViewAttemptPhase::Settled { outcome } = &attempt.phase
            {
                assert!(
                    matches!(
                        outcome,
                        rustx::session_view::event::ViewOutcome::Completed { .. }
                    ),
                    "{outcome:?}"
                );
                return view;
            }
        }
    })
    .await
    .expect("attempt completion")
}
fn compaction(view: &ViewCheckpoint) -> (String, u64) {
    (
        view.snapshot
            .attempt
            .as_ref()
            .unwrap()
            .attempt_id
            .as_ref()
            .unwrap()
            .as_str()
            .to_owned(),
        view.snapshot
            .context
            .latest_compaction
            .as_ref()
            .unwrap()
            .generation,
    )
}

fn canonical_keys(
    attachment: &RuntimeAttachment,
    checkpoint: &rustx::session_view::checkpoint::ViewCheckpoint,
) -> Vec<rustx::runtime::identity::MessageId> {
    let mut keys = Vec::new();
    let mut offset = 0;
    loop {
        let response = attachment.checkpoint_page(&checkpoint.read_cut, "messages", offset, 4);
        let Ok(page) = response else {
            panic!("same-cut canonical directory: {:?}", response.err())
        };
        assert_eq!(page.read_cut, checkpoint.read_cut);
        assert_eq!(page.domain, "messages");
        assert!(page.items.len() <= 4);
        assert!(rustx_observation::bounded::bounded_bytes(&page, 786_432).is_some());
        for item in page.items {
            assert_eq!(item.offset, keys.len() as u64);
            assert_eq!(item.identity, format!("ledger:{}", item.offset + 1));
            let message: MessageBlock = rustx_observation::structural_json::decode(
                item.value
                    .expect("the finite fixture message is materialized"),
            )
            .expect("same-cut original canonical Message");
            keys.push(message.id().clone());
        }
        let Some(next) = page.next_offset else {
            assert_eq!(keys.len() as u64, page.total);
            return keys;
        };
        assert!(next > offset);
        assert_eq!(next, keys.len() as u64);
        offset = next;
    }
}

fn text(value: &str) -> Vec<UserContentBlock> {
    vec![UserContentBlock::Text(TextBlock {
        text: value.to_owned(),
    })]
}

fn turn_text(value: String) -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: value,
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]
}

fn summary_turn(value: &str) -> Vec<FakeStep> {
    turn_text(
        serde_json::json!({
            "goal": value,
            "constraints_and_preferences": [],
            "progress": {"done": [], "in_progress": [], "blocked": []},
            "key_decisions": [],
            "next_steps": [],
            "critical_context": [],
            "retrieval_cues": []
        })
        .to_string(),
    )
}

fn historical_output(label: &str) -> String {
    use std::fmt::Write as _;
    let mut entries = String::new();
    for index in 0..96 {
        write!(entries, "step-{index:03};").unwrap();
    }
    format!("{label}: {entries}")
}

fn overflow_turn() -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::Failed {
            error: ModelError {
                kind: ModelErrorKind::ContextWindowExceeded,
                message: "context window exceeded".to_owned(),
                retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
                retry_after_ms: None,
                provider_code: None,
                context_overflow: None,
                malformed_tool_proposal: None,
                timeout_phase: None,
                generation: None,
            },
        }),
    ]
}

fn attach(host: &ViewHost) -> (RuntimeAttachment, ViewSubscription) {
    let attachment = host.attach().expect("attach");
    let subscription = attachment
        .subscribe_view(ViewCursor::new(0))
        .expect("subscribe");
    (attachment, subscription)
}

async fn submit(attachment: &RuntimeAttachment, value: &str) -> Option<AttemptId> {
    let previous = attachment
        .checkpoint()
        .unwrap()
        .snapshot
        .attempt
        .and_then(|a| a.attempt_id);
    let response = attachment.submit_inbound(text(value)).await;
    assert!(response.is_ok(), "submit must be accepted: {response:?}");
    previous
}

async fn await_request_history_len(host: &ViewHost, expected: usize) {
    tokio::time::timeout(LIVENESS, async {
        loop {
            let count = common::request_snapshots(&host.request_history()).len();
            if count == expected {
                return;
            }
            if let Ok(checkpoint) = host.checkpoint()
                && let Some(attempt) = &checkpoint.snapshot.attempt
                && let rustx::session_view::snapshot::ViewAttemptPhase::Settled { outcome } = &attempt.phase
            {
                assert!(matches!(outcome, rustx::session_view::event::ViewOutcome::Completed { .. }),
                    "attempt settled before {expected} request snapshots: {outcome:?} (found {count}); compaction={:?}", checkpoint.snapshot.context.compaction_error);
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("request history transfer must settle");
}

async fn await_ledger(host: &ViewHost, store: &rustx_session::Session) -> Vec<MessageBlock> {
    tokio::time::timeout(LIVENESS, async {
        loop {
            if host.host_ledger().is_some() {
                return store
                    .load_canonical()
                    .expect("explicit canonical execution audit");
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the runtime must re-own the conversation state after settlement")
}

fn reconstruct_at(host: &ViewHost, index: usize) -> (RequestSnapshot, ModelRequest) {
    let history = host.request_history();
    let snapshot = common::request_snapshots(&history)[index].clone();
    let request = host
        .reconstruct_request(&snapshot.identity)
        .expect("retained request reconstructs");
    (snapshot, request)
}

fn request_wire(messages: &rustx_model::selected_input::SelectedModelInput) -> String {
    serde_json::to_string(
        &messages
            .iter()
            .map(rustx_model::input::ModelInputMessage::view)
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

fn wire<T: serde::Serialize>(messages: &T) -> String {
    serde_json::to_string(messages).expect("canonical messages serialize")
}

fn projection_count(store: &rustx_session::Session) -> usize {
    store
        .projection_timeline(
            rustx_model::context::checkpoint::ProjectionActivationId(0),
            64,
        )
        .unwrap()
        .len()
}

fn mixed_compaction_summaries(messages: &rustx_model::selected_input::SelectedModelInput) -> usize {
    messages
        .iter()
        .filter(|message| {
            matches!(
                message,
                rustx_model::input::ModelInputMessage::Derived(derived) if derived.transformations.contains(&rustx_model::projected::SemanticTransformation::Summary)
            )
        })
        .count()
}

fn is_agent_status(message: &MessageBlock) -> bool {
    matches!(
        message,
        MessageBlock::User(user)
            if matches!(
                &user.kind,
                InboundKind::Context(ContextKind::AgentStatus(_))
            )
    )
}

fn is_permission_reminder(message: &MessageBlock) -> bool {
    matches!(message, MessageBlock::User(user)
    if user.source == rustx_transcript::message::types::UserSource::Runtime
        && user.kind == InboundKind::Context(ContextKind::NativeEnvironment)
        && user.content == vec![UserContentBlock::Text(TextBlock {
            text: format!("<system-reminder>\n{}\n</system-reminder>",
                rustx_transcript::runtime::permission::reminder::permission_reminder_text(
                    rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess)),
        })])
}

fn assert_tool_units_complete(
    messages: &rustx_model::selected_input::SelectedModelInput,
    context: &str,
) {
    let mut calls: Vec<String> = Vec::new();
    let mut results: Vec<String> = Vec::new();
    for message in messages {
        match message.as_canonical() {
            Some(MessageBlock::Assistant(assistant)) => {
                for block in &assistant.content {
                    if let AssistantContentBlock::ToolCall(call) = block {
                        calls.push(call.id.as_str().to_owned());
                    }
                }
            }
            Some(MessageBlock::Tool(tool)) => {
                let id = tool.tool_call_id.as_str().to_owned();
                assert!(
                    calls.contains(&id),
                    "tool result {id} without its preceding call in {context}"
                );
                results.push(id);
            }
            Some(MessageBlock::User(_)) | None => {}
        }
    }
    for id in &calls {
        assert!(
            results.contains(id),
            "tool call {id} without its result in {context}"
        );
    }
}

use super::runtime_integration::assert_reminder_activation_refresh;
fn anthropic_state(signature: &str) -> ProviderContinuationState {
    ProviderContinuationState::Anthropic(AnthropicContinuation {
        opaque: serde_json::json!({"type":"thinking", "thinking":"native reasoning", "signature": signature}).into(),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_proactive_compaction_preserves_canonical_evidence_through_the_runtime() {
    const WINDOW: u64 = 4_096;
    const OUTPUT: u32 = 128;
    const FILLER_BYTES: usize = 16_000;

    let filler_one = format!("FILLER-ONE-MARKER {}", "x".repeat(FILLER_BYTES));
    let filler_two = format!("FILLER-TWO-MARKER {}", "y".repeat(FILLER_BYTES));

    let adapter: Arc<FakeModel> = Arc::new(FakeModel::new(vec![
        turn_text(filler_one.clone()),
        summary_turn("SUMMARY-ONE covers filler one"),
        turn_text(filler_two.clone()),
        summary_turn("SUMMARY-TWO supersedes summary one"),
        turn_text("final answer".to_owned()),
    ]));
    let primary = FixtureModel::text(
        "fixture/primary-model",
        ModelProtocol::OpenAiChatCompletions,
    )
    .with_context_window(WINDOW)
    .with_max_output_tokens(OUTPUT);
    let summary = FixtureModel::text(
        "fixture/summary-model",
        ModelProtocol::OpenAiChatCompletions,
    )
    .with_context_window(100_000)
    .with_max_output_tokens(256);
    let registry = fixture_registry(
        &[primary, summary],
        &ScriptedAdapterFactory::new(adapter.clone() as Arc<dyn ModelAdapter>),
    );
    let session_model = SessionModelState::new(
        registry,
        SessionModelConfig {
            auxiliary: AuxiliaryModelPolicy::Explicit {
                model: ModelRef::parse("fixture/summary-model").expect("valid reference"),
                profile: crate::model::AuxiliaryProfileSelection::ModelDefault,
                request_params: RequestParams::new(),
                max_output_tokens: None,
            },
            ..SessionModelConfig::of(
                ModelRef::parse("fixture/primary-model").expect("valid reference"),
            )
        },
    )
    .expect("the session model resolves");

    let status_seam = rustx::context::AgentStatusTestSeam::new();
    let fixture = ViewFixture::builder("conv_1778c31f-3925-7199-9ba6-e52366afec4a")
        .session_model(session_model)
        .status_engine(counting_status_engine(status_seam.clone()))
        .build()
        .await;
    let host = &fixture.host;
    let (attachment, subscription) = attach(host);

    let previous = submit(&attachment, "turn one").await;
    completed(&subscription, previous).await;
    await_request_history_len(host, 1).await;
    let (_, r1_early) = reconstruct_at(host, 0);

    let previous = submit(&attachment, "turn two").await;
    let events_two = completed(&subscription, previous).await;
    await_request_history_len(host, 2).await;
    let (_, r1_mid) = reconstruct_at(host, 0);
    let (_, r2_mid) = reconstruct_at(host, 1);

    let previous = submit(&attachment, "turn three").await;
    let events_three = completed(&subscription, previous).await;
    await_request_history_len(host, 3).await;

    let requests = adapter.requests();
    assert_eq!(requests.len(), 5, "three primaries plus two summaries");
    assert_eq!(requests[0].model(), "primary-model");
    assert_eq!(requests[1].model(), "summary-model");
    assert_eq!(requests[2].model(), "primary-model");
    assert_eq!(requests[3].model(), "summary-model");
    assert_eq!(requests[4].model(), "primary-model");

    for summary_request in [&requests[1], &requests[3]] {
        assert_eq!(
            summary_request.tools,
            [] as [rustx_transcript::tools::types::ModelToolDefinition; 0]
        );
        let format = summary_request
            .response_schema
            .as_ref()
            .expect("Summary schema");
        assert!(
            summary_request
                .effective_system_prompt
                .ends_with(&format.schema.prompt_instruction())
        );
        assert_eq!(summary_request.continuation, None);
    }
    assert!(request_wire(&requests[1].messages).contains("FILLER-ONE-MARKER"));
    let summary_two_input = request_wire(&requests[3].messages);
    assert!(
        summary_two_input.contains("SUMMARY-ONE covers filler one"),
        "the second compaction's span retired the still-active first summary"
    );
    assert!(summary_two_input.contains("FILLER-TWO-MARKER"));

    let r1_wire = request_wire(&requests[0].messages);
    assert!(r1_wire.contains("turn one"));
    assert!(r1_wire.contains("Current time:"));
    assert_eq!(mixed_compaction_summaries(&requests[0].messages), 0);

    assert_eq!(
        requests[2].messages.len(),
        4,
        "[sum1, in2, st2, permission]"
    );
    assert_eq!(mixed_compaction_summaries(&requests[2].messages), 1);
    let r2_wire = request_wire(&requests[2].messages);
    assert!(r2_wire.contains("SUMMARY-ONE covers filler one"));
    assert!(
        !r2_wire.contains("FILLER-ONE-MARKER"),
        "the retired filler never appears in a rebuilt request"
    );
    assert!(r2_wire.contains("turn two"));
    assert!(r2_wire.contains("Current time:"));

    assert_eq!(
        requests[4].messages.len(),
        4,
        "[sum2, in3, st3, permission]"
    );
    assert_eq!(mixed_compaction_summaries(&requests[4].messages), 1);
    let r3_wire = request_wire(&requests[4].messages);
    assert!(r3_wire.contains("SUMMARY-TWO supersedes summary one"));
    assert!(
        !r3_wire.contains("SUMMARY-ONE covers filler one"),
        "the retired first summary never resurrects beside the second"
    );
    assert!(!r3_wire.contains("FILLER-ONE-MARKER"));
    assert!(!r3_wire.contains("FILLER-TWO-MARKER"));
    assert!(r3_wire.contains("turn three"));
    assert!(r3_wire.contains("Current time:"));

    let history = host.request_history();
    let snapshots = common::request_snapshots(&history);
    assert_eq!(snapshots.len(), 3);
    assert!(snapshots.iter().all(|s| s.identity.retry_number == 0));
    let attempt_ids: Vec<&str> = snapshots
        .iter()
        .map(|s| s.identity.attempt_id.as_str())
        .collect();
    assert_eq!(
        attempt_ids,
        [
            "conv_1778c31f-3925-7199-9ba6-e52366afec4a-attempt-0",
            "conv_1778c31f-3925-7199-9ba6-e52366afec4a-attempt-1",
            "conv_1778c31f-3925-7199-9ba6-e52366afec4a-attempt-2"
        ]
    );
    crate::scripted_suites::support::audit::assert_primary_input_trace(
        fixture.runtime.tool_runtime().durable_store().as_ref(),
        &[false, true, true],
    );
    assert!(snapshots[0].canonical_frontier < snapshots[1].canonical_frontier);
    assert!(snapshots[1].canonical_frontier < snapshots[2].canonical_frontier);

    let (_, r1_late) = reconstruct_at(host, 0);
    let (_, r2_late) = reconstruct_at(host, 1);
    let (_, r3_late) = reconstruct_at(host, 2);
    assert_eq!(r1_early, r1_mid);
    assert_eq!(r1_mid, r1_late);
    assert_eq!(r2_mid, r2_late);
    assert_eq!(r1_late, requests[0]);
    assert_eq!(r2_late, requests[2]);
    assert_eq!(r3_late, requests[4]);

    let ledger = await_ledger(
        host,
        fixture.runtime.tool_runtime().durable_store().as_ref(),
    )
    .await;
    assert_eq!(
        ledger.len(),
        12,
        "three turns each contain inbound, status, permissions and an answer"
    );
    for index in [0, 4, 8] {
        assert!(matches!(&ledger[index], MessageBlock::User(u) if u.kind == InboundKind::Message));
    }
    for (generation, index) in [1, 5, 9].into_iter().enumerate() {
        assert!(is_agent_status(&ledger[index]));
        let metadata = ledger[index].agent_status_metadata().unwrap();
        assert_eq!(metadata.compaction_generation(), generation as u64);
        if generation > 0 {
            assert!(
                metadata.time_reasons().contains(
                    &rustx_transcript::context::status::TimeReminderReason::AfterCompaction
                )
            );
        }
    }
    for index in [2, 6, 10] {
        assert!(is_permission_reminder(&ledger[index]));
    }
    for index in [3, 7, 11] {
        assert!(matches!(&ledger[index], MessageBlock::Assistant(_)));
    }
    assert_eq!(
        projection_count(fixture.runtime.tool_runtime().durable_store().as_ref()),
        2
    );
    let ledger_wire = wire(&ledger);
    assert!(
        ledger_wire.contains("FILLER-ONE-MARKER"),
        "the ledger retains the retired filler verbatim"
    );
    assert!(ledger_wire.contains("FILLER-TWO-MARKER"));
    assert!(!ledger_wire.contains("SUMMARY-ONE covers filler one"));
    assert!(ledger_wire.contains("Current time:"));

    let compacted = [compaction(&events_two), compaction(&events_three)];
    assert_eq!(
        compacted,
        [
            (
                "conv_1778c31f-3925-7199-9ba6-e52366afec4a-attempt-1".to_owned(),
                1
            ),
            (
                "conv_1778c31f-3925-7199-9ba6-e52366afec4a-attempt-2".to_owned(),
                2
            )
        ]
    );
    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(snapshot.context.compaction_count, 2);
    assert_eq!(
        snapshot
            .context
            .latest_compaction
            .as_ref()
            .expect("a latest compaction view")
            .generation,
        2
    );

    let preparations =
        snapshots.len() + usize::try_from(snapshot.context.compaction_count).unwrap();
    for module in [AgentStatusModuleId::Time, AgentStatusModuleId::Background] {
        assert_eq!(status_seam.capture_count(module), preparations);
        assert_eq!(status_seam.evaluate_count(module), preparations);
    }

    let view = fixture.runtime.model_view();
    assert_eq!(
        view.configured,
        SessionModelConfig {
            auxiliary: AuxiliaryModelPolicy::Explicit {
                model: ModelRef::parse("fixture/summary-model").expect("valid reference"),
                profile: crate::model::AuxiliaryProfileSelection::ModelDefault,
                request_params: RequestParams::new(),
                max_output_tokens: None,
            },
            ..SessionModelConfig::of(
                ModelRef::parse("fixture/primary-model").expect("valid reference"),
            )
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_overflow_compaction_invalidates_continuation_once_and_retires_complete_tool_units()
 {
    const CONVERSATION: &str = "conv_1c38a39f-df8c-7318-8aeb-0e41aec287aa";
    let call = ScriptedCall {
        id: "call-1",
        tool_id: "tool-alpha",
        name: "alpha",
        arguments: serde_json::json!({}),
    };
    let cross_attempt = anthropic_state("cross-attempt");
    let intra_attempt = anthropic_state("intra-attempt");

    let call_events = tool_call_events(1, &call);
    let adapter = Arc::new(
        FakeModel::new(vec![
            vec![
                FakeStep::Emit(ModelEvent::Started),
                FakeStep::Emit(ModelEvent::ContinuationState {
                    block_index: ContentBlockIndex::new(0),
                    state: cross_attempt.clone(),
                }),
                FakeStep::Emit(ModelEvent::TextDelta {
                    block_index: ContentBlockIndex::new(1),
                    text: "first".to_owned(),
                }),
                FakeStep::Emit(ModelEvent::Completed {
                    finish_reason: ModelFinishReason::Stop,
                    usage: None,
                }),
            ],
            vec![
                FakeStep::Emit(ModelEvent::Started),
                FakeStep::Emit(ModelEvent::ContinuationState {
                    block_index: ContentBlockIndex::new(0),
                    state: intra_attempt.clone(),
                }),
                FakeStep::Emit(call_events[0].clone()),
                FakeStep::Emit(call_events[1].clone()),
                FakeStep::Emit(call_events[2].clone()),
                FakeStep::Emit(ModelEvent::Completed {
                    finish_reason: ModelFinishReason::ToolCalls,
                    usage: None,
                }),
            ],
            overflow_turn(),
            summary_turn("SUMMARY-ONE covers the tool turn"),
            turn_text("recovered after one".to_owned()),
            overflow_turn(),
            summary_turn("SUMMARY-TWO supersedes summary one"),
            turn_text("recovered after two".to_owned()),
        ])
        .with_protocol(ModelProtocol::AnthropicMessages),
    );
    let status_seam = rustx::context::AgentStatusTestSeam::new();
    let mut tools = ToolRegistry::new();
    FakeTool::new(
        common::tool("alpha", "tool-alpha"),
        success_result("TOOL-RESULT-OK"),
    )
    .register(&mut tools);
    let fixture = ViewFixture::builder(CONVERSATION)
        .tools(tools)
        .session_model(super::super::support::model::fixture_session_model(
            &[
                FixtureModel::text("scripted/scripted", ModelProtocol::AnthropicMessages)
                    .with_max_output_tokens(512),
            ],
            "scripted/scripted",
            &ScriptedAdapterFactory::new(adapter.clone()),
        ))
        .status_engine(counting_status_engine(status_seam.clone()))
        .build()
        .await;
    let host = &fixture.host;
    let (attachment, subscription) = attach(host);

    let previous = submit(&attachment, "turn one").await;
    completed(&subscription, previous).await;
    await_request_history_len(host, 1).await;

    let previous = submit(&attachment, "turn two").await;
    let second = completed(&subscription, previous).await;
    await_request_history_len(host, 4).await;

    let previous = submit(&attachment, "turn three").await;
    let third = completed(&subscription, previous).await;
    await_request_history_len(host, 6).await;

    let requests = adapter.requests();
    assert_eq!(requests.len(), 8, "six primaries plus two summaries");

    assert_eq!(
        requests[0].continuation, None,
        "the first request of a conversation never fabricates continuation"
    );
    assert_eq!(
        requests[1].continuation, None,
        "attempt 1's continuation never leaks across the attempt boundary"
    );
    assert_eq!(
        requests[2].continuation,
        Some(intra_attempt.clone()),
        "the overflowed request carried the attempt's exact opaque continuation"
    );
    assert_eq!(
        requests[3].continuation, None,
        "a summary request never carries continuation"
    );
    assert_eq!(
        requests[4].continuation, None,
        "the committed compaction invalidated the continuation exactly once"
    );
    assert_eq!(requests[5].continuation, None);
    assert_eq!(requests[6].continuation, None);
    assert_eq!(requests[7].continuation, None);

    assert_eq!(requests[1].tools.len(), 1);
    for summary_request in [&requests[3], &requests[6]] {
        assert_eq!(
            summary_request.tools,
            [] as [rustx_transcript::tools::types::ModelToolDefinition; 0]
        );
        let format = summary_request
            .response_schema
            .as_ref()
            .expect("Summary schema");
        assert!(
            summary_request
                .effective_system_prompt
                .ends_with(&format.schema.prompt_instruction())
        );
    }

    for (index, request) in requests.iter().enumerate() {
        assert_tool_units_complete(&request.messages, &format!("request {index}"));
    }

    let retry_two = request_wire(&requests[4].messages);
    assert_eq!(requests[4].messages.len(), 3, "[sum1, status, permission]");
    assert!(retry_two.contains("SUMMARY-ONE covers the tool turn"));
    assert!(!retry_two.contains("call-1"));
    assert!(!retry_two.contains("TOOL-RESULT-OK"));

    let summary_one = request_wire(&requests[3].messages);
    assert!(summary_one.contains("call-1"));
    assert!(summary_one.contains("TOOL-RESULT-OK"));

    let summary_two = request_wire(&requests[6].messages);
    assert!(
        summary_two.contains("SUMMARY-ONE covers the tool turn"),
        "the second compaction incorporated the first summary"
    );
    assert!(
        summary_two.contains("Current time:"),
        "the second compaction retires the preceding window’s Time as new source"
    );

    let retry_three = request_wire(&requests[7].messages);
    assert_eq!(
        requests[7].messages.len(),
        6,
        "[sum2, previous permission, recovered1, in3, st3, permission]"
    );
    assert!(retry_three.contains("SUMMARY-TWO supersedes summary one"));
    assert!(!retry_three.contains("SUMMARY-ONE covers the tool turn"));
    assert!(!retry_three.contains("call-1"));
    assert!(!retry_three.contains("TOOL-RESULT-OK"));
    assert!(
        retry_three.contains("recovered after one"),
        "the shorter complete retirement retains the original preceding answer"
    );
    assert!(retry_three.contains("turn three"));
    assert!(retry_three.contains("Current time:"));

    let history = host.request_history();
    let snapshots = common::request_snapshots(&history);
    assert_eq!(snapshots.len(), 6);
    let attempt = |index: usize| snapshots[index].identity.attempt_id.as_str();
    assert_eq!(
        attempt(0),
        "conv_1c38a39f-df8c-7318-8aeb-0e41aec287aa-attempt-0"
    );
    assert_eq!(
        attempt(1),
        "conv_1c38a39f-df8c-7318-8aeb-0e41aec287aa-attempt-1"
    );
    assert_eq!(
        attempt(2),
        "conv_1c38a39f-df8c-7318-8aeb-0e41aec287aa-attempt-1"
    );
    assert_eq!(
        attempt(3),
        "conv_1c38a39f-df8c-7318-8aeb-0e41aec287aa-attempt-1"
    );
    assert_eq!(
        attempt(4),
        "conv_1c38a39f-df8c-7318-8aeb-0e41aec287aa-attempt-2"
    );
    assert_eq!(
        attempt(5),
        "conv_1c38a39f-df8c-7318-8aeb-0e41aec287aa-attempt-2"
    );
    crate::scripted_suites::support::audit::assert_primary_input_trace(
        fixture.runtime.tool_runtime().durable_store().as_ref(),
        &[false, false, false, true, false, true],
    );
    assert_eq!(snapshots[2].identity.retry_number, 0);
    assert_eq!(snapshots[3].identity.retry_number, 1);
    assert_eq!(snapshots[4].identity.retry_number, 0);
    assert_eq!(snapshots[5].identity.retry_number, 1);

    assert_eq!(snapshots[2].identity.turn, snapshots[3].identity.turn);
    assert_reminder_activation_refresh(&snapshots[2], &snapshots[3], &requests[4]);
    assert_ne!(
        snapshots[1].context_generation, snapshots[2].context_generation,
        "a new primary step admits a new context generation"
    );
    assert_ne!(
        snapshots[2].history_cut.activation, snapshots[3].history_cut.activation,
        "compaction changes projection activation independently of canonical growth"
    );
    assert_eq!(snapshots[4].identity.turn, snapshots[5].identity.turn);
    assert_reminder_activation_refresh(&snapshots[4], &snapshots[5], &requests[7]);
    assert_ne!(
        snapshots[4].history_cut.activation,
        snapshots[5].history_cut.activation
    );

    assert_eq!(snapshots[2].continuation, Some(intra_attempt));
    assert_eq!(snapshots[3].continuation, None);
    assert_eq!(snapshots[5].continuation, None);

    let expected = [
        &requests[0],
        &requests[1],
        &requests[2],
        &requests[4],
        &requests[5],
        &requests[7],
    ];
    for (snapshot, request) in snapshots.iter().zip(expected) {
        assert_eq!(
            host.reconstruct_request(&snapshot.identity)
                .expect("settled historical request reconstructs"),
            *request
        );
    }

    let ledger = await_ledger(
        host,
        fixture.runtime.tool_runtime().durable_store().as_ref(),
    )
    .await;
    assert_eq!(ledger.len(), 14);
    assert!(
        matches!(&ledger[5], MessageBlock::Assistant(assistant)
            if assistant.content.iter().any(|block| matches!(block, AssistantContentBlock::ToolCall(_)))),
        "the retired continuation-owning tool call stays in the ledger"
    );
    assert!(matches!(&ledger[6], MessageBlock::Tool(_)));
    assert_eq!(
        requests[7].messages[2].as_canonical(),
        Some(&ledger[9]),
        "the shorter second retirement preserves the preceding answer's exact canonical identity and body"
    );
    assert_eq!(
        projection_count(fixture.runtime.tool_runtime().durable_store().as_ref()),
        2
    );
    let ledger_wire = wire(&ledger);
    assert!(ledger_wire.contains("call-1"));
    assert!(ledger_wire.contains("TOOL-RESULT-OK"));
    assert!(!ledger_wire.contains("SUMMARY-ONE covers the tool turn"));
    assert!(!ledger_wire.contains("SUMMARY-TWO supersedes summary one"));

    let compacted = [compaction(&second), compaction(&third)];
    assert_eq!(
        compacted,
        [
            (
                "conv_1c38a39f-df8c-7318-8aeb-0e41aec287aa-attempt-1".to_owned(),
                1
            ),
            (
                "conv_1c38a39f-df8c-7318-8aeb-0e41aec287aa-attempt-2".to_owned(),
                2
            )
        ]
    );
    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(snapshot.context.compaction_count, 2);

    assert_eq!(status_seam.capture_count(AgentStatusModuleId::Time), 6);
    assert_eq!(status_seam.evaluate_count(AgentStatusModuleId::Time), 6);
    assert_eq!(
        status_seam.capture_count(AgentStatusModuleId::Background),
        6
    );
    assert_eq!(
        status_seam.evaluate_count(AgentStatusModuleId::Background),
        6
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compaction_and_canonical_truth_survive_client_detach_and_reattach() {
    let adapter = Arc::new(FakeModel::new(vec![
        turn_text(historical_output("one")),
        overflow_turn(),
        summary_turn("SUMMARY-ONE"),
        turn_text(historical_output("two")),
        overflow_turn(),
        summary_turn("SUMMARY-TWO"),
        turn_text("three".to_owned()),
    ]));
    let fixture = ViewFixture::builder("conv_51801d0c-4654-79b4-b546-6021abd3936c")
        .session_model(scripted_session_model(
            adapter.clone() as Arc<dyn ModelAdapter>
        ))
        .build()
        .await;
    let host = &fixture.host;
    let (attachment_a, subscription_a) = attach(host);
    let attachment_a_id = attachment_a.attachment_id().clone();

    let previous = submit(&attachment_a, &historical_output("first")).await;
    completed(&subscription_a, previous).await;
    await_request_history_len(host, 1).await;

    attachment_a.detach();
    let rejected = attachment_a.submit_inbound(text("rejected")).await;
    assert!(
        matches!(rejected, Err(ViewError::NotAttached)),
        "a detached handle cannot control the runtime: {rejected:?}"
    );

    fixture
        .runtime
        .submit_inbound(text("second"))
        .await
        .expect("the runtime admits inbound without any client");
    await_request_history_len(host, 3).await;
    let detached_ledger = await_ledger(
        host,
        fixture.runtime.tool_runtime().durable_store().as_ref(),
    )
    .await;
    assert_eq!(
        detached_ledger.len(),
        8,
        "summary projection adds no canonical message"
    );
    assert_eq!(
        projection_count(fixture.runtime.tool_runtime().durable_store().as_ref()),
        1
    );

    let requests = adapter.requests();
    assert_eq!(requests.len(), 4, "att1 + att2 overflow + summary + retry");
    let history = host.request_history();
    let snapshots = common::request_snapshots(&history);
    assert_eq!(snapshots.len(), 3);
    for (snapshot, request) in snapshots
        .iter()
        .zip([&requests[0], &requests[1], &requests[3]])
    {
        assert_eq!(
            host.reconstruct_request(&snapshot.identity)
                .expect("canonical reconstruction works while detached"),
            *request
        );
    }
    let (detached_snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot without attachments");
    assert_eq!(detached_snapshot.context.compaction_count, 1);
    assert_eq!(detached_snapshot.messages.len(), 8);

    let (attachment_b, subscription_b) = attach(host);
    assert_ne!(attachment_b.attachment_id(), &attachment_a_id);
    let resumed = completed(&subscription_b, None).await;
    assert_eq!(compaction(&resumed).1, 1);
    assert_eq!(resumed.snapshot.attempt, detached_snapshot.attempt);
    let previous = submit(&attachment_b, "third").await;
    let live = completed(&subscription_b, previous).await;
    await_request_history_len(host, 5).await;
    assert_eq!(compaction(&live).1, 2);

    let ledger = await_ledger(
        host,
        fixture.runtime.tool_runtime().durable_store().as_ref(),
    )
    .await;
    assert_eq!(
        ledger.len(),
        12,
        "three inbounds, three status records, three permission reminders, and three outputs"
    );
    for index in [0, 4, 8] {
        assert!(matches!(&ledger[index], MessageBlock::User(u) if u.kind == InboundKind::Message));
    }
    assert!(is_agent_status(&ledger[1]));
    assert!(is_agent_status(&ledger[5]));
    assert!(is_agent_status(&ledger[9]));
    for index in [2, 6, 10] {
        assert!(is_permission_reminder(&ledger[index]));
    }
    for index in [3, 7, 11] {
        assert!(matches!(&ledger[index], MessageBlock::Assistant(_)));
    }
    let checkpoint = host.checkpoint().expect("bounded checkpoint");
    let snapshot = &checkpoint.snapshot;
    assert_eq!(snapshot.context.compaction_count, 2);
    assert_eq!(
        snapshot
            .context
            .latest_compaction
            .as_ref()
            .expect("a latest compaction view")
            .generation,
        2
    );
    assert_eq!(
        snapshot.messages.len(),
        8,
        "bounded eight-message canonical display head"
    );
    let keys = canonical_keys(&attachment_b, &checkpoint);
    assert_eq!(
        keys.len(),
        ledger.len(),
        "bounded pages retain the whole canonical directory"
    );

    let requests = adapter.requests();
    assert_eq!(requests.len(), 7);
    let history = host.request_history();
    let snapshots = common::request_snapshots(&history);
    assert_eq!(snapshots.len(), 5);
    let expected = [
        &requests[0],
        &requests[1],
        &requests[3],
        &requests[4],
        &requests[6],
    ];
    for (snapshot, request) in snapshots.iter().zip(expected) {
        assert_eq!(
            host.reconstruct_request(&snapshot.identity)
                .expect("settled historical request reconstructs"),
            *request
        );
    }
    let canonical = serde_json::to_string(&ledger).unwrap();
    assert!(
        !canonical.contains("SUMMARY-ONE") && !canonical.contains("SUMMARY-TWO"),
        "canonical growth comes from real inbound/output/contributor commits, never Summary context"
    );
    assert_eq!(
        projection_count(fixture.runtime.tool_runtime().durable_store().as_ref()),
        2
    );
    assert_eq!(
        keys,
        ledger
            .iter()
            .map(|message| message.id().clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        snapshot
            .messages
            .iter()
            .map(MessageBlock::id)
            .collect::<Vec<_>>(),
        ledger
            .iter()
            .skip(ledger.len() - snapshot.messages.len())
            .map(MessageBlock::id)
            .collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_summary_mode_freezes_the_attempt_summary_model_against_mid_attempt_updates() {
    let (release, receiver) = model_release();
    let adapter = Arc::new(FakeModel::new(vec![
        turn_text(historical_output("one")),
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::ParkUntilReleased(receiver),
            FakeStep::Emit(ModelEvent::Failed {
                error: ModelError {
                    kind: ModelErrorKind::ContextWindowExceeded,
                    message: "context window exceeded".to_owned(),
                    retry_disposition: rustx_model::error::ModelRetryDisposition::Never,
                    retry_after_ms: None,
                    provider_code: None,
                    context_overflow: None,
                    malformed_tool_proposal: None,
                    timeout_phase: None,
                    generation: None,
                },
            }),
        ],
        summary_turn("SUMMARY-ONE"),
        turn_text("recovered".to_owned()),
        turn_text("three".to_owned()),
    ]));
    let model_a = FixtureModel::text("fixture/model-a", ModelProtocol::OpenAiChatCompletions);
    let model_b = FixtureModel::text("fixture/model-b", ModelProtocol::OpenAiChatCompletions);
    let registry = fixture_registry(
        &[model_a, model_b],
        &ScriptedAdapterFactory::new(adapter.clone() as Arc<dyn ModelAdapter>),
    );
    let session_model = SessionModelState::new(
        registry,
        SessionModelConfig::of(ModelRef::parse("fixture/model-a").expect("valid reference")),
    )
    .expect("the session model resolves");
    let fixture = ViewFixture::builder("conv_bb1d2d90-66f4-7971-9454-dbaef53034a1")
        .session_model(session_model)
        .build()
        .await;
    let host = &fixture.host;
    let (attachment, subscription) = attach(host);

    let previous = submit(&attachment, &historical_output("first")).await;
    completed(&subscription, previous).await;
    await_request_history_len(host, 1).await;

    let previous = submit(&attachment, "second").await;
    let mut parked = adapter.parked();
    tokio::time::timeout(LIVENESS, parked.wait_for(|parked| *parked))
        .await
        .expect("the model must park")
        .expect("the park watch stays open");

    host.model_set(SessionModelConfig::of(
        ModelRef::parse("fixture/model-b").expect("valid reference"),
    ))
    .expect("live Session selection commits while compaction remains frozen");

    release.send_replace(true);
    completed(&subscription, previous).await;
    await_request_history_len(host, 3).await;

    let requests = adapter.requests();
    assert_eq!(requests.len(), 4, "att1 + parked request + summary + retry");
    assert_eq!(requests[0].model(), "model-a");
    assert_eq!(
        requests[1].model(),
        "model-a",
        "the parked request kept the admitted model"
    );
    assert_eq!(
        requests[2].model(),
        "model-a",
        "session mode: the summary model is the attempt's frozen primary"
    );
    assert!(
        requests[2].tools.is_empty(),
        "the summary request stays the canonical one-off shape"
    );
    assert_eq!(requests[2].continuation, None);
    assert_eq!(
        requests[3].model(),
        "model-a",
        "the overflow retry stays inside the frozen attempt snapshot"
    );

    let view = fixture.runtime.model_view();
    assert_eq!(
        view.configured,
        SessionModelConfig::of(ModelRef::parse("fixture/model-b").expect("valid reference"))
    );

    let previous = submit(&attachment, "third").await;
    completed(&subscription, previous).await;
    await_request_history_len(host, 4).await;
    let requests = adapter.requests();
    assert_eq!(requests.len(), 5);
    assert_eq!(
        requests[4].model(),
        "model-b",
        "the next admitted attempt resolves the updated session model"
    );
}

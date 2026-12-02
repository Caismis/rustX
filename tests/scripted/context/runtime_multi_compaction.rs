//! Issue #27: multi-attempt compaction validation through the final durable
//! `ConversationRuntime` path — the multi-attempt **runtime integration**
//! complement to `runtime_integration.rs`.
//!
//! Every test here drives at least two committed compactions through the
//! production `ConversationRuntime` → `AgentExecution` → `ContextRuntime`
//! composition — never against the context engine or `ConversationState` in
//! isolation — because the contracts under test are composition facts:
//! historical request reconstruction across later compactions, Runtime
//! Client detach/reattach projection ownership, continuation ownership
//! across attempts, and the frozen session summary model. The internal
//! pipeline transition they exercise is owned by `compaction_pipeline.rs`;
//! nothing here re-proves its state machine.
//!
//! The Issue #27 evidence asserted byte for byte:
//!
//! - the Message Ledger retains every Original, while summaries belong to
//!   checkpoints and each rebuilt request excludes its retired span;
//! - every actual primary request is reconstructible from its frozen
//!   Request Snapshot plus the historical Surface — including requests taken
//!   *before* later compactions rewrote the active surface;
//! - the second compaction operates on the already-compacted surface: its
//!   summary span retires the still-active first summary;
//! - provider continuation never leaks across an attempt boundary,
//!   propagates exactly within an attempt, and is invalidated exactly once
//!   by a committed compaction, with the continuation-owning tool unit
//!   retired completely;
//! - client attach/detach is projection ownership only: compactions commit
//!   while no client is attached, canonical reads answer while detached, and
//!   a fresh attachment replays the continuous history;
//! - under `auxiliary.mode = "session"`, a `model_set` linearized while
//!   an attempt is parked mid-turn cannot change that attempt's summary
//!   model (the session-mode complement of Issue #42's explicit-mode freeze
//!   test).
//!
//! Every ordering is established by an explicit synchronization point —
//! watch channels, observation-stream predicates, exact-condition waits —
//! never by a delay.

use super::super::{common, support};

use std::sync::Arc;
use std::time::Duration;

use rustx::context::{AgentStatusClock, AgentStatusConfig, AgentStatusEngine, AgentStatusModuleId};
use rustx::message::content::TextBlock;
use rustx::message::types::{
    AssistantContentBlock, ContentBlockIndex, ContextKind, InboundKind, MessageBlock,
    UserContentBlock,
};
use rustx::model::catalog::ModelRef;
use rustx::model::session::{AuxiliaryModelPolicy, SessionModelConfig, SessionModelState};
use rustx::model::snapshot::RequestSnapshot;
use rustx::model::types::ModelRequest;
use rustx::model::{
    ModelAdapter, ModelError, ModelErrorKind, ModelEvent, ModelFinishReason, ModelProtocol,
    RequestParams,
};
use rustx::runtime::continuation::{AnthropicContinuation, ProviderContinuationState};
use rustx::runtime_client::types::{RequestId, RuntimeClientRequest};
use rustx::runtime_client::{
    EventDelivery, EventSubscription, RUNTIME_CLIENT_PROTOCOL_VERSION, RuntimeAttachment,
    RuntimeClientCursor, RuntimeClientError, RuntimeClientEvent, RuntimeClientHost,
    RuntimeClientProtocolEvent,
};
use rustx::tools::executor::ToolRegistry;
use support::fake::{
    FakeModel, FakeStep, FakeTool, ScriptedCall, model_release, success_result, tool_call_events,
};
use support::model::{
    FixtureModel, ScriptedAdapterFactory, fixture_registry, scripted_session_model,
};
use support::runtime_client_fixture::RuntimeClientFixture;

/// The outer liveness guard: waiting is exact (watch channels and the
/// observation stream), so this only bounds a pathological stall.
const LIVENESS: Duration = Duration::from_mins(2);

/// A fixed deterministic status clock.
#[derive(Debug, Clone, Copy)]
struct FixedStatusClock;

impl AgentStatusClock for FixedStatusClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-08-07T12:00:00Z")
            .expect("fixed clock")
            .with_timezone(&chrono::Utc)
    }
}

/// Builds the closed status engine with its deterministic in-crate counting
/// seam. The seam is shared through fresh-attempt construction, while
/// quarantine itself remains attempt-local.
fn counting_status_engine(seam: rustx::context::AgentStatusTestSeam) -> AgentStatusEngine {
    AgentStatusEngine::new(AgentStatusConfig::default(), Arc::new(FixedStatusClock))
        .with_test_seam(seam)
}

/// Receives from the observation stream until the predicate matches.
async fn receive_until(
    subscription: &EventSubscription,
    mut predicate: impl FnMut(&RuntimeClientProtocolEvent) -> bool,
) -> Vec<RuntimeClientProtocolEvent> {
    tokio::time::timeout(LIVENESS, async {
        let mut seen = Vec::new();
        loop {
            let EventDelivery::Event(event) = subscription.next().await else {
                panic!("the subscription must stay open and contiguous");
            };
            let matched = predicate(&event);
            seen.push(event);
            if matched {
                return seen;
            }
        }
    })
    .await
    .expect("the observation stream must not stall")
}

/// Whether one delivered event is the terminal attempt settlement.
fn settled(event: &RuntimeClientProtocolEvent) -> bool {
    event
        .event
        .facts()
        .iter()
        .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
}

/// Fail at the actual semantic outcome before waiting for request transfer.
fn assert_last_attempt_completed(events: &[RuntimeClientProtocolEvent]) {
    for event in events.iter().rev() {
        for fact in event.event.facts() {
            if let RuntimeClientEvent::AttemptSettled { outcome, .. } = fact {
                assert!(
                    matches!(
                        outcome,
                        rustx::runtime_client::event::RuntimeClientOutcome::Completed { .. }
                    ),
                    "expected a completed attempt before its request history: {outcome:?}; events={events:?}"
                );
                return;
            }
        }
    }
    panic!("missing attempt settlement");
}

/// The committed compaction generations carried by `ContextCompacted`
/// events, in delivery order.
fn compaction_generations(events: &[RuntimeClientProtocolEvent]) -> Vec<u64> {
    events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|fact| match fact {
            RuntimeClientEvent::ContextCompacted { context, .. } => context
                .latest_compaction
                .as_ref()
                .map(|view| view.generation),
            _ => None,
        })
        .collect()
}

fn canonical_keys(
    attachment: &RuntimeAttachment,
    checkpoint: &rustx::runtime_client::checkpoint::RuntimeClientCheckpoint,
) -> Vec<rustx::runtime::identity::MessageId> {
    let mut keys = Vec::new();
    let mut offset = 0;
    loop {
        let response = attachment.handle_request(RuntimeClientRequest::CheckpointPageGet {
            id: RequestId::new(900),
            cut: checkpoint.read_cut.clone(),
            domain: "messages".into(),
            offset,
            limit: 4,
        });
        let Some(rustx::runtime_client::RuntimeClientResult::CheckpointPage { page }) =
            response.result
        else {
            panic!("same-cut canonical directory: {:?}", response.error)
        };
        assert_eq!(page.read_cut, checkpoint.read_cut);
        assert_eq!(page.domain, "messages");
        assert!(page.items.len() <= 4);
        assert!(rustx::observation::bounded::bounded_bytes(&page, 786_432).is_some());
        for item in page.items {
            assert_eq!(item.offset, keys.len() as u64);
            assert_eq!(item.identity, format!("ledger:{}", item.offset + 1));
            let message: MessageBlock = rustx::observation::structural_json::decode(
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

/// One scripted model invocation emitting `value` and completing with Stop.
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

/// A successful Summary is one schema-valid JSON object, rendered only after acceptance.
fn summary_turn(value: &str) -> Vec<FakeStep> {
    turn_text(
        serde_json::json!({
            "goal": value,
            "constraints_and_preferences": [],
            "progress": {"done": [], "in_progress": [], "blocked": []},
            "key_decisions": [],
            "next_steps": [],
            "critical_context": []
        })
        .to_string(),
    )
}

/// Bounded, nonperiodic prior output makes a later Summary a real reduction.
fn historical_output(label: &str) -> String {
    use std::fmt::Write as _;
    let mut entries = String::new();
    for index in 0..96 {
        write!(entries, "step-{index:03};").unwrap();
    }
    format!("{label}: {entries}")
}

/// One scripted invocation that fails immediately with a provider-reported
/// context-window overflow.
fn overflow_turn() -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::Failed {
            error: ModelError {
                kind: ModelErrorKind::ContextWindowExceeded,
                message: "context window exceeded".to_owned(),
                retry_disposition: rustx::model::error::ModelRetryDisposition::Never,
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

/// Attaches one client and subscribes it to the full observation stream.
fn attach(host: &RuntimeClientHost) -> (RuntimeAttachment, EventSubscription) {
    let attachment = host
        .attach(RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach")
        .0;
    let subscription = attachment
        .subscribe_events(RuntimeClientCursor::new(0))
        .expect("subscribe");
    (attachment, subscription)
}

/// Submits one inbound message through the attachment control channel.
async fn submit(attachment: &RuntimeAttachment, id: u64, value: &str) {
    let response = attachment
        .handle_request_async(RuntimeClientRequest::SubmitInbound {
            id: RequestId::new(id),
            content: text(value),
        })
        .await;
    assert!(
        response.error.is_none(),
        "submit must be accepted: {response:?}"
    );
}

/// Waits for the durable request-fact read to expose the expected count.
async fn await_request_history_len(host: &RuntimeClientHost, expected: usize) {
    tokio::time::timeout(LIVENESS, async {
        loop {
            let count = common::request_snapshots(&host.request_history()).len();
            if count == expected {
                return;
            }
            if let Ok(checkpoint) = host.checkpoint()
                && let Some(attempt) = &checkpoint.snapshot.attempt
                && let rustx::runtime_client::snapshot::RuntimeClientAttemptPhase::Settled { outcome } = &attempt.phase
            {
                assert!(matches!(outcome, rustx::runtime_client::event::RuntimeClientOutcome::Completed { .. }),
                    "attempt settled before {expected} request snapshots: {outcome:?} (found {count}); compaction={:?}", checkpoint.snapshot.context.compaction_error);
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("request history transfer must settle");
}

/// Waits until the runtime is idle again and returns its current working
/// Message Ledger projection.
async fn await_ledger(
    host: &RuntimeClientHost,
    store: &dyn rustx::durable::ConversationStore,
) -> Vec<MessageBlock> {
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

/// Reconstructs one retained snapshot by position in an on-demand durable
/// read result.
fn reconstruct_at(host: &RuntimeClientHost, index: usize) -> (RequestSnapshot, ModelRequest) {
    let history = host.request_history();
    let snapshot = common::request_snapshots(&history)[index].clone();
    let request = host
        .reconstruct_request(&snapshot.identity)
        .expect("retained request reconstructs");
    (snapshot, request)
}

/// Only provider-visible typed content, excluding immutable source provenance.
fn request_wire(messages: &rustx::model::SelectedModelInput) -> String {
    serde_json::to_string(
        &messages
            .iter()
            .map(rustx::model::ModelInputMessage::view)
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

/// Serializes canonical messages for byte-content marker assertions.
fn wire<T: serde::Serialize>(messages: &T) -> String {
    serde_json::to_string(messages).expect("canonical messages serialize")
}

/// The number of committed compaction-summary messages in one message list.
fn projection_count(store: &dyn rustx::durable::ConversationStore) -> usize {
    store
        .projection_timeline(rustx::context::checkpoint::ProjectionActivationId(0), 64)
        .unwrap()
        .len()
}

/// The same assertion over the provider-neutral request representation.
fn mixed_compaction_summaries(messages: &rustx::model::SelectedModelInput) -> usize {
    messages
        .iter()
        .filter(|message| {
            matches!(
                message,
                rustx::model::ModelInputMessage::Derived(derived) if derived.transformations.contains(&rustx::model::projected::SemanticTransformation::Summary)
            )
        })
        .count()
}

/// Whether one message is an admitted Agent Status runtime-context fact.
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
    if user.source == rustx::message::types::UserSource::Runtime
        && user.kind == InboundKind::Context(ContextKind::NativeEnvironment)
        && user.content == vec![UserContentBlock::Text(TextBlock {
            text: format!("<system-reminder>\n{}\n</system-reminder>",
                rustx::runtime::permission::permission_reminder_text(
                    rustx::runtime::ApprovalMode::FullAccess)),
        })])
}

/// Every tool call in one message list has its result, every result follows
/// its call, and neither ever appears without the other.
fn assert_tool_units_complete(messages: &rustx::model::SelectedModelInput, context: &str) {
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

/// Checkpoint activation preserves the frozen contributor batch and adds one
/// start-owned canonical permission reminder, without moving it into System.
fn assert_reminder_activation_refresh(
    before: &rustx::model::snapshot::RequestSnapshot,
    after: &rustx::model::snapshot::RequestSnapshot,
    request: &ModelRequest,
) {
    use rustx::context::ContributorGeneration;
    use rustx::runtime::identity::{ContextContributorIdentity, NativeContextContributor};

    let owner = ContextContributorIdentity::Native(NativeContextContributor::PermissionReminder);
    assert_eq!(before.context_generation.id, after.context_generation.id);
    assert!(
        before.canonical_frontier < after.canonical_frontier,
        "the retry start durably admits its newly armed reminder"
    );
    assert!(
        !before
            .context_generation
            .contributors
            .iter()
            .any(|entry| entry.identity == owner)
    );
    assert_eq!(
        before.context_generation.contributors,
        after
            .context_generation
            .contributors
            .iter()
            .filter(|entry| entry.identity != owner)
            .cloned()
            .collect::<Vec<_>>(),
        "activation preserves all originally accepted contributor metadata",
    );
    assert_eq!(
        after
            .context_generation
            .contributors
            .iter()
            .filter(|entry| entry.identity == owner)
            .cloned()
            .collect::<Vec<_>>(),
        vec![ContributorGeneration {
            identity: owner.clone(),
            attestation: None
        }],
    );
    assert_eq!(before.system_sections, after.system_sections);
    assert_eq!(
        before.effective_system_prompt,
        after.effective_system_prompt
    );
    assert!(
        !after
            .system_sections
            .iter()
            .any(|section| section.contributor == owner)
    );
    let reminders = after
        .contributions
        .iter()
        .filter(|entry| entry.producer == owner)
        .collect::<Vec<_>>();
    assert_eq!(
        reminders.len(),
        1,
        "one reminder belongs to this request start"
    );
    let reminder = reminders[0];
    assert_eq!(reminder.metadata, ContextKind::NativeEnvironment);
    assert_eq!(reminder.presentation, None);
    assert_eq!(
        reminder.emissions,
        [] as [rustx::message::types::ContributionEmission; 0]
    );
    let messages = request
        .messages
        .iter()
        .filter_map(rustx::model::ModelInputMessage::as_canonical)
        .filter(|message| message.id() == &reminder.message_id)
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 1);
    let MessageBlock::User(user) = messages[0] else {
        panic!("the reminder is canonical User context");
    };
    assert_eq!(user.source, rustx::message::types::UserSource::Runtime);
    assert_eq!(
        user.kind,
        InboundKind::Context(ContextKind::NativeEnvironment)
    );
    assert_eq!(
        user.content,
        vec![UserContentBlock::Text(TextBlock {
            text: format!(
                "<system-reminder>\n{}\n</system-reminder>",
                rustx::runtime::permission::permission_reminder_text(after.permission_mode)
            ),
        })]
    );
    assert_eq!(
        after
            .effective_system_prompt
            .matches("Execution permission mode:")
            .count(),
        0
    );
}

fn anthropic_state(signature: &str) -> ProviderContinuationState {
    ProviderContinuationState::Anthropic(AnthropicContinuation {
        opaque: serde_json::json!({"type":"thinking", "thinking":"native reasoning", "signature": signature}).into(),
    })
}

// ---------------------------------------------------------------------------
// Repeated proactive compaction
// ---------------------------------------------------------------------------

/// **Repeated proactive compaction through the runtime.**
///
/// Three attempts over an explicit-summary session model with a small
/// primary window: attempts 2 and 3 each commit exactly one proactive
/// compaction before admission. The test asserts the whole Issue #27
/// canonical-evidence contract: distinct frozen snapshots R1/R2/R3 with
/// strictly advancing Surface revisions, byte-exact historical
/// reconstruction of every request — including R1 and R2 *after* the second
/// compaction rewrote the active surface — ledger retention of everything,
/// and exclusion of retired spans from every rebuilt request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_proactive_compaction_preserves_canonical_evidence_through_the_runtime() {
    // Soft input limit: 4096 (window) - 512 (reserve) - 128 (output) = 3456
    // tokens ≈ 13_824 serialized bytes. One 16_000-byte assistant filler
    // pushes the next attempt's baseline projection past it.
    const WINDOW: u64 = 4_096;
    const OUTPUT: u32 = 128;
    const FILLER_BYTES: usize = 16_000;

    let filler_one = format!("FILLER-ONE-MARKER {}", "x".repeat(FILLER_BYTES));
    let filler_two = format!("FILLER-TWO-MARKER {}", "y".repeat(FILLER_BYTES));

    let adapter: Arc<FakeModel> = Arc::new(FakeModel::new(vec![
        turn_text(filler_one.clone()),                      // R1
        summary_turn("SUMMARY-ONE covers filler one"),      // compaction #1
        turn_text(filler_two.clone()),                      // R2
        summary_turn("SUMMARY-TWO supersedes summary one"), // compaction #2
        turn_text("final answer".to_owned()),               // R3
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
    let fixture = RuntimeClientFixture::builder("conv_1778c31f-3925-7199-9ba6-e52366afec4a")
        .session_model(session_model)
        .status_engine(counting_status_engine(status_seam.clone()))
        .build()
        .await;
    let host = &fixture.host;
    let (attachment, subscription) = attach(host);

    // Attempt 1: the small request never compacts.
    submit(&attachment, 1, "turn one").await;
    let first_events = receive_until(&subscription, settled).await;
    assert_last_attempt_completed(&first_events);
    await_request_history_len(host, 1).await;
    let (_, r1_early) = reconstruct_at(host, 0);

    // Attempt 2 commits compaction #1 proactively, before admission.
    submit(&attachment, 2, "turn two").await;
    let events_two = receive_until(&subscription, settled).await;
    assert_last_attempt_completed(&events_two);
    await_request_history_len(host, 2).await;
    // R1 and R2 both reconstruct byte-exactly *after* compaction #1.
    let (_, r1_mid) = reconstruct_at(host, 0);
    let (_, r2_mid) = reconstruct_at(host, 1);

    // Attempt 3 commits compaction #2 on the already-compacted surface.
    submit(&attachment, 3, "turn three").await;
    let events_three = receive_until(&subscription, settled).await;
    assert_last_attempt_completed(&events_three);
    await_request_history_len(host, 3).await;

    // Exactly five actual model invocations: three primaries, two summaries.
    let requests = adapter.requests();
    assert_eq!(requests.len(), 5, "three primaries plus two summaries");
    assert_eq!(requests[0].model(), "primary-model");
    assert_eq!(requests[1].model(), "summary-model");
    assert_eq!(requests[2].model(), "primary-model");
    assert_eq!(requests[3].model(), "summary-model");
    assert_eq!(requests[4].model(), "primary-model");

    // Summary requests are the canonical one-off shape: the resolved summary
    // invocation, no tools or continuation, with the schema prompt frozen
    // separately from the deterministic retired-span input.
    for summary_request in [&requests[1], &requests[3]] {
        assert_eq!(
            summary_request.tools,
            [] as [crate::tools::types::ModelToolDefinition; 0]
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

    // R1 observed the original status. R2's contributor decision is frozen
    // before compaction retires that status, so it does not regenerate it;
    // R3 sees no active status and admits a fresh one.
    let r1_wire = request_wire(&requests[0].messages);
    assert!(r1_wire.contains("turn one"));
    assert!(r1_wire.contains("Current time:"));
    assert_eq!(mixed_compaction_summaries(&requests[0].messages), 0);

    assert_eq!(requests[2].messages.len(), 3, "[sum1, in2, permission]");
    assert_eq!(mixed_compaction_summaries(&requests[2].messages), 1);
    let r2_wire = request_wire(&requests[2].messages);
    assert!(r2_wire.contains("SUMMARY-ONE covers filler one"));
    assert!(
        !r2_wire.contains("FILLER-ONE-MARKER"),
        "the retired filler never appears in a rebuilt request"
    );
    assert!(r2_wire.contains("turn two"));
    assert!(!r2_wire.contains("Current time:"));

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

    // Three distinct frozen snapshots with strictly advancing Surface
    // revisions, one per attempt, never a retry.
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
    assert!(snapshots[0].canonical_frontier < snapshots[1].canonical_frontier);
    assert!(snapshots[1].canonical_frontier < snapshots[2].canonical_frontier);

    // Historical reconstruction is byte-exact and stable across the second
    // compaction: R1 and R2 reconstruct identically before and after it.
    let (_, r1_late) = reconstruct_at(host, 0);
    let (_, r2_late) = reconstruct_at(host, 1);
    let (_, r3_late) = reconstruct_at(host, 2);
    assert_eq!(r1_early, r1_mid);
    assert_eq!(r1_mid, r1_late);
    assert_eq!(r2_mid, r2_late);
    assert_eq!(r1_late, requests[0]);
    assert_eq!(r2_late, requests[2]);
    assert_eq!(r3_late, requests[4]);

    // The Message Ledger retains everything; the active surface exclusions
    // above came from Surface revisions, never from destructive rewrites.
    // Commit order per attempt: the fresh inbound commits at turn start, the
    // proactive compaction's summary belongs to its checkpoint, admitted
    // context commits at request start, and the assistant commits at completion.
    let ledger = await_ledger(
        host,
        fixture.runtime.tool_runtime().durable_store().as_ref(),
    )
    .await;
    assert_eq!(
        ledger.len(),
        11,
        "3 inbounds + 2 status facts + 3 permission reminders + 3 assistants; summaries belong to checkpoints"
    );
    for index in [0, 4, 7] {
        assert!(matches!(&ledger[index], MessageBlock::User(u) if u.kind == InboundKind::Message));
    }
    for index in [1, 8] {
        assert!(is_agent_status(&ledger[index]));
    }
    for index in [2, 5, 9] {
        assert!(is_permission_reminder(&ledger[index]));
    }
    for index in [3, 6, 10] {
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

    // The external projection reports exactly two committed compactions in
    // generation order, attributed to the attempts that committed them.
    let compacted: Vec<(String, u64)> = events_two
        .iter()
        .chain(&events_three)
        .flat_map(|event| event.event.facts())
        .filter_map(|fact| match fact {
            RuntimeClientEvent::ContextCompacted {
                attempt_id,
                context,
            } => context.latest_compaction.as_ref().and_then(|view| {
                attempt_id
                    .as_ref()
                    .map(|attempt_id| (attempt_id.as_str().to_owned(), view.generation))
            }),
            _ => None,
        })
        .collect();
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

    // The closed engine captured and evaluated exactly once per
    // fresh-inbound step; no overflow or summary path reran it.
    assert_eq!(status_seam.capture_count(AgentStatusModuleId::Time), 3);
    assert_eq!(status_seam.evaluate_count(AgentStatusModuleId::Time), 3);
    assert_eq!(
        status_seam.capture_count(AgentStatusModuleId::Background),
        3
    );
    assert_eq!(
        status_seam.evaluate_count(AgentStatusModuleId::Background),
        3
    );

    // The session model was never contaminated by summary traffic.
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

// ---------------------------------------------------------------------------
// Repeated overflow compaction: continuation + tool-unit integrity
// ---------------------------------------------------------------------------

/// **Repeated overflow compaction with continuation and tool turns.**
///
/// Two attempts each overflow exactly once and compact-and-retry, with a
/// multi-turn tool batch in between. The test asserts: continuation never
/// crosses an attempt boundary, propagates exactly within an attempt into
/// the overflowed request, and is invalidated exactly once by the committed
/// compaction; the continuation-owning tool unit retires completely (no
/// orphan call, no orphan result) and lands complete inside the summary
/// input; the second compaction combines the first summary with new eligible
/// source; and the overflow retry reuses its step's admitted context
/// generation while rebuilding from its own post-compaction Surface
/// revision.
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

    // Block 0 carries the continuation annotation; the tool call is block 1
    // (the exact layout proven by the m4 continuation suite).
    let call_events = tool_call_events(1, &call);
    let adapter = Arc::new(
        FakeModel::new(vec![
            // Attempt 1 completes holding continuation state; it must not leak.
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
            // Attempt 2 turn 1: a tool-call turn carrying continuation state.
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
            // Attempt 2 turn 2 request 0: scripted provider overflow.
            overflow_turn(),
            // Compaction #1 (must cover the continuation-owning tool unit).
            summary_turn("SUMMARY-ONE covers the tool turn"),
            // Attempt 2 turn 2 retry.
            turn_text("recovered after one".to_owned()),
            // Attempt 3 turn 1 request 0: scripted provider overflow.
            overflow_turn(),
            // Compaction #2 combines the first summary and newly eligible source.
            summary_turn("SUMMARY-TWO supersedes summary one"),
            // Attempt 3 turn 1 retry.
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
    let fixture = RuntimeClientFixture::builder(CONVERSATION)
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

    let mut events = Vec::new();
    submit(&attachment, 1, "turn one").await;
    events.extend(receive_until(&subscription, settled).await);
    assert_last_attempt_completed(&events);
    await_request_history_len(host, 1).await;

    submit(&attachment, 2, "turn two").await;
    events.extend(receive_until(&subscription, settled).await);
    assert_last_attempt_completed(&events);
    await_request_history_len(host, 4).await;

    submit(&attachment, 3, "turn three").await;
    events.extend(receive_until(&subscription, settled).await);
    assert_last_attempt_completed(&events);
    await_request_history_len(host, 6).await;

    let requests = adapter.requests();
    assert_eq!(requests.len(), 8, "six primaries plus two summaries");

    // The continuation contract.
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

    // Tool definitions reached the tool turn; the summary stays one-off.
    assert_eq!(requests[1].tools.len(), 1);
    for summary_request in [&requests[3], &requests[6]] {
        assert_eq!(
            summary_request.tools,
            [] as [crate::tools::types::ModelToolDefinition; 0]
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

    // No request ever carries half a tool unit.
    for (index, request) in requests.iter().enumerate() {
        assert_tool_units_complete(&request.messages, &format!("request {index}"));
    }

    // Compaction #1 retired the continuation-owning tool unit completely:
    // the retry observes the summary and its newly admitted native reminder.
    let retry_two = request_wire(&requests[4].messages);
    assert_eq!(requests[4].messages.len(), 2, "[sum1, permission]");
    assert!(retry_two.contains("SUMMARY-ONE covers the tool turn"));
    assert!(!retry_two.contains("call-1"));
    assert!(!retry_two.contains("TOOL-RESULT-OK"));

    // The summary input carried the complete retired tool unit.
    let summary_one = request_wire(&requests[3].messages);
    assert!(summary_one.contains("call-1"));
    assert!(summary_one.contains("TOOL-RESULT-OK"));

    // Compaction #2 includes the prior Summary and new source.
    let summary_two = request_wire(&requests[6].messages);
    assert!(
        summary_two.contains("SUMMARY-ONE covers the tool turn"),
        "the second compaction incorporated the first summary"
    );
    assert!(
        summary_two.contains("Execution permission mode: full_access."),
        "the second compaction retires the preceding canonical reminder as new source"
    );

    // The second retry observes the new summary, retained preceding answer,
    // fresh inbound, admitted status, and new native permission reminder.
    let retry_three = request_wire(&requests[7].messages);
    assert_eq!(
        requests[7].messages.len(),
        5,
        "[sum2, recovered1, in3, st3, permission]"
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

    // Six frozen snapshots: att1×1, att2×3 (tool turn + overflow + retry),
    // att3×2 (overflow + retry).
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
    assert_eq!(snapshots[2].identity.retry_number, 0);
    assert_eq!(snapshots[3].identity.retry_number, 1);
    assert_eq!(snapshots[4].identity.retry_number, 0);
    assert_eq!(snapshots[5].identity.retry_number, 1);

    // Each overflow pair is one turn: the retry reuses the admitted context
    // generation (modules never recaptured or reevaluated) but rebuilds from its own
    // post-compaction Surface revision.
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

    // The frozen snapshots carry the exact per-request continuation facts.
    assert_eq!(snapshots[2].continuation, Some(intra_attempt));
    assert_eq!(snapshots[3].continuation, None);
    assert_eq!(snapshots[5].continuation, None);

    // Every actual primary request reconstructs byte-exactly after both
    // compactions committed.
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

    // The ledger retains the retired tool unit and canonical reminders;
    // both summaries belong exclusively to checkpoints.
    let ledger = await_ledger(
        host,
        fixture.runtime.tool_runtime().durable_store().as_ref(),
    )
    .await;
    assert_eq!(ledger.len(), 13);
    assert!(
        matches!(&ledger[5], MessageBlock::Assistant(assistant)
            if assistant.content.iter().any(|block| matches!(block, AssistantContentBlock::ToolCall(_)))),
        "the retired continuation-owning tool call stays in the ledger"
    );
    assert!(matches!(&ledger[6], MessageBlock::Tool(_)));
    assert_eq!(
        requests[7].messages[1].as_canonical(),
        Some(&ledger[8]),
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

    // Exactly two committed compactions, attributed in generation order.
    let compacted: Vec<(String, u64)> = events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|fact| match fact {
            RuntimeClientEvent::ContextCompacted {
                attempt_id,
                context,
            } => context.latest_compaction.as_ref().and_then(|view| {
                attempt_id
                    .as_ref()
                    .map(|attempt_id| (attempt_id.as_str().to_owned(), view.generation))
            }),
            _ => None,
        })
        .collect();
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

    // Status capture/evaluation ran exactly once per fresh-inbound step; the
    // post-tool turn and both retries did nothing.
    assert_eq!(status_seam.capture_count(AgentStatusModuleId::Time), 3);
    assert_eq!(status_seam.evaluate_count(AgentStatusModuleId::Time), 3);
    assert_eq!(
        status_seam.capture_count(AgentStatusModuleId::Background),
        3
    );
    assert_eq!(
        status_seam.evaluate_count(AgentStatusModuleId::Background),
        3
    );
}

// ---------------------------------------------------------------------------
// Client ownership: detach/reattach around committed compactions
// ---------------------------------------------------------------------------

/// **Compaction and canonical truth are runtime-owned, not client-owned.**
///
/// Compaction #1 commits while *no* client is attached (the inbound was
/// admitted directly through the runtime). Canonical reads —
/// `request_history`, `reconstruct_request`, `snapshot` — answer while
/// detached. A fresh attachment gets a new projection identity and replays
/// the continuous history from cursor 0, including the compaction committed
/// in the detached window; compaction #2 then commits under the new
/// attachment with the history continuous throughout.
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
    let fixture = RuntimeClientFixture::builder("conv_51801d0c-4654-79b4-b546-6021abd3936c")
        .session_model(scripted_session_model(
            adapter.clone() as Arc<dyn ModelAdapter>
        ))
        .build()
        .await;
    let host = &fixture.host;
    let (attachment_a, subscription_a) = attach(host);
    let attachment_a_id = attachment_a.attachment_id().clone();

    // Attempt 1 under the first attachment.
    submit(&attachment_a, 1, &historical_output("first")).await;
    let first_events = receive_until(&subscription_a, settled).await;
    assert_last_attempt_completed(&first_events);
    await_request_history_len(host, 1).await;

    // Detach the only client; its handle is revoked immediately.
    attachment_a.detach();
    let rejected = attachment_a
        .handle_request_async(RuntimeClientRequest::SubmitInbound {
            id: RequestId::new(90),
            content: text("rejected"),
        })
        .await;
    assert!(
        matches!(rejected.error, Some(RuntimeClientError::NotAttached)),
        "a detached handle cannot control the runtime: {rejected:?}"
    );

    // With zero attachments the runtime itself admits and settles attempt 2,
    // committing compaction #1.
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
        7,
        "summary projection adds no canonical message"
    );
    assert_eq!(
        projection_count(fixture.runtime.tool_runtime().durable_store().as_ref()),
        1
    );

    // Canonical reads answer while no client is attached.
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
    assert_eq!(detached_snapshot.messages.len(), 7);

    // A fresh attachment is a new projection binding over the same
    // continuous truth — never a transfer of semantic ownership.
    let (attachment_b, subscription_b) = attach(host);
    assert_ne!(attachment_b.attachment_id(), &attachment_a_id);
    // The replay from cursor 0 carries the compaction committed while no
    // client was attached. Drain the replay exactly: both settled attempts
    // are observed before any new submission, so the next `receive_until`
    // can only match the *live* settlement of attempt 3.
    let mut replayed_settlements = 0;
    let replay = receive_until(&subscription_b, |event| {
        if settled(event) {
            replayed_settlements += 1;
        }
        replayed_settlements == 2
    })
    .await;
    assert_eq!(
        compaction_generations(&replay),
        [1],
        "the replay carries the compaction committed in the detached window"
    );

    // Compaction #2 commits under the new attachment.
    submit(&attachment_b, 2, "third").await;
    let live = receive_until(&subscription_b, settled).await;
    assert_last_attempt_completed(&live);
    await_request_history_len(host, 5).await;
    assert_eq!(compaction_generations(&live), [2]);

    let ledger = await_ledger(
        host,
        fixture.runtime.tool_runtime().durable_store().as_ref(),
    )
    .await;
    assert_eq!(
        ledger.len(),
        10,
        "three inbounds, one status, three permission reminders, and three outputs"
    );
    for index in [0, 4, 7] {
        assert!(matches!(&ledger[index], MessageBlock::User(u) if u.kind == InboundKind::Message));
    }
    assert!(is_agent_status(&ledger[1]));
    for index in [2, 5, 8] {
        assert!(is_permission_reminder(&ledger[index]));
    }
    for index in [3, 6, 9] {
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

    // The full history is continuous: five snapshots, all reconstructible.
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

// ---------------------------------------------------------------------------
// Session-mode summary race
// ---------------------------------------------------------------------------

/// **`auxiliary.mode = "session"` freezes the attempt's summary model.**
///
/// Issue #42 proved the explicit-mode freeze; this is the session-mode
/// complement. An attempt admitted with model A parks mid-stream; a valid
/// `model_set` to B linearizes after that admission. The parked request, the
/// compaction summary it triggers, and the overflow retry all stay on A —
/// in session mode the summary model *is* the attempt's frozen primary.
/// The next admitted attempt resolves B.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_summary_mode_freezes_the_attempt_summary_model_against_mid_attempt_updates() {
    let (release, receiver) = model_release();
    let adapter = Arc::new(FakeModel::new(vec![
        turn_text(historical_output("one")),
        // Attempt 2 parks inside its first stream, then overflows.
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::ParkUntilReleased(receiver),
            FakeStep::Emit(ModelEvent::Failed {
                error: ModelError {
                    kind: ModelErrorKind::ContextWindowExceeded,
                    message: "context window exceeded".to_owned(),
                    retry_disposition: rustx::model::error::ModelRetryDisposition::Never,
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
    let fixture = RuntimeClientFixture::builder("conv_bb1d2d90-66f4-7971-9454-dbaef53034a1")
        .session_model(session_model)
        .build()
        .await;
    let host = &fixture.host;
    let (attachment, subscription) = attach(host);

    submit(&attachment, 1, &historical_output("first")).await;
    let first_events = receive_until(&subscription, settled).await;
    assert_last_attempt_completed(&first_events);
    await_request_history_len(host, 1).await;

    submit(&attachment, 2, "second").await;
    // The attempt is provably inside its first model stream.
    let mut parked = adapter.parked();
    tokio::time::timeout(LIVENESS, parked.wait_for(|parked| *parked))
        .await
        .expect("the model must park")
        .expect("the park watch stays open");

    // The update linearizes strictly after the attempt's admission.
    host.model_set(SessionModelConfig::of(
        ModelRef::parse("fixture/model-b").expect("valid reference"),
    ))
    .expect("live Session selection commits while compaction remains frozen");

    release.send_replace(true);
    let second_events = receive_until(&subscription, settled).await;
    assert_last_attempt_completed(&second_events);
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

    // The update is live for future attempts only.
    let view = fixture.runtime.model_view();
    assert_eq!(
        view.configured,
        SessionModelConfig::of(ModelRef::parse("fixture/model-b").expect("valid reference"))
    );

    submit(&attachment, 3, "third").await;
    let third_events = receive_until(&subscription, settled).await;
    assert_last_attempt_completed(&third_events);
    await_request_history_len(host, 4).await;
    let requests = adapter.requests();
    assert_eq!(requests.len(), 5);
    assert_eq!(
        requests[4].model(),
        "model-b",
        "the next admitted attempt resolves the updated session model"
    );
}

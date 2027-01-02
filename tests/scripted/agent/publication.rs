//! Issue #108 (FND-03) — the Agent Loop half of the durable publication
//! contract.
//!
//! These regressions drive the real Agent Loop against a scripted model and a
//! real durable store, and assert what the publication plane does with the
//! provider's output:
//!
//! ```text
//! provider deltas -> assembler -> bounded coalescer -> live output -> release
//! ```
//!
//! Everything time-dependent is decided by an explicitly installed
//! [`CoalescePolicy`] and a manually advanced
//! [`ManualMonotonicClock`](rustx_transcript::runtime::monotonic::ManualMonotonicClock).
//! No sleep proves any invariant here: a byte threshold, a structural
//! boundary, an advanced fake clock, or the stream terminal is what makes a
//! flush happen.
//!
//! The durable tests in `tests/durable/publication.rs` cover checkpoint
//! recovery and atomic provider and assistant settlement.

use super::super::{common, support};

use support::context_runtime;

use std::sync::Arc;
use std::time::Duration;

use rustx::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId, ToolCallId, ToolId};
use rustx::tools::executor::ToolRegistry;
use rustx_events::types::{AttemptOutcome, RuntimeEvent};
use rustx_host::coalescer::CoalescePolicy;
use rustx_model::event::ModelEvent;
use rustx_session::stream::PublicationPayload;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    AssistantContentBlock, ContentBlockIndex, InboundKind, MessageBlock, UserContentBlock,
    UserMessageBlock, UserSource,
};
use rustx_transcript::model::finish::ModelFinishReason;
use rustx_transcript::runtime::monotonic::{ManualMonotonicClock, MonotonicClock};
use rustx_transcript::runtime::types::CancellationReason;
use rustx_transcript::tools::types::{ToolCall, ToolCallStart, ToolExecutionStatus};
use support::fake::{FakeModel, FakeStep, fake_model};
use {
    rustx::agent::{AgentExecution, AgentExecutionRequest},
    rustx_host::cancellation::AgentCancellation,
};

fn request(conversation: &str, model: &Arc<FakeModel>) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-a"),
        conversation_id: ConversationId::new(conversation),
        attempt_id: AttemptId::new("attempt-1"),
        conversation: rustx_session::working_set::WorkingSet::from_messages(vec![
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("msg-user-1"),
                content: vec![UserContentBlock::Text(TextBlock {
                    text: "go".to_owned(),
                })],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            }),
        ])
        .expect("bootstrap conversation"),
        initial_turn_trigger: rustx::agent::InitialTurnTrigger::Continuation,
        model: support::attempt_model(model.clone(), "fake-model"),
    }
}

struct Run {
    audit: common::DurableExecutionAudit,
    clock: Arc<ManualMonotonicClock>,
}

fn quiet_policy() -> CoalescePolicy {
    CoalescePolicy {
        max_bytes: usize::MAX,
        max_latency_millis: u64::MAX,
    }
}

async fn run_with(
    conversation: &str,
    model: &Arc<FakeModel>,
    tools: ToolRegistry,
    policy: CoalescePolicy,
    store: Option<Arc<rustx_session::Session>>,
) -> Run {
    let fixture = common::tool_runtime_with_store(conversation, store);
    let tool_runtime: rustx::tools::runtime::ConversationToolRuntime = (*fixture).clone();
    let durable = tool_runtime.durable_store();
    let capability = common::capability_lease(tools, &tool_runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let publication = common::RecordingPublicationObserver::default();
    let clock = Arc::new(ManualMonotonicClock::new());
    let mut execution = AgentExecution::new(
        request(conversation, model),
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        context_runtime(model),
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_publication_policy(policy, Arc::clone(&clock) as Arc<dyn MonotonicClock>);
    execution.observe(&publication);
    let result = execution.run().await;
    Run {
        audit: common::durable_agent_result_with_publication(
            result,
            durable.as_ref(),
            &publication,
        ),
        clock,
    }
}

async fn run(conversation: &str, model: &Arc<FakeModel>, policy: CoalescePolicy) -> Run {
    run_with(conversation, model, ToolRegistry::new(), policy, None).await
}

fn started() -> FakeStep {
    FakeStep::Emit(ModelEvent::Started)
}

fn text(chunk: &str) -> FakeStep {
    FakeStep::Emit(ModelEvent::TextDelta {
        block_index: ContentBlockIndex::new(0),
        text: chunk.to_owned(),
    })
}

#[tokio::test]
async fn phase_b_cancel_retains_held_and_coalesced_output() {
    let (_release, receiver) = support::fake::model_release();
    let model = fake_model(vec![vec![
        started(),
        text("held prefix "),
        text("tail"),
        FakeStep::ParkUntilReleased(receiver),
    ]]);
    let conversation = "conv_5088f8c6-d684-7d86-8008-bcdd7b9ac230";
    let fixture = common::tool_runtime_with_store(conversation, None);
    let tool_runtime = (*fixture).clone();
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let publication = common::RecordingPublicationObserver::default();
    let mut execution = AgentExecution::new(
        request(conversation, &model),
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        context_runtime(&model),
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .unwrap();
    execution.install_publication_policy(
        CoalescePolicy {
            max_bytes: "held prefix ".len(),
            ..quiet_policy()
        },
        Arc::new(ManualMonotonicClock::new()),
    );
    execution.observe(&publication);
    let execution = execution.run();
    tokio::pin!(execution);
    let mut parked = model.parked();
    tokio::select! {
        result = &mut execution => panic!("ended before cancellation: {result:?}"),
        ready = parked.wait_for(|ready| *ready) => { ready.unwrap(); }
    }
    assert_eq!(publication.released_text(), "held prefix ");
    cancellation.cancel();
    let audit = common::durable_agent_result_with_publication(
        execution.await,
        tool_runtime.durable_store().as_ref(),
        &publication,
    );
    assert!(
        matches!(
            audit.canonical_history.as_slice(),
            [MessageBlock::User(_), MessageBlock::Assistant(message)]
                if message.aborted && message.content == [AssistantContentBlock::Text(TextBlock {
                    text: "held prefix tail".to_owned(),
                })]
        ),
        "{:?}",
        audit.canonical_history
    );
}

fn done(reason: ModelFinishReason) -> FakeStep {
    FakeStep::Emit(ModelEvent::Completed {
        finish_reason: reason,
        usage: None,
    })
}

fn proposal_start(call: &str) -> FakeStep {
    FakeStep::Emit(ModelEvent::ToolCallStarted {
        block_index: ContentBlockIndex::new(1),
        call: ToolCallStart {
            id: ToolCallId::new(call),
            tool_id: ToolId::new("tool-alpha"),
            name: "alpha".to_owned(),
        },
    })
}

fn proposal_arguments(call: &str, fragment: &str) -> FakeStep {
    FakeStep::Emit(ModelEvent::ToolCallArgumentsDelta {
        block_index: ContentBlockIndex::new(1),
        call_id: ToolCallId::new(call),
        arguments_delta: fragment.to_owned(),
    })
}

fn proposal_complete(call: &str) -> FakeStep {
    FakeStep::Emit(ModelEvent::ToolCallCompleted {
        block_index: ContentBlockIndex::new(1),
        call: ToolCall {
            id: ToolCallId::new(call),
            tool_id: ToolId::new("tool-alpha"),
            name: "alpha".to_owned(),
            arguments: serde_json::json!({}),
            arguments_error: None,
        },
    })
}

#[tokio::test]
async fn many_provider_deltas_coalesce_into_few_publication_writes() {
    let mut script = vec![started()];
    for index in 0..40u32 {
        script.push(text(&(index % 10).to_string()));
    }
    script.push(done(ModelFinishReason::Stop));
    let model = fake_model(vec![script]);
    let run = run(
        "conv_52da5d5b-4895-7cc9-a592-012b9626a213",
        &model,
        CoalescePolicy {
            max_bytes: 10,
            max_latency_millis: u64::MAX,
        },
    )
    .await;

    assert_eq!(
        run.audit.publication_frames.len(),
        4,
        "40 provider deltas became 4 threshold flushes; the final receipt is canonical"
    );
    assert_eq!(
        run.audit.released_publication_text().len(),
        40,
        "coalescing loses no released byte"
    );
    let sequences: Vec<u64> = run
        .audit
        .publication_frames
        .iter()
        .map(|frame| frame.sequence)
        .collect();
    assert_eq!(sequences, vec![0, 1, 2, 3]);
}

#[tokio::test]
async fn partial_block_order_and_final_canonical_content_are_both_exact() {
    let delta = |index, value: &str| {
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(index),
            text: value.into(),
        })
    };
    let model = fake_model(vec![vec![
        started(),
        delta(0, "a"),
        delta(1, "b"),
        delta(0, "c"),
        done(ModelFinishReason::Stop),
    ]]);
    let observed = run(
        "conv_30d0c537-fb0d-77a2-8a6b-9e1d7d4a0741",
        &model,
        CoalescePolicy {
            max_bytes: 1,
            max_latency_millis: u64::MAX,
        },
    )
    .await;
    let deltas: Vec<_> = observed
        .audit
        .publication_frames
        .iter()
        .map(|frame| {
            let PublicationPayload::TextSuffix {
                block_index,
                suffix,
            } = &frame.payload
            else {
                panic!("only partial text frames")
            };
            (frame.sequence, block_index.get(), suffix.as_str())
        })
        .collect();
    assert_eq!(deltas, vec![(0, 0, "a"), (1, 1, "b"), (2, 0, "c")]);
    assert_eq!(
        observed.audit.canonical_notifications,
        vec![observed.audit.messages().last().unwrap().clone()]
    );
    let MessageBlock::Assistant(assistant) = &observed.audit.canonical_notifications[0] else {
        panic!("Assistant notification")
    };
    assert_eq!(
        assistant.content,
        vec!["ac", "b"]
            .into_iter()
            .map(
                |text| rustx_transcript::message::types::AssistantContentBlock::Text(TextBlock {
                    text: text.into()
                })
            )
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn latency_flush_is_driven_by_the_injected_clock() {
    let script = || {
        vec![vec![
            started(),
            text("alpha"),
            text("beta"),
            text("gamma"),
            done(ModelFinishReason::Stop),
        ]]
    };

    let parked = run(
        "conv_3ca052fa-fbf2-72af-8f93-5d4c315a82b1",
        &fake_model(script()),
        quiet_policy(),
    )
    .await;
    assert_eq!(
        parked.audit.publication_frames.len(),
        0,
        "with no byte or latency trigger, only the canonical receipt publishes content"
    );
    assert_eq!(parked.audit.released_publication_text(), "");
    assert_eq!(
        parked.audit.canonical_notifications,
        vec![parked.audit.messages().last().unwrap().clone()]
    );
    let MessageBlock::Assistant(assistant) = &parked.audit.canonical_notifications[0] else {
        panic!("Assistant notification")
    };
    assert_eq!(
        assistant.content,
        vec![
            rustx_transcript::message::types::AssistantContentBlock::Text(TextBlock {
                text: "alphabetagamma".into()
            })
        ]
    );

    let flushing = run(
        "conv_d764b1ab-7946-7581-b9bd-fdd59d5af45c",
        &fake_model(script()),
        CoalescePolicy {
            max_bytes: usize::MAX,
            max_latency_millis: 0,
        },
    )
    .await;
    assert_eq!(
        flushing.audit.publication_frames.len(),
        3,
        "an already-elapsed latency window flushes each delta; final content is canonical"
    );
    assert_eq!(flushing.audit.released_publication_text(), "alphabetagamma");
    assert_eq!(flushing.clock.now_millis(), 0);
}

#[tokio::test]
async fn chatty_provider_cannot_postpone_the_oldest_publication_deadline() {
    let (first_release, first_receiver) = support::fake::model_release();
    let (second_release, second_receiver) = support::fake::model_release();
    let model = fake_model(vec![vec![
        started(),
        text("seed"),
        text("a"),
        FakeStep::ParkUntilReleased(first_receiver),
        text("b"),
        FakeStep::ParkUntilReleased(second_receiver),
        done(ModelFinishReason::Stop),
    ]]);
    let fixture =
        common::tool_runtime_with_store("conv_5088f8c6-d684-7d86-8008-bcdd7b9ac230", None);
    let tool_runtime: rustx::tools::runtime::ConversationToolRuntime = (*fixture).clone();
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let publication = common::RecordingPublicationObserver::default();
    let clock = Arc::new(ManualMonotonicClock::new());
    let mut execution = AgentExecution::new(
        request("conv_5088f8c6-d684-7d86-8008-bcdd7b9ac230", &model),
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        context_runtime(&model),
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_publication_policy(
        CoalescePolicy {
            max_bytes: "seed".len(),
            max_latency_millis: 100,
        },
        Arc::clone(&clock) as Arc<dyn MonotonicClock>,
    );
    execution.observe(&publication);
    let execution = execution.run();
    tokio::pin!(execution);

    let mut emitted = model.emitted();
    let mut parked = model.parked();
    tokio::select! {
        result = &mut execution => panic!("agent execution ended before first delta: {result:?}"),
        count = emitted.wait_for(|count| *count >= 3) => {
            count.expect("first delta emitted");
        }
    }
    tokio::select! {
        result = &mut execution => panic!("agent execution ended before provider park: {result:?}"),
        is_parked = parked.wait_for(|is_parked| *is_parked) => {
            is_parked.expect("provider parked after first delta");
        }
    }
    let mut frame_count = publication.frame_count();

    clock.advance(99);
    assert_eq!(
        *frame_count.borrow(),
        1,
        "only the initial prefix before t=100 ms"
    );
    first_release.send_replace(true);
    tokio::select! {
        result = &mut execution => panic!("agent execution ended before second delta: {result:?}"),
        count = emitted.wait_for(|count| *count >= 4) => {
            count.expect("second delta emitted at t=99 ms");
        }
    }

    clock.advance(1);
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            result = &mut execution => panic!("agent execution ended before deadline release: {result:?}"),
            count = frame_count.wait_for(|count| *count >= 2) => {
                count.expect("publication observer remains connected");
            }
        }
    })
    .await
    .expect("oldest publication deadline wakes the loop");
    assert_eq!(publication.released_text(), "seedab");

    second_release.send_replace(true);
    let _ = execution.await;
}

#[tokio::test]
async fn quiet_provider_releases_first_output_then_waits_for_the_suffix_deadline() {
    let (release, receiver) = support::fake::model_release();
    let (finish, last) = support::fake::model_release();
    let model = fake_model(vec![vec![
        started(),
        text("quiet"),
        FakeStep::ParkUntilReleased(receiver),
        text(" suffix"),
        FakeStep::ParkUntilReleased(last),
        done(ModelFinishReason::Stop),
    ]]);
    let fixture =
        common::tool_runtime_with_store("conv_99c4255f-a23f-7e98-aad5-c738b458e2a5", None);
    let tool_runtime: rustx::tools::runtime::ConversationToolRuntime = (*fixture).clone();
    let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let publication = common::RecordingPublicationObserver::default();
    let clock = Arc::new(ManualMonotonicClock::new());
    let mut execution = AgentExecution::new(
        request("conv_99c4255f-a23f-7e98-aad5-c738b458e2a5", &model),
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        context_runtime(&model),
        &tool_runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime");
    execution.install_publication_policy(
        CoalescePolicy {
            max_bytes: usize::MAX,
            max_latency_millis: 50,
        },
        Arc::clone(&clock) as Arc<dyn MonotonicClock>,
    );
    execution.observe(&publication);
    let execution = execution.run();
    tokio::pin!(execution);

    let mut emitted = model.emitted();
    let mut parked = model.parked();
    tokio::select! {
        result = &mut execution => panic!("agent execution ended before quiet payload: {result:?}"),
        count = emitted.wait_for(|count| *count >= 2) => {
            count.expect("quiet provider emitted its payload");
        }
    }
    tokio::select! {
        result = &mut execution => panic!("agent execution ended before quiet provider park: {result:?}"),
        is_parked = parked.wait_for(|is_parked| *is_parked) => {
            is_parked.expect("quiet provider is parked");
        }
    }
    let mut frame_count = publication.frame_count();
    assert_eq!(*frame_count.borrow(), 1);
    assert_eq!(clock.now_millis(), 0);
    assert_eq!(publication.released_text(), "quiet");
    release.send_replace(true);
    tokio::select! {
        result = &mut execution => panic!("ended before suffix: {result:?}"),
        count = emitted.wait_for(|count| *count >= 3) => {
            count.expect("suffix emitted");
        }
    }
    clock.advance(49);
    assert_eq!(*frame_count.borrow(), 1);
    clock.advance(1);
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            result = &mut execution => panic!("ended before suffix deadline: {result:?}"),
            count = frame_count.wait_for(|count| *count >= 2) => {
                count.expect("publication observer remains connected");
            }
        }
    })
    .await
    .expect("quiet provider deadline wakes the loop");
    assert_eq!(publication.released_text(), "quiet suffix");
    finish.send_replace(true);
    let _ = execution.await;
    assert_eq!(
        model.requests().len(),
        1,
        "the test has one provider request"
    );
}

#[tokio::test]
async fn tool_proposal_boundaries_are_released_as_their_own_frames() {
    let model = fake_model(vec![vec![
        started(),
        text("thinking"),
        proposal_start("call-1"),
        proposal_arguments("call-1", "{}"),
        proposal_complete("call-1"),
        done(ModelFinishReason::ToolCalls),
    ]]);
    let definition = common::tool_policies(
        "alpha",
        "tool-alpha",
        rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly,
    );
    let mut tools = ToolRegistry::new();
    support::fake::FakeTool::new(definition, support::fake::success_result("ok"))
        .register(&mut tools);
    let run = run_with(
        "conv_6a0e034d-cbae-7d44-91e1-1601d8effa70",
        &model,
        tools,
        CoalescePolicy {
            max_bytes: 1,
            max_latency_millis: u64::MAX,
        },
        None,
    )
    .await;

    let payloads: Vec<&PublicationPayload> = run
        .audit
        .publication_frames
        .iter()
        .map(|frame| &frame.payload)
        .collect();
    assert!(matches!(payloads[0], PublicationPayload::TextSuffix { .. }));
    assert!(matches!(
        payloads[1],
        PublicationPayload::ProposedToolCallStarted { .. }
    ));
    assert!(
        payloads.iter().any(|payload| matches!(
            payload,
            PublicationPayload::ProposedToolCallCompleted { .. }
        )),
        "the completed proposal is its own observable transition"
    );
}

#[tokio::test]
async fn a_failed_live_output_update_releases_no_frame() {
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_f927f4f5-3c30-76ad-855f-361912246400",
        ))
        .expect("durable store"),
    );
    store.arm_fail_publication_frames_times(1);
    let model = fake_model(vec![vec![
        started(),
        text("never released"),
        done(ModelFinishReason::Stop),
    ]]);
    let run = run_with(
        "conv_f927f4f5-3c30-76ad-855f-361912246400",
        &model,
        ToolRegistry::new(),
        CoalescePolicy {
            max_bytes: 4,
            max_latency_millis: u64::MAX,
        },
        Some(Arc::clone(&store)),
    )
    .await;

    assert!(
        run.audit.publication_frames.is_empty(),
        "a rejected live frame is never released"
    );
    assert_eq!(
        run.audit
            .durable_failure_kind
            .map(rustx::agent::DurableFailureKind::as_str),
        Some("publication"),
        "the attempt reports the publication-plane durability failure"
    );
    assert!(matches!(run.audit.outcome, AttemptOutcome::Failed { .. }));
    assert!(
        run.audit.messages().len() == 1,
        "no Assistant message became canonical"
    );
}

#[tokio::test]
async fn a_failed_model_settlement_releases_no_final_payload() {
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_773452a9-b122-7082-8fb0-4a674050176c",
        ))
        .expect("durable store"),
    );
    store.arm_fail_publication_terminal_times(1);
    let model = fake_model(vec![vec![
        started(),
        text("tail"),
        done(ModelFinishReason::Stop),
    ]]);
    let run = run_with(
        "conv_773452a9-b122-7082-8fb0-4a674050176c",
        &model,
        ToolRegistry::new(),
        quiet_policy(),
        Some(Arc::clone(&store)),
    )
    .await;

    assert!(
        run.audit.publication_frames.is_empty(),
        "the buffered tail is released only after model settlement commits"
    );
    assert!(matches!(run.audit.outcome, AttemptOutcome::Failed { .. }));
    assert_eq!(
        run.audit.canonical_notifications,
        [] as [rustx_transcript::message::types::MessageBlock; 0]
    );
    assert_eq!(
        run.audit.messages().len(),
        1,
        "failed final acceptance leaves only input"
    );
    assert!(
        !run.audit
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestCompleted { .. })),
        "the failed final transaction publishes no provider completion"
    );
}

#[tokio::test]
async fn assembler_finish_failure_retains_aborted_output_without_accepting_proposal() {
    let model = fake_model(vec![vec![
        started(),
        text("visible"),
        proposal_start("call-1"),
        done(ModelFinishReason::ToolCalls),
    ]]);
    let run = run(
        "conv_28323f58-01b4-7ec8-82ba-e5156e469e84",
        &model,
        CoalescePolicy {
            max_bytes: 1,
            max_latency_millis: u64::MAX,
        },
    )
    .await;

    assert!(
        !run.audit.publication_frames.is_empty(),
        "the one-byte pressure policy released the proposal before rejection"
    );
    assert!(
        !run.audit
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestCompleted { .. })),
        "a structurally rejected stream commits no provider outcome"
    );
    let messages = run.audit.messages();
    let [MessageBlock::User(_), MessageBlock::Assistant(partial)] = messages else {
        panic!("expected the input and aborted reply, got {messages:?}");
    };
    assert!(partial.aborted);
    assert!(matches!(
        partial.content.first(),
        Some(AssistantContentBlock::Text(block)) if block.text == "visible"
    ));
    assert!(!run.audit.event_history.iter().any(|event| matches!(
        event,
        RuntimeEvent::ToolExecutionStarted { .. } | RuntimeEvent::ToolMessageCommitted { .. }
    )));
}

#[tokio::test]
async fn preflight_rejection_settles_in_band_without_executing() {
    let model = fake_model(vec![
        vec![
            started(),
            text("calling"),
            proposal_start("call-1"),
            proposal_arguments("call-1", "{}"),
            proposal_complete("call-1"),
            done(ModelFinishReason::ToolCalls),
        ],
        vec![started(), text("recovered"), done(ModelFinishReason::Stop)],
    ]);
    let run = run(
        "conv_57b70711-c789-73c2-a31e-df12a1c97700",
        &model,
        quiet_policy(),
    )
    .await;

    assert!(
        run.audit
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ModelRequestCompleted { .. })),
        "the provider outcome (P) committed before the preflight boundary"
    );
    let messages = run.audit.messages();
    let [
        MessageBlock::User(_),
        MessageBlock::Assistant(tool_turn),
        MessageBlock::Tool(result),
        MessageBlock::Assistant(answer),
    ] = messages
    else {
        panic!("expected input, tool turn, failed result and answer, got {messages:?}");
    };
    assert!(!tool_turn.aborted);
    assert!(matches!(
        tool_turn.content.last(),
        Some(AssistantContentBlock::ToolCall(call)) if call.name == "alpha"
    ));
    assert!(matches!(
        result.result.status,
        ToolExecutionStatus::Failed { .. }
    ));
    assert!(matches!(
        answer.content.as_slice(),
        [AssistantContentBlock::Text(block)] if block.text == "recovered"
    ));
    assert!(
        !run.audit
            .event_history
            .iter()
            .any(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. })),
        "the undeclared proposal has no Tool Plane execution fact"
    );
    assert_eq!(
        run.audit
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::ToolMessageCommitted { .. }))
            .count(),
        1,
        "the failed result settles exactly once"
    );
    assert!(matches!(
        run.audit.outcome,
        AttemptOutcome::Completed {
            finish_reason: ModelFinishReason::Stop
        }
    ));
}

#[tokio::test]
async fn a_completed_turn_leaves_no_output_checkpoint() {
    let store = Arc::new(
        rustx_session::Session::in_memory(ConversationId::new(
            "conv_5fae99b2-17ed-70c2-8c0a-d9455f2477d8",
        ))
        .expect("durable store"),
    );
    let model = fake_model(vec![vec![
        started(),
        text("hello "),
        text("world"),
        done(ModelFinishReason::Stop),
    ]]);
    let run = run_with(
        "conv_5fae99b2-17ed-70c2-8c0a-d9455f2477d8",
        &model,
        ToolRegistry::new(),
        quiet_policy(),
        Some(Arc::clone(&store)),
    )
    .await;

    assert!(matches!(
        run.audit.outcome,
        AttemptOutcome::Completed { .. }
    ));
    assert!(
        store
            .load_unsettled_publication_streams()
            .expect("unsettled")
            .is_empty(),
        "a completed model turn retains no output checkpoint"
    );
    let MessageBlock::Assistant(assistant) =
        run.audit.messages().last().expect("Assistant message")
    else {
        panic!("the final message is the canonical Assistant message");
    };
    let rustx_transcript::message::types::AssistantContentBlock::Text(block) =
        &assistant.content[0]
    else {
        panic!("the canonical message carries the assembled text");
    };
    assert_eq!(block.text, "hello world");
    assert_eq!(
        run.audit.publication_frames,
        [] as [rustx_session::stream::PublicationFrame; 0]
    );
    assert_eq!(
        run.audit.canonical_notifications,
        vec![MessageBlock::Assistant(assistant.clone())],
        "the complete canonical content was actually released for display"
    );
}

#[tokio::test]
async fn the_event_journal_is_independent_of_the_delta_count() {
    async fn journal_len(conversation: &str, deltas: usize) -> usize {
        let mut script = vec![started()];
        for _ in 0..deltas {
            script.push(text("x"));
        }
        script.push(done(ModelFinishReason::Stop));
        let model = fake_model(vec![script]);
        let run = run(
            conversation,
            &model,
            CoalescePolicy {
                max_bytes: 1,
                max_latency_millis: u64::MAX,
            },
        )
        .await;
        assert!(run.audit.publication_frames.len() >= deltas);
        run.audit.event_history.len()
    }

    let quiet = journal_len("conv_bf971fb7-a072-7c1a-bb8c-0337887594bc", 2).await;
    let chatty = journal_len("conv_28351899-1298-7aa1-8b2d-ed78ff260826", 200).await;
    assert_eq!(
        quiet, chatty,
        "198 additional released increments cost zero additional Event Journal rows"
    );
}

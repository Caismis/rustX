use super::super::{common, support};
use support::runtime_client_conformance::one_turn_stop;

use std::sync::Arc;

use rustx::context::{AgentStatusClock, AgentStatusConfig, AgentStatusEngine, AgentStatusModuleId};
use rustx::message::types::{ContentBlockIndex, MessageBlock, UserContentBlock};
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::runtime::identity::ToolId;
use rustx::runtime_client::{
    RuntimeClientEvent, RuntimeClientHost, RuntimeClientProtocolEvent, RuntimeClientRequest,
    RuntimeClientResult,
};
use rustx::tools::executor::ToolRegistry;
use rustx::tools::types::{ToolExecutionPolicy, ToolOrigin, ToolReplayPolicy};
use support::audit::assert_permission_reminder;
use support::fake::{
    FakeModel, FakeStep, FakeTool, ScriptedCall, await_started, success_result, tool_call_events,
};

#[derive(Debug, Clone, Copy)]
struct FixedStatusClock;

impl AgentStatusClock for FixedStatusClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-08-07T12:00:00Z")
            .expect("fixed clock")
            .with_timezone(&chrono::Utc)
    }
}

fn status_engine() -> AgentStatusEngine {
    AgentStatusEngine::new(AgentStatusConfig::default(), Arc::new(FixedStatusClock))
}

async fn host(
    conversation: &str,
    model: FakeModel,
    tools: ToolRegistry,
    status_engine: AgentStatusEngine,
    replay_limit: Option<usize>,
) -> (Arc<FakeModel>, RuntimeClientHost) {
    support::runtime_client_fixture::RuntimeClientFixture::builder(conversation)
        .model(model)
        .tools(tools)
        .status_engine(status_engine)
        .replay_limit(replay_limit)
        .build()
        .await
        .into_parts()
}

const STREAM_LIVENESS_GUARD: std::time::Duration = std::time::Duration::from_mins(2);

async fn receive_until(
    subscription: &rustx::runtime_client::EventSubscription,
    mut predicate: impl FnMut(&RuntimeClientProtocolEvent) -> bool,
) -> Vec<RuntimeClientProtocolEvent> {
    tokio::time::timeout(STREAM_LIVENESS_GUARD, async {
        let mut seen = Vec::new();
        loop {
            let delivery = subscription.next().await;
            let rustx::runtime_client::EventDelivery::Event(event) = delivery else {
                panic!("subscription must stay open and contiguous, got {delivery:?}");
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

fn scripted(id: &str, tool_id: &str, name: &str, arguments: serde_json::Value) -> ScriptedCall {
    ScriptedCall {
        id: Box::leak(id.to_owned().into_boxed_str()),
        tool_id: Box::leak(tool_id.to_owned().into_boxed_str()),
        name: Box::leak(name.to_owned().into_boxed_str()),
        arguments,
    }
}

fn text(text: &str) -> Vec<UserContentBlock> {
    vec![UserContentBlock::Text(rustx::message::content::TextBlock {
        text: text.to_owned(),
    })]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn foreground_tools_project_with_stable_identities() {
    let call_a = scripted("call-a", "tool-alpha", "alpha", serde_json::json!({"n": 1}));
    let call_b = scripted("call-b", "tool-beta", "beta", serde_json::json!({"n": 2}));
    let mut first = vec![FakeStep::Emit(ModelEvent::Started)];
    for (block, call) in [&call_a, &call_b].into_iter().enumerate() {
        let block = u32::try_from(block).expect("fits");
        for event in tool_call_events(block, call) {
            first.push(FakeStep::Emit(event));
        }
    }
    first.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    let model = FakeModel::new(vec![first, one_turn_stop()]);
    let (tool_a, release_a) = FakeTool::parking(
        common::tool_policies("alpha", "tool-alpha", ToolExecutionPolicy::ForegroundOnly),
        success_result("a"),
    );
    let (tool_b, release_b) = FakeTool::parking(
        common::tool_policies("beta", "tool-beta", ToolExecutionPolicy::ForegroundOnly),
        success_result("b"),
    );
    let mut started_a = tool_a.started();
    let mut started_b = tool_b.started();
    let completed_b = tool_b.completed();
    let mut controller_completed_b = completed_b.clone();
    let mut tools = ToolRegistry::new();
    tool_a.register(&mut tools);
    tool_b.register(&mut tools);
    let (_, host) = host(
        "conv_aeac2a03-8889-74cb-b0a2-ba01d29bc2a8",
        model,
        tools,
        status_engine(),
        None,
    )
    .await;
    let (attachment, _) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach");
    let subscription = attachment
        .subscribe_events(rustx::runtime_client::RuntimeClientCursor::new(0))
        .expect("subscribe");

    let controller = tokio::spawn(async move {
        await_started(&mut started_a, "A started").await;
        await_started(&mut started_b, "B started").await;
        release_b.send_replace(true);
        controller_completed_b
            .wait_for(|order| order.iter().any(|name| name == "beta"))
            .await
            .expect("B completed physically first");
        release_a.send_replace(true);
    });

    attachment
        .handle_request_async(RuntimeClientRequest::SubmitInbound {
            id: rustx::runtime_client::RequestId::new(1),
            content: text("run tools"),
        })
        .await;
    let events = receive_until(&subscription, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    controller.await.expect("controller");

    let settled_calls: Vec<&str> = events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|event| match event {
            RuntimeClientEvent::ToolExecutionSettled { tool_call_id, .. } => Some(
                tool_call_id
                    .as_ref()
                    .expect("small fixture call ID")
                    .as_str(),
            ),
            _ => None,
        })
        .collect();
    assert_eq!(settled_calls, vec!["call-b", "call-a"]);
    let started_calls: Vec<&str> = events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|event| match event {
            RuntimeClientEvent::ToolExecutionStarted { tool_call_id, .. } => Some(
                tool_call_id
                    .as_ref()
                    .expect("small fixture call ID")
                    .as_str(),
            ),
            _ => None,
        })
        .collect();
    assert_eq!(started_calls, vec!["call-a", "call-b"]);

    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert!(
        snapshot.attempt.expect("attempt").foreground.is_empty(),
        "the subsequent stopping request contains no foreground calls"
    );
    let response = attachment.handle_request(RuntimeClientRequest::TranscriptPageGet {
        id: rustx::runtime_client::RequestId::new(2),
        before_cursor: None,
        limit: 32,
    });
    let Some(RuntimeClientResult::TranscriptPage { page }) = response.result else {
        panic!("bounded native transcript");
    };
    assert!(page.source_cut.is_some());
    let foreground = support::runtime_client_conformance::transcript_tool_slots(&page);
    assert_eq!(foreground.len(), 2);
    assert_eq!(
        foreground[0]
            .call_id
            .as_ref()
            .expect("small fixture call ID")
            .as_str(),
        "call-a"
    );
    assert_eq!(
        foreground[1]
            .call_id
            .as_ref()
            .expect("small fixture call ID")
            .as_str(),
        "call-b"
    );
    assert!(foreground.iter().all(|slot| matches!(
        slot.state,
        rustx::observation::tool::ForegroundToolState::Settled { .. }
    )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streaming_repair_from_a_mid_stream_snapshot() {
    let (release_tx, release_rx) = support::fake::model_release();
    let model = FakeModel::new(vec![vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: "hello ".to_owned(),
        }),
        FakeStep::ParkUntilReleased(release_rx),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: "world".to_owned(),
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]]);
    let (_, host) = host(
        "conv_8c71da20-3b8d-7d28-9932-365936b4ca5c",
        model,
        ToolRegistry::new(),
        status_engine(),
        None,
    )
    .await;
    let (attachment, _) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach");
    let subscription = attachment
        .subscribe_events(rustx::runtime_client::RuntimeClientCursor::new(0))
        .expect("subscribe");
    attachment
        .handle_request_async(RuntimeClientRequest::SubmitInbound {
            id: rustx::runtime_client::RequestId::new(1),
            content: text("go"),
        })
        .await;
    receive_until(&subscription, |event| {
        event.event.facts().iter().any(|fact| matches!(fact, RuntimeClientEvent::BlockContentAdvanced { kind, .. } if kind == "text"))
    })
    .await;

    let (snapshot, _cursor) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    let in_flight = snapshot
        .attempt
        .as_ref()
        .and_then(|attempt| attempt.in_flight.as_ref())
        .expect("in-flight repair state");
    assert_eq!(
        in_flight.blocks,
        vec![rustx::runtime_client::InFlightBlock::Text {
            block_index: ContentBlockIndex::new(0),
            text: "hello ".to_owned(),
        }]
    );

    release_tx.send(true).expect("release");
    let resumed = receive_until(&subscription, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    let deltas: Vec<String> = resumed
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|event| match event {
            RuntimeClientEvent::BlockContentAdvanced {
                kind,
                inline_delta: Some(delta),
                ..
            } if kind == "text" => Some(delta.clone()),
            _ => None,
        })
        .collect();
    assert!(
        deltas.is_empty(),
        "the final tail uses the canonical notification"
    );
    let committed: Vec<_> = resumed
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|fact| match fact {
            RuntimeClientEvent::MessageCommitted {
                message: MessageBlock::Assistant(assistant),
                ..
            } => Some(assistant),
            _ => None,
        })
        .collect();
    assert_eq!(
        committed.len(),
        1,
        "one canonical rebind after the partial checkpoint"
    );
    assert_eq!(
        committed[0].content,
        vec![rustx::message::types::AssistantContentBlock::Text(
            rustx::message::content::TextBlock {
                text: "hello world".into()
            }
        )]
    );

    let (final_snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    let committed_text = final_snapshot
        .messages
        .iter()
        .find_map(|message| match message {
            MessageBlock::Assistant(assistant) => {
                assistant.content.iter().find_map(|block| match block {
                    rustx::message::types::AssistantContentBlock::Text(text) => {
                        Some(text.text.clone())
                    }
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("committed Assistant text");
    assert_eq!(committed_text, "hello world");
    assert!(
        final_snapshot
            .attempt
            .as_ref()
            .and_then(|attempt| attempt.in_flight.as_ref())
            .is_none()
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stalled_subscriber_resyncs_explicitly_and_never_buffers() {
    let (release, release_rx) = support::fake::model_release();
    let model = FakeModel::new(vec![vec![
        FakeStep::ParkUntilReleased(release_rx),
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: "done".to_owned(),
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]]);
    let (model_handle, host) = host(
        "conv_c775d7be-9b7e-787b-8097-da98d4a2c0bc",
        model,
        ToolRegistry::new(),
        status_engine(),
        Some(2),
    )
    .await;
    let mut parked = model_handle.parked();
    let (attachment, _) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach");
    let stalled = attachment
        .subscribe_events(rustx::runtime_client::RuntimeClientCursor::new(0))
        .expect("subscribe");
    attachment
        .handle_request_async(RuntimeClientRequest::SubmitInbound {
            id: rustx::runtime_client::RequestId::new(1),
            content: text("go"),
        })
        .await;
    parked
        .wait_for(|parked| *parked)
        .await
        .expect("model parks before the release");

    let delivery = stalled.try_next();
    let rustx::runtime_client::EventDelivery::ResyncRequired {
        after_cursor,
        earliest_serviceable,
    } = delivery
    else {
        panic!("a subscriber behind the retention must resync, got {delivery:?}");
    };
    assert_eq!(after_cursor.get(), 0);
    assert!(earliest_serviceable.get() > 0);
    assert_eq!(
        stalled.try_next(),
        rustx::runtime_client::EventDelivery::ResyncRequired {
            after_cursor,
            earliest_serviceable,
        },
        "the lag verdict is stable, never a partial catch-up"
    );

    let error = attachment
        .subscribe_events(rustx::runtime_client::RuntimeClientCursor::new(0))
        .expect_err("evicted cursor is unserviceable");
    assert!(matches!(
        error,
        rustx::runtime_client::RuntimeClientError::ResyncRequired {
            after_cursor,
            ..
        } if after_cursor.get() == 0
    ));

    let (snapshot, cursor) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(
        snapshot.messages.len(),
        3,
        "the inbound message, Agent Status and permission reminder committed"
    );
    let reminder_id = assert_permission_reminder(&snapshot.messages).id.clone();
    let mut resumed = attachment
        .subscribe_events(cursor)
        .expect("the snapshot cursor is always serviceable");
    release.send_replace(true);

    let mut expected = cursor.get();
    let mut repairs = 0_u32;
    loop {
        let delivery = tokio::time::timeout(STREAM_LIVENESS_GUARD, resumed.next())
            .await
            .expect("the stream must not stall");
        match delivery {
            rustx::runtime_client::EventDelivery::Event(event) => {
                expected += 1;
                assert_eq!(
                    event.cursor.get(),
                    expected,
                    "a subscription observes strictly contiguous cursors"
                );
                if event
                    .event
                    .facts()
                    .iter()
                    .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
                {
                    break;
                }
            }
            rustx::runtime_client::EventDelivery::ResyncRequired { .. } => {
                repairs += 1;
                assert!(repairs < 32, "repairing must converge");
                let (repaired, repaired_cursor) = host
                    .checkpoint()
                    .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
                    .expect("snapshot");
                if repaired.attempt.as_ref().is_some_and(|attempt| {
                    matches!(
                        attempt.phase,
                        rustx::runtime_client::RuntimeClientAttemptPhase::Settled { .. }
                    )
                }) {
                    break;
                }
                expected = repaired_cursor.get();
                resumed = attachment
                    .subscribe_events(repaired_cursor)
                    .expect("the snapshot cursor is always serviceable");
            }
            other => panic!("the subscription stays open, got {other:?}"),
        }
    }

    let (final_snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(final_snapshot.messages.len(), 4);
    assert_eq!(
        assert_permission_reminder(&final_snapshot.messages).id,
        reminder_id
    );
    assert!(matches!(
        final_snapshot.attempt.expect("attempt").phase,
        rustx::runtime_client::RuntimeClientAttemptPhase::Settled { .. }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agent_status_shares_one_composition() {
    let model = FakeModel::new(vec![one_turn_stop()]);
    let (model_handle, host) = host(
        "conv_e20d97cc-98d3-7a99-9bf6-2964ebac2016",
        model,
        ToolRegistry::new(),
        status_engine(),
        None,
    )
    .await;
    let (attachment, _) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach");
    let subscription = attachment
        .subscribe_events(rustx::runtime_client::RuntimeClientCursor::new(0))
        .expect("subscribe");
    attachment
        .handle_request_async(RuntimeClientRequest::SubmitInbound {
            id: rustx::runtime_client::RequestId::new(1),
            content: text("go"),
        })
        .await;
    let mut events = receive_until(&subscription, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AgentStatusComposed { .. }))
    })
    .await;
    let terminal_events = receive_until(&subscription, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    events.extend(terminal_events);
    assert_eq!(
        events
            .iter()
            .filter(|event| event
                .event
                .facts()
                .iter()
                .any(|fact| matches!(fact, RuntimeClientEvent::AgentStatusComposed { .. })))
            .count(),
        1,
        "ContextContributionEmitted remains an internal fact; one composition is the only client status event"
    );
    let (status_view, evicted_status_message_id) = events
        .iter()
        .flat_map(|event| event.event.facts())
        .find_map(|event| match event {
            RuntimeClientEvent::AgentStatusComposed {
                status,
                evicted_status_message_id,
                ..
            } => Some((status, evicted_status_message_id)),
            _ => None,
        })
        .expect("status event");
    assert!(
        evicted_status_message_id.is_none(),
        "the first composition of a conversation evicts nothing"
    );
    let requests = model_handle.requests();
    assert_eq!(requests.len(), 1);
    let model_rendered = requests[0]
        .messages
        .iter()
        .find_map(|message| match message {
            rustx::model::ModelInputMessage::Canonical(MessageBlock::User(user))
                if matches!(
                    &user.kind,
                    rustx::message::types::InboundKind::Context(
                        rustx::message::types::ContextKind::AgentStatus(_)
                    )
                ) =>
            {
                user.content.first().and_then(|content| match content {
                    rustx::message::types::UserContentBlock::Text(text) => Some(text.text.clone()),
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("model path carries canonical Agent Status");
    assert_eq!(
        status_view.rendered, model_rendered,
        "client view derives from the same composition as the model path"
    );
    assert!(matches!(
        status_view.sections.first(),
        Some(rustx::observation::status::RuntimeClientStatusSection::Temporal { .. })
    ));
    let composed_wire = serde_json::to_value(
        events
            .iter()
            .flat_map(|event| event.event.facts())
            .find(|fact| matches!(fact, RuntimeClientEvent::AgentStatusComposed { .. }))
            .expect("status fact in the complete transition"),
    )
    .expect("the composition event serializes");
    assert!(
        composed_wire.get("evicted_status_message_id").is_none(),
        "an admission that evicted nothing carries no eviction field"
    );
    let status_wire = serde_json::to_value(status_view).expect("status view serializes");
    assert!(
        status_wire.get("target_message_id").is_none(),
        "the old ambiguous top-level target identity is removed"
    );
    assert_eq!(
        status_wire["status_message_id"],
        serde_json::json!(status_view.status_message_id)
    );
    assert_eq!(
        status_wire["opportunities"]["fresh_inbound"]["target_message_id"],
        serde_json::json!(
            status_view
                .opportunities
                .fresh_inbound
                .as_ref()
                .expect("FreshInbound is populated by the current producer")
                .target_message_id
        )
    );
    assert!(
        status_view.opportunities.fresh_inbound.is_some(),
        "the current FreshInbound-only producer still populates its opportunity"
    );
    assert!(
        status_wire["opportunities"]
            .get("post_tool_batch")
            .is_none(),
        "PostToolBatch has no production wire field before it has a producer"
    );
    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    let target_message_id = status_view
        .opportunities
        .fresh_inbound
        .as_ref()
        .expect("FreshInbound is populated by the current producer")
        .target_message_id
        .clone()
        .expect("native inline FreshInbound identity");
    let response = attachment.handle_request(RuntimeClientRequest::TranscriptPageGet {
        id: rustx::runtime_client::RequestId::new(2),
        before_cursor: None,
        limit: 32,
    });
    let Some(RuntimeClientResult::TranscriptPage { page }) = response.result else {
        panic!("bounded native transcript");
    };
    assert!(page.source_cut.is_some());
    let target_locator = status_view
        .opportunities
        .fresh_inbound
        .as_ref()
        .expect("native FreshInbound")
        .target_locator
        .as_ref()
        .expect("positive canonical target locator");
    let loaded = page.entries.iter().any(|entry| matches!(&entry.item, rustx::observation::transcript::RuntimeClientTranscriptItem::Message { message } if rustx::conversation::message_id_of(message) == target_message_id));
    let deferred = page
        .deferred_entries
        .iter()
        .filter_map(|item| item.value.as_ref())
        .filter(|value| value.get("locator").is_some())
        .any(|value| {
            let descriptor: rustx::observation::transcript::RuntimeClientMessageDescriptor =
                rustx::observation::bounded::decode_domain_value(value.clone())
                    .expect("finite original message descriptor");
            descriptor.locator == *target_locator
                && descriptor.identity.as_ref() == Some(&target_message_id)
        });
    assert!(
        loaded || deferred,
        "the exact original inbound identity/locator belongs to the captured durable transcript"
    );
    assert!(
        !snapshot.transcript.entries.iter().any(|entry| matches!(
            &entry.item,
            rustx::observation::transcript::RuntimeClientTranscriptItem::Message { message }
                if rustx::conversation::message_id_of(message)
                    == status_view.status_message_id.as_ref().expect("native inline status identity").clone()
        )),
        "the canonical Agent Status Context message stays out of the durable transcript"
    );
    let committed_status = snapshot
        .messages
        .iter()
        .find_map(|message| match message {
            MessageBlock::User(user)
                if matches!(
                    &user.kind,
                    rustx::message::types::InboundKind::Context(
                        rustx::message::types::ContextKind::AgentStatus(_)
                    )
                ) =>
            {
                Some(user)
            }
            _ => None,
        })
        .expect("canonical status message");
    assert_eq!(
        status_view.status_message_id,
        Some(committed_status.id.clone()),
        "structured status identifies its canonical User context message"
    );
    assert!(snapshot.messages.iter().any(|message| {
        matches!(
            message,
            MessageBlock::User(user)
                if user.id
                    == status_view
                        .opportunities
                        .fresh_inbound
                        .as_ref()
                        .expect("FreshInbound is populated by the current producer")
                        .target_message_id.as_ref().expect("native inline FreshInbound identity").clone()
        )
    }));
    assert!(matches!(
        status_view.sections.first(),
        Some(rustx::observation::status::RuntimeClientStatusSection::Temporal { .. })
    ));
    assert_eq!(
        snapshot
            .statuses
            .last()
            .expect("status view")
            .rendered
            .clone(),
        model_rendered
    );
    assert_eq!(
        snapshot.statuses.as_slice(),
        std::slice::from_ref(status_view.as_ref()),
        "the snapshot window and the live event describe one composition"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disabled_time_and_background_with_no_actionable_todos_emit_no_status() {
    let config = AgentStatusConfig {
        time: rustx::context::TimeStatusConfig {
            enabled: false,
            timezone: None,
        },
        background: rustx::context::BackgroundStatusConfig { enabled: false },
    };
    let engine = AgentStatusEngine::new(config, Arc::new(FixedStatusClock));
    let model = FakeModel::new(vec![one_turn_stop()]);
    let (model_handle, host) = host(
        "conv_6b0a12de-fb32-7981-b2ef-92162bdb2d08",
        model,
        ToolRegistry::new(),
        engine,
        None,
    )
    .await;
    let (attachment, _) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach");
    let subscription = attachment
        .subscribe_events(rustx::runtime_client::RuntimeClientCursor::new(0))
        .expect("subscribe");
    attachment
        .handle_request_async(RuntimeClientRequest::SubmitInbound {
            id: rustx::runtime_client::RequestId::new(1),
            content: text("go"),
        })
        .await;
    let events = receive_until(&subscription, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;
    assert!(events.iter().all(|event| {
        !event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AgentStatusComposed { .. }))
    }));
    let requests = model_handle.requests();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].messages.iter().any(|message| {
        matches!(
            message,
            rustx::model::ModelInputMessage::Canonical(MessageBlock::User(user))
                if matches!(
                    &user.kind,
                    rustx::message::types::InboundKind::Context(
                        rustx::message::types::ContextKind::AgentStatus(_)
                    )
                )
        )
    }));
    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(
        snapshot.statuses,
        [] as [crate::observation::status::AgentStatusView; 0]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agent_status_is_composed_exactly_once_per_request() {
    let seam = crate::context::AgentStatusTestSeam::new();
    let status_engine =
        AgentStatusEngine::new(AgentStatusConfig::default(), Arc::new(FixedStatusClock))
            .with_test_seam(seam.clone());

    let call = scripted("call-a", "tool-alpha", "alpha", serde_json::json!({"n": 1}));
    let mut first = vec![FakeStep::Emit(ModelEvent::Started)];
    for event in tool_call_events(0, &call) {
        first.push(FakeStep::Emit(event));
    }
    first.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    let model = FakeModel::new(vec![first, one_turn_stop()]);
    let tool = FakeTool::new(
        common::tool_policies("alpha", "tool-alpha", ToolExecutionPolicy::ForegroundOnly),
        success_result("a"),
    );
    let mut tools = ToolRegistry::new();
    tool.register(&mut tools);

    let (model_handle, host) = host(
        "conv_c8f649d4-192e-7df1-ba51-e3f6c8475191",
        model,
        tools,
        status_engine,
        None,
    )
    .await;
    let (attachment, _) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach");
    let subscription = attachment
        .subscribe_events(rustx::runtime_client::RuntimeClientCursor::new(0))
        .expect("subscribe");
    attachment
        .handle_request_async(RuntimeClientRequest::SubmitInbound {
            id: rustx::runtime_client::RequestId::new(1),
            content: text("go"),
        })
        .await;
    let events = receive_until(&subscription, |event| {
        event
            .event
            .facts()
            .iter()
            .any(|fact| matches!(fact, RuntimeClientEvent::AttemptSettled { .. }))
    })
    .await;

    let captures = seam.capture_count(AgentStatusModuleId::Time);
    let evaluations = seam.evaluate_count(AgentStatusModuleId::Time);
    let requests = model_handle.requests();
    let mut with_status: Vec<(String, String)> = Vec::new();
    for request in &requests {
        let Some((id, text)) = request.messages.iter().find_map(|message| match message {
            rustx::model::ModelInputMessage::Canonical(MessageBlock::User(user))
                if matches!(
                    &user.kind,
                    rustx::message::types::InboundKind::Context(
                        rustx::message::types::ContextKind::AgentStatus(_)
                    )
                ) =>
            {
                user.content.first().and_then(|content| match content {
                    rustx::message::types::UserContentBlock::Text(text) => {
                        Some((user.id.to_string(), text.text.clone()))
                    }
                    _ => None,
                })
            }
            _ => None,
        }) else {
            continue;
        };
        if with_status.iter().all(|(known, _)| known != &id) {
            with_status.push((id, text));
        }
    }
    assert!(
        !with_status.is_empty(),
        "the model path received Agent Status at least once"
    );
    assert_eq!(
        captures,
        with_status.len(),
        "exactly one capture per model request that receives Agent Status"
    );
    assert_eq!(
        evaluations, captures,
        "each captured generation is evaluated once, never a second time"
    );

    let status_events: Vec<_> = events
        .iter()
        .flat_map(|event| event.event.facts())
        .filter_map(|event| match event {
            RuntimeClientEvent::AgentStatusComposed { status, .. } => Some(status),
            _ => None,
        })
        .collect();
    assert_eq!(
        status_events.len(),
        captures,
        "one Runtime Client status event per composition"
    );
    for (client, (_, model)) in status_events.iter().zip(with_status.iter()) {
        assert_eq!(
            client.rendered,
            model.as_str(),
            "the canonical rendered context fact and the client projection are the same composition"
        );
    }

    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(
        snapshot
            .statuses
            .last()
            .expect("status view")
            .rendered
            .clone(),
        with_status.last().expect("status").1.as_str()
    );
    assert_eq!(seam.capture_count(AgentStatusModuleId::Time), captures);
    assert_eq!(seam.evaluate_count(AgentStatusModuleId::Time), evaluations);
}

/// The capability projection exposes the active revision, deterministic
/// ordering, and origin metadata for native tools; MCP/Python/Skill
/// coverage lives in the companion capability test.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn capability_projection_carries_builtin_tools_and_revision() {
    let mut tools = ToolRegistry::new();
    tools
        .register(
            rustx::tools::types::ToolDefinition {
                output_schema: None,
                id: ToolId::new("tool-ls"),
                name: "ls".to_owned(),
                description: "list files".to_owned(),
                input_schema: serde_json::json!({"type": "object"}).into(),
                execution_policy: ToolExecutionPolicy::ForegroundOnly,
                replay_policy: ToolReplayPolicy::Never,
                origin: ToolOrigin::Builtin,
            },
            Arc::new(support::fake::FakeTool::new(
                rustx::tools::types::ToolDefinition {
                    output_schema: None,
                    id: ToolId::new("tool-ls"),
                    name: "ls".to_owned(),
                    description: "list files".to_owned(),
                    input_schema: serde_json::json!({"type": "object"}).into(),
                    execution_policy: ToolExecutionPolicy::ForegroundOnly,
                    replay_policy: ToolReplayPolicy::Never,
                    origin: ToolOrigin::Builtin,
                },
                success_result("listed"),
            )),
        )
        .expect("register");
    let model = FakeModel::new(Vec::new());
    let (_, host) = host(
        "conv_47c7c667-7657-7a48-aa3b-c9f889124fae",
        model,
        tools,
        status_engine(),
        None,
    )
    .await;
    let (attachment, _) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach");
    let response = attachment.handle_request(RuntimeClientRequest::CapabilityGet {
        id: rustx::runtime_client::RequestId::new(1),
    });
    let capabilities: rustx::observation::capability_source::CapabilityView =
        super::super::common::native_domain_single(
            response.result.expect("successful native domain read"),
        );
    assert_eq!(capabilities.revision.get(), 1);
    assert_eq!(capabilities.tools.len(), 1);
    assert_eq!(capabilities.tools[0].id, ToolId::new("tool-ls"));
    assert_eq!(capabilities.tools[0].name, "ls");
    assert_eq!(capabilities.tools[0].origin, ToolOrigin::Builtin);
    assert_eq!(
        capabilities.skills,
        [] as [crate::observation::capability_source::RuntimeClientSkill; 0]
    );

    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(snapshot.capabilities.as_ref(), &capabilities);
}

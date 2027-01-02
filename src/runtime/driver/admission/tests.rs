use crate::runtime::driver::test_support::*;
use {
    rustx_events::types::RuntimeEvent,
    rustx_transcript::message::types::{InboundKind, MessageBlock, UserSource},
    rustx_transcript::tools::types::{
        ToolDefinition, ToolExecutionPolicy, ToolExecutionStatus, ToolReplayPolicy,
    },
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_follow_up_preparation_leaves_edited_input_pending() {
    use crate::context::{ContextAssembly, ContextAssemblyError, ContributorInputSnapshot};
    use crate::runtime::driver::{Gate, NativeAttemptOutcome};
    use rustx_session::{PendingInboundRef, PendingMutationOutcome, Session};

    let dir = tempfile::tempdir().unwrap();
    let id = "conv_e80836f4-9cfc-7703-834b-1d9831f9f8e5";
    let store = Arc::new(Session::in_memory(ConversationId::new(id)).unwrap());
    let (release_model, model_gate) = model_release();
    let mut busy = one_turn_script();
    busy.insert(1, FakeStep::ParkUntilReleased(model_gate));
    let (runtime, model) =
        headless_runtime_over_store_with(&dir, id, store.clone(), vec![busy], None).await;
    let preparation = Arc::new(Gate::default());
    let _release = preparation.arm_scoped();
    let mut assembly = ContextAssembly::new();
    assembly
        .register_extension(
            "test.follow-up",
            None,
            Arc::new({
                let preparation = preparation.clone();
                move |input: &ContributorInputSnapshot| {
                    if input.claimed_inbound.iter().any(|message| {
                        matches!(message, MessageBlock::User(user) if user.content == text_content("edit-me"))
                    }) {
                        tokio::task::block_in_place(|| preparation.enter());
                        return Err(ContextAssemblyError::ContributorFailed("fixture failure".into()));
                    }
                    Ok(Vec::new())
                }
            }),
        )
        .unwrap();
    {
        let mut state = runtime.inner.lock_state();
        let resources = &state.config.resources;
        state.config.resources = Arc::new(crate::runtime::RuntimeResourceSnapshot::new(
            resources.revision(),
            Vec::new(),
            None,
            assembly,
            Arc::clone(resources.capability()),
        ));
    }
    runtime.activate();
    runtime
        .submit_inbound(text_content("initial"))
        .await
        .unwrap();
    within_liveness_guard("initial provider request", async {
        model.parked().wait_for(|parked| *parked).await.unwrap();
    })
    .await;
    let queue = |text| PendingInboundRef {
        sequence: runtime
            .queue_inbound(
                text_content(text),
                rustx_session::inbox::input_correlation(text).unwrap(),
            )
            .unwrap()
            .inbound_sequence,
        revision: 0,
    };
    let edit = queue("edit-me");
    let remove = queue("remove-me");
    release_model.send_replace(true);
    within_liveness_guard("follow-up preparation", preparation.wait_entered_async()).await;
    let mailbox = runtime.tool_runtime().mailbox();
    assert!(matches!(
        mailbox
            .edit_pending(&edit, "edited follow-up", None)
            .unwrap(),
        PendingMutationOutcome::Applied { .. }
    ));
    assert!(matches!(
        mailbox.remove_pending(&remove).unwrap(),
        PendingMutationOutcome::Applied { .. }
    ));
    preparation.release();

    let failed = within_liveness_guard("failed follow-up", runtime.attempt_settlement(1)).await;
    assert!(matches!(
        failed.outcome,
        NativeAttemptOutcome::RuntimeFailed
    ));
    assert_eq!(model.requests().len(), 1);
    assert!(store.dispatch_state(None).unwrap().admission.stopped);
    let pending = store.load_pending().unwrap();
    assert_eq!(pending.len(), 1, "edited input must stay pending");
    assert_eq!(pending[0].sequence, edit.sequence);
    assert_eq!(pending[0].message.content, text_content("edited follow-up"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_follow_up_can_trigger_blocking_compaction() {
    use crate::runtime::driver::NativeAttemptOutcome;
    use crate::scripted_suites::support::model::{
        FixtureModel, ScriptedAdapterFactory, fixture_session_model,
    };
    use rustx_declarations::model::protocol::ModelProtocol;

    let dir = tempfile::tempdir().unwrap();
    let (release, gate) = model_release();
    let mut busy = one_turn_script();
    busy.insert(1, FakeStep::ParkUntilReleased(gate));
    let (runtime, model) = headless_runtime_with_options(
        &dir,
        vec![
            busy,
            summary_turn_script("previous context"),
            summary_turn_script("previous context"),
            summary_turn_script("previous context"),
            one_turn_script(),
        ],
        None,
        None,
        HeadlessRuntimeOptions::default(),
    )
    .await;
    let adapter: Arc<dyn ModelAdapter> = model.clone();
    let binding = |window| {
        fixture_session_model(
            &[
                FixtureModel::text("scripted/scripted", ModelProtocol::OpenAiChatCompletions)
                    .with_context_window(window)
                    .with_max_output_tokens(512),
            ],
            "scripted/scripted",
            &ScriptedAdapterFactory::new(adapter.clone()),
        )
    };
    runtime.inner.lock_state().config.model = binding(16_384);
    runtime.activate();
    runtime
        .submit_inbound(text_content(&"old ".repeat(3_000)))
        .await
        .unwrap();
    within_liveness_guard("busy request", async {
        tokio::select! {
            parked = async { model.parked().wait_for(|parked| *parked).await.unwrap(); } => parked,
            settled = runtime.attempt_settlement(0) => panic!("initial attempt settled before provider start: {settled:?}"),
        }
    })
    .await;
    runtime.inner.lock_state().config.model = binding(4_096);
    let fresh = "new ".repeat(1_000);
    let accepted = runtime
        .queue_inbound(
            text_content(&fresh),
            rustx_session::inbox::input_correlation("follow-up").unwrap(),
        )
        .unwrap();
    release.send_replace(true);
    let settled = within_liveness_guard("compacted follow-up", runtime.attempt_settlement(1)).await;
    let store = runtime.inner.store.as_ref();
    let events = store.read_events(None, 128).unwrap().events;
    let compaction: Vec<_> = events
        .iter()
        .filter_map(|envelope| match &envelope.event {
            event @ (RuntimeEvent::CompactionStarted { .. }
            | RuntimeEvent::CompactionFailed { .. }
            | RuntimeEvent::CompactionCompleted { .. }) => Some(event),
            _ => None,
        })
        .collect();
    assert!(
        matches!(settled.outcome, NativeAttemptOutcome::Completed),
        "{compaction:?}"
    );
    assert!(
        compaction
            .iter()
            .any(|event| matches!(event, RuntimeEvent::CompactionCompleted { .. })),
        "{compaction:?}"
    );
    let requests = model.requests();
    assert!(requests.len() >= 3);
    assert!(
        requests
            .last()
            .unwrap()
            .messages
            .iter()
            .any(|message| message.canonical_id() == Some(&accepted.message_id))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn headless_full_turn_without_any_session_view() {
    let fixture = headless_fixture().await;

    let admission = fixture
        .runtime
        .submit_inbound(text_content("hello"))
        .await
        .expect("accepted");
    assert_eq!(
        admission.message_id.as_str(),
        "conv_d9e0ddde-2c51-755b-8a4e-1932c402870e-inbound-1"
    );
    assert_eq!(admission.inbound_sequence.get(), 1);

    let terminal = await_observation(
        fixture
            .pending
            .as_ref()
            .expect("the bridged fixture carries its queue"),
        |observation| {
            matches!(
                observation,
                ConversationObservation::Event { event, .. } if is_terminal_event(event)
            )
        },
    )
    .await;
    assert_eq!(
        count_terminal(&terminal),
        1,
        "exactly one terminal settlement event"
    );

    let ledger = await_settled_ledger(&fixture.runtime, 0).await;
    let roles: Vec<&str> = ledger
        .iter()
        .map(|message| match message {
            MessageBlock::User(_) => "user",
            MessageBlock::Assistant(_) => "assistant",
            MessageBlock::Tool(_) => "tool",
        })
        .collect();
    assert_eq!(
        roles,
        vec!["user", "user", "user", "assistant"],
        "inbound + Agent Status + permission reminder + assistant reply"
    );
    let requests = fixture.model.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].messages.iter().any(|message| {
        matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(user)) if user.id == admission.message_id)
    }));
    assert!(!fixture.runtime.has_current_attempt());
    assert_eq!(
        request_snapshots(&fixture.runtime.request_history()).len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn runtime_uses_one_durable_binding_without_snapshot_enumeration() {
    let dir = tempfile::tempdir().expect("temp dir");
    let conversation_id = ConversationId::new("conv_e80836f4-9cfc-7703-834b-1d9831f9f8e5");
    let store_a =
        Arc::new(rustx_session::Session::in_memory(conversation_id.clone()).expect("store A"));
    let store_b = Arc::new(rustx_session::Session::in_memory(conversation_id).expect("store B"));
    let (runtime, model) = headless_runtime_over_store(
        &dir,
        "conv_e80836f4-9cfc-7703-834b-1d9831f9f8e5",
        store_a.clone(),
    )
    .await;
    runtime.activate();

    let accepted = runtime
        .submit_inbound(text_content("one durable authority"))
        .await
        .expect("accepted");
    let ledger = await_settled_ledger(&runtime, 0).await;

    assert!(ledger.iter().any(|message| {
        matches!(message, MessageBlock::User(user) if user.id == accepted.message_id)
    }));
    assert_eq!(model.requests().len(), 1, "one normal admitted turn");
    assert_eq!(store_a.request_snapshot_page_reads(), 0);
    assert!(
        store_b
            .load_canonical()
            .expect("store B canonical")
            .is_empty(),
        "an independent same-id store never becomes a hidden second authority"
    );
    assert!(
        store_b
            .read_events(None, 32)
            .expect("store B events")
            .events
            .is_empty(),
        "the Event Journal also remains on the bound store"
    );
}

/// The headless real tool cycle (Issue #61): a conversation runtime
/// with **zero** observation bridge and zero session view
/// attachments executes a real tool turn end to end:
///
/// ```text
/// inbound -> AgentExecution -> provider ToolCall
///   -> real ConversationToolRuntime execution
///   -> canonical ToolResult commit
///   -> same attempt's next model step (observing the ToolResult)
///   -> final assistant result -> terminal settlement
///   -> SessionDriver regains the authoritative WorkingSet
/// ```
///
/// The production `AgentExecution` / Context Assembly / `ToolRuntime` /
/// `CapabilityCoordinator` path is used unchanged; the test observes
/// only the runtime-owned observation stream and authoritative state.
#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn headless_tool_cycle_with_zero_attachments() {
    use crate::runtime::identity::{ToolCallId, ToolId};
    use crate::scripted_suites::support::fake::{FakeTool, success_result};
    use crate::tools::executor::ToolRegistry;
    use rustx_model::event::ModelEvent;
    use rustx_transcript::message::types::ContentBlockIndex;
    use rustx_transcript::model::finish::ModelFinishReason;
    use rustx_transcript::tools::types::{ToolDefinition, ToolExecutionPolicy, ToolReplayPolicy};

    let definition = ToolDefinition {
        output_schema: None,
        id: ToolId::new("tool-echo"),
        name: "echo".to_owned(),
        description: "echoes the call arguments".to_owned(),
        input_schema:
            serde_json::json!({"type": "object", "properties": {"text": {"type": "string"}}}).into(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: crate::scripted_suites::common::fixture_origin("echo"),
    };
    let tool = FakeTool::new(definition.clone(), success_result("echoed"));
    let calls = tool.calls();
    let mut registry = ToolRegistry::new();
    tool.register(&mut registry);

    let dir = tempfile::tempdir().expect("temp dir");
    let call_id = "call-echo";
    let scripts = vec![
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::ToolCallStarted {
                block_index: ContentBlockIndex::new(0),
                call: rustx_transcript::tools::types::ToolCallStart {
                    id: ToolCallId::new(call_id),
                    tool_id: definition.id.clone(),
                    name: definition.name.clone(),
                },
            }),
            FakeStep::Emit(ModelEvent::ToolCallArgumentsDelta {
                block_index: ContentBlockIndex::new(0),
                call_id: ToolCallId::new(call_id),
                arguments_delta: "{\"text\":\"hi\"}".to_owned(),
            }),
            FakeStep::Emit(ModelEvent::ToolCallCompleted {
                block_index: ContentBlockIndex::new(0),
                call: rustx_transcript::tools::types::ToolCall {
                    id: ToolCallId::new(call_id),
                    tool_id: definition.id.clone(),
                    name: definition.name.clone(),
                    arguments: serde_json::json!({"text": "hi"}),
                    arguments_error: None,
                },
            }),
            FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::ToolCalls,
                usage: None,
            }),
        ],
        vec![
            FakeStep::Emit(ModelEvent::Started),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(0),
                text: "tool worked".to_owned(),
            }),
            FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ],
    ];
    let (runtime, model) = headless_runtime(&dir, scripts, Some(registry), None).await;
    runtime.activate();

    let admission = runtime
        .submit_inbound(text_content("use echo"))
        .await
        .expect("accepted");

    // Deterministic settlement handoff: the settlement signal fires
    // once when the authoritative WorkingSet returns to the
    // runtime.
    runtime.attempt_settlement(0).await;
    let ledger = runtime.coordinator_ledger().expect("settled");

    let invocations = calls.borrow().clone();
    assert_eq!(invocations.len(), 1, "exactly one real tool execution");
    assert_eq!(invocations[0].tool_name, "echo");
    assert_eq!(invocations[0].arguments, serde_json::json!({"text": "hi"}));

    let roles: Vec<&str> = ledger
        .iter()
        .map(|message| match message {
            MessageBlock::User(_) => "user",
            MessageBlock::Assistant(_) => "assistant",
            MessageBlock::Tool(_) => "tool",
        })
        .collect();
    assert_eq!(
        roles,
        vec!["user", "user", "user", "assistant", "tool", "assistant"],
        "inbound + status + tool call + canonical tool result + final reply"
    );
    let tool_message = ledger
        .iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) => Some(tool),
            _ => None,
        })
        .expect("a ToolMessage was committed");
    assert_eq!(tool_message.tool_call_id.as_str(), call_id);
    assert_eq!(tool_message.tool_id.as_str(), "tool-echo");

    let requests = model.requests();
    assert_eq!(requests.len(), 2, "two primary provider requests");
    assert!(requests[0].messages.iter().any(|message| {
        matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::User(user)) if user.id == admission.message_id)
    }));
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|message| matches!(message, rustx_model::input::ModelInputMessage::Canonical(MessageBlock::Tool(tool)) if tool.tool_call_id.as_str() == call_id)),
        "the second provider request observes the canonical ToolResult"
    );

    assert!(!runtime.has_current_attempt());
    let history = runtime.request_history();
    let snapshots = request_snapshots(&history);
    assert_eq!(snapshots.len(), 2, "both requests retained");
    assert_eq!(
        snapshots[0].runtime_resource_revision, snapshots[1].runtime_resource_revision,
        "tool continuation retains the attempt-admitted resource generation"
    );
    assert_eq!(
        snapshots[0].capability_revision, snapshots[1].capability_revision,
        "tool continuation retains the attempt capability revision"
    );
    assert_eq!(snapshots[0].tool_definitions, snapshots[1].tool_definitions);
    assert_eq!(
        snapshots[0].effective_system_prompt,
        snapshots[1].effective_system_prompt
    );
    for (index, snapshot) in snapshots.iter().enumerate() {
        assert!(
            !snapshot
                .effective_system_prompt
                .contains("Execution permission mode:")
        );
        assert_eq!(
            snapshot.contributions.iter().any(|entry| entry.producer
                == crate::runtime::identity::ContextContributorIdentity::Native(
                    crate::runtime::identity::NativeContextContributor::PermissionReminder
                )),
            index == 0
        );
    }
    assert!(runtime.coordinator_ledger().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_steering_establishes_the_first_task_only_on_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let (release, gate) = model_release();
    let mut parked = one_turn_script();
    parked.insert(1, FakeStep::ParkUntilReleased(gate));
    let (runtime, model) =
        headless_runtime(&dir, vec![parked, one_turn_script()], None, None).await;
    runtime.activate();
    runtime
        .submit_sourced_inbound(UserSource::Runtime, text_content("Copied Board post"))
        .unwrap();
    within_liveness_guard("notice request", async {
        model.parked().wait_for(|parked| *parked).await.unwrap();
    })
    .await;
    let first = runtime
        .accept_fleet("fleet:team:run:first:member", "First task")
        .unwrap();
    runtime
        .accept_fleet("fleet:team:run:next:member", "Later task")
        .unwrap();
    release.send_replace(true);
    within_liveness_guard("Fleet steering", runtime.attempt_settlement(0)).await;
    let snapshots = request_snapshots(&runtime.request_history());
    assert_eq!(snapshots.len(), 2);
    assert!(snapshots[0].permission_task_message.is_none());
    assert_eq!(
        snapshots[1].permission_task_message.as_ref(),
        Some(&first.message_id)
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_idle_and_busy_retries_do_not_republish_or_start_another_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let (release, gate) = model_release();
    let mut parked = one_turn_script();
    parked.insert(1, FakeStep::ParkUntilReleased(gate));
    let (runtime, model) =
        headless_runtime(&dir, vec![parked, one_turn_script()], None, None).await;
    runtime.activate();
    let idle = "fleet:team:run:first:member";
    let busy = "fleet:team:run:second:member";
    assert!(
        runtime
            .submit_sourced_inbound(UserSource::Fleet, text_content("first"))
            .is_err()
    );
    let first = runtime.accept_fleet(idle, "first").unwrap();
    within_liveness_guard("Fleet request", async {
        model.parked().wait_for(|parked| *parked).await.unwrap();
    })
    .await;
    let second = runtime.accept_fleet(busy, "second").unwrap();
    assert_ne!(first.message_id, second.message_id);
    let mut changes = runtime.inner.mailbox.subscribe_pending();
    for (key, text, receipt) in [(idle, "first", &first), (busy, "second", &second)] {
        assert_eq!(
            runtime.lookup_fleet(key, text).unwrap().as_ref(),
            Some(receipt)
        );
        assert_eq!(&runtime.accept_fleet(key, text).unwrap(), receipt);
        assert!(runtime.accept_fleet(key, "changed").is_err());
        assert!(!changes.has_changed().unwrap());
    }
    release.send_replace(true);
    within_liveness_guard("Fleet steering", runtime.attempt_settlement(0)).await;
    changes.borrow_and_update();
    assert_eq!(runtime.accept_fleet(busy, "second").unwrap(), second);
    assert!(!changes.has_changed().unwrap());
    assert_eq!(model.requests().len(), 2);
    for snapshot in request_snapshots(&runtime.request_history()) {
        assert_eq!(
            snapshot.permission_task_message.as_ref(),
            Some(&first.message_id)
        );
    }
    let events = runtime.inner.store.read_events(None, 64).unwrap().events;
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.event, RuntimeEvent::AttemptStarted { .. }))
            .count(),
        1
    );
    let ledger = runtime.coordinator_ledger().unwrap();
    for receipt in [first, second] {
        assert_eq!(ledger.iter().filter(|block| matches!(block, MessageBlock::User(user) if user.id == receipt.message_id && user.source == UserSource::Fleet)).count(), 1);
    }
}

/// The idle async wakeup: an idle conversation runtime with a purely
/// asynchronous inbound enqueue admits exactly one attempt without any
/// client command.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_async_inbound_wakes_the_runtime_without_a_client_request() {
    let fixture = headless_fixture().await;

    fixture
        .runtime
        .tool_runtime()
        .mailbox()
        .enqueue(runtime_inbound_message(
            "conv_2d631b33-df46-75b2-8fc6-0b2b4f2a77d4",
        ))
        .expect("enqueue");

    fixture.runtime.attempt_settlement(0).await;
    assert_eq!(
        fixture.model.requests().len(),
        1,
        "exactly one attempt was admitted"
    );
    let ledger = fixture.runtime.coordinator_ledger().expect("settled");
    assert!(
        ledger.iter().any(|message| matches!(
            message,
            MessageBlock::User(user) if user.id.as_str() == "conv_2d631b33-df46-75b2-8fc6-0b2b4f2a77d4"
        )),
        "the asynchronous inbound was consumed exactly once"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn async_wake_vs_client_submit_admits_exactly_one_attempt() {
    let gate = Arc::new(crate::runtime::driver::Gate::default());
    let fixture = headless_fixture_with(Some(CoordinatorProbe {
        admission_gate: Some(gate.clone()),
        settlement_gate: None,
        before_restore_gate: None,
        activation_gate: None,
        manual_compaction_settlement_gate: None,
        submit_gate: None,
        submit_arrival: None,
        shutdown_arrival: Some(Arc::new(tokio::sync::Notify::new())),
        mcp_failure_drain_gate: None,
        drain_linearization: None,
        start_boundary_pause: None,
        model_arbitration_pause: None,
        tool_start_pause: None,
        drain_supervision: None,
        attempt_exit_gate: None,
        parent_guidance_seal_gate: None,
        background_failure_gate: None,
        subagent_failure_published_gate: None,
        ..CoordinatorProbe::default()
    }))
    .await;
    gate.arm();

    fixture
        .runtime
        .tool_runtime()
        .mailbox()
        .enqueue(runtime_inbound_message(
            "conv_2d631b33-df46-75b2-8fc6-0b2b4f2a77d4",
        ))
        .expect("async enqueue");
    gate.wait_entered();

    fixture
        .runtime
        .submit_inbound(text_content("client"))
        .await
        .expect("client submit accepted");

    gate.release();
    let mut terminal_seen = false;
    let mut adoption_seen = false;
    let observations = await_observation(
        fixture
            .pending
            .as_ref()
            .expect("the bridged fixture carries its queue"),
        |observation| {
            terminal_seen |= matches!(
                observation,
                ConversationObservation::Event { event, .. } if is_terminal_event(event)
            );
            adoption_seen |= matches!(
                observation,
                ConversationObservation::PendingReceipt(receipt)
                    if receipt.adopted_through.is_some()
            );
            terminal_seen && adoption_seen
        },
    )
    .await;

    assert_eq!(
        fixture.model.requests().len(),
        1,
        "at most one active attempt"
    );
    let ledger = await_settled_ledger(&fixture.runtime, 0).await;
    let inbound: Vec<&str> = ledger
        .iter()
        .filter_map(|message| match message {
            MessageBlock::User(user) => Some(user.id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(inbound[0], "conv_2d631b33-df46-75b2-8fc6-0b2b4f2a77d4");
    assert!(inbound.contains(&"conv_d9e0ddde-2c51-755b-8a4e-1932c402870e-inbound-2"));
    let drained: Vec<_> = observations
        .iter()
        .filter_map(|observation| match observation {
            ConversationObservation::PendingReceipt(receipt)
                if receipt.adopted_through.is_some() =>
            {
                Some(receipt)
            }
            _ => None,
        })
        .collect();
    assert_eq!(drained.len(), 1, "one finite inbound batch");
    assert_eq!(
        drained[0].adopted_count,
        Some(2),
        "both messages in one native adoption"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovered_durable_pending_drives_admission_without_a_client_request() {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let artifacts = dir.path().join("artifacts");

    {
        let _tool_runtime = crate::tools::runtime::ConversationToolRuntime::from_config(
            ConversationId::new("conv_d9e0ddde-2c51-755b-8a4e-1932c402870e"),
            crate::tools::runtime::ToolRuntimeConfig::new(&workspace, &artifacts).with_extensions(
                crate::extensions::NativeAgentExtensions::with_agent_status(
                    crate::context::AgentStatusConfig::default(),
                ),
            ),
        )
        .expect("tool runtime");
        let store = rustx_session::Session::open(
            ConversationId::new("conv_d9e0ddde-2c51-755b-8a4e-1932c402870e"),
            &artifacts.join("conversation.sqlite"),
        )
        .map(Arc::new)
        .expect("durable store");
        store
            .accept_inbound(rustx_session::InboundDraft {
                message_id: None,
                source: UserSource::Human,
                kind: InboundKind::Message,
                content: text_content("recovered"),
                timestamp: chrono::DateTime::parse_from_rfc3339("2026-08-07T12:00:00Z")
                    .expect("parse")
                    .with_timezone(&chrono::Utc),
                correlation: None,
            })
            .expect("durable acceptance");
    }

    let (runtime, model) = headless_runtime(&dir, vec![one_turn_script()], None, None).await;
    runtime.activate();
    let ledger = await_settled_ledger(&runtime, 0).await;
    let inbound: Vec<&str> = ledger
        .iter()
        .filter_map(|message| match message {
            MessageBlock::User(user) if user.kind == InboundKind::Message => Some(user.id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        inbound,
        vec!["conv_d9e0ddde-2c51-755b-8a4e-1932c402870e-inbound-1"],
        "the recovered pending item is adopted exactly once"
    );
    assert_eq!(model.requests().len(), 1, "one admitted attempt");
    assert!(
        runtime
            .tool_runtime()
            .mailbox()
            .select_pending_batch()
            .expect("select")
            .is_none(),
        "no pending record remains after recovery adoption"
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_compaction_keeps_attempt_pinned_resources_after_external_edits() {
    use rustx_model::error::{ModelError, ModelErrorKind};
    use rustx_model::event::ModelEvent;

    fn tool_registry(id: &str, name: &str, description: &str) -> ToolRegistry {
        let definition = ToolDefinition {
            output_schema: None,
            id: ToolId::new(id),
            name: name.to_owned(),
            description: description.to_owned(),
            input_schema: serde_json::json!({"type": "object", "properties": {}}).into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin: crate::scripted_suites::common::fixture_origin(name),
        };
        let tool = FakeTool::new(definition, success_result("unused"));
        let mut registry = ToolRegistry::new();
        tool.register(&mut registry);
        with_native_read(registry)
    }

    let dir = tempfile::tempdir().expect("temp dir");
    let workspace = dir.path().join("workspace");
    let project_path = workspace.join("AGENTS.md");
    let skill = workspace.join(".agents/skills/pinned-skill");
    let skill_markdown = skill.join("SKILL.md");
    std::fs::create_dir_all(&skill).expect("Skill package");
    std::fs::write(&project_path, "project authority generation A").expect("project generation A");
    std::fs::write(
        &skill_markdown,
        "---\nname: pinned-skill\ndescription: Skill generation A.\n---\n\nBody A.\n",
    )
    .expect("Skill generation A");

    let (release, release_rx) = model_release();
    let overflow_script = vec![
        FakeStep::ParkUntilReleased(release_rx),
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
    ];
    let (runtime, model) = headless_runtime_with_options(
        &dir,
        vec![overflow_script, summary_turn_script("s"), one_turn_script()],
        Some(tool_registry(
            "tool-generation-a",
            "tool_generation_a",
            "Tool generation A",
        )),
        None,
        HeadlessRuntimeOptions {
            skill_discovery: crate::skills::SkillDiscoveryConfig::workspace_root(
                skill.parent().unwrap(),
            ),
            initial_messages: vec![seed_user(
                "old",
                &"old history and retained facts for the overflow compaction; ".repeat(32),
            )],
            project_context_files: vec![project_file(
                &project_path,
                "project authority generation A",
            )],
            ..HeadlessRuntimeOptions::default()
        },
    )
    .await;
    runtime.activate();
    runtime
        .submit_inbound(text_content("fresh request"))
        .await
        .expect("fresh request");
    let mut parked = model.parked();
    parked
        .wait_for(|is_parked| *is_parked)
        .await
        .expect("the first provider request is parked");

    std::fs::write(&project_path, "project authority generation B")
        .expect("edit project authority");
    std::fs::write(
        &skill_markdown,
        "---\nname: pinned-skill\ndescription: Skill generation B.\n---\n\nBody B.\n",
    )
    .expect("edit Skill metadata");
    release
        .send(true)
        .expect("release the first provider request");
    let _ = await_settled_ledger(&runtime, 0).await;

    let requests = model.requests();
    assert_eq!(requests.len(), 3, "overflow, isolated summary, and retry");
    assert!(
        requests[0]
            .effective_system_prompt
            .contains("project authority generation A")
    );
    assert!(
        requests[0]
            .effective_system_prompt
            .contains("Skill generation A.")
    );
    assert!(!requests[0].effective_system_prompt.contains("generation B"));
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "tool_generation_a")
    );
    assert!(
        requests[0]
            .tools
            .iter()
            .all(|tool| tool.name != "tool_generation_b")
    );

    assert_eq!(
        requests[1].tools,
        [] as [rustx_transcript::tools::types::ModelToolDefinition; 0]
    );
    let summary_schema = requests[1]
        .response_schema
        .as_ref()
        .expect("isolated Summary has its own output schema");
    assert_eq!(
        summary_schema.strategy,
        rustx_model::structured::StructuredOutputStrategy::Prompt
    );
    assert_eq!(
        requests[1].effective_system_prompt,
        summary_schema.schema.prompt_instruction(),
        "the isolated Summary contains only its runtime-owned output contract"
    );
    assert!(requests[1].continuation.is_none());

    assert_eq!(
        requests[2].effective_system_prompt, requests[0].effective_system_prompt,
        "the retry keeps the admitted System bytes"
    );
    assert_eq!(
        requests[2].tools, requests[0].tools,
        "the retry keeps the admitted Tool definitions"
    );
    assert!(
        requests[2]
            .effective_system_prompt
            .contains("project authority generation A")
    );
    assert!(
        requests[2]
            .effective_system_prompt
            .contains("Skill generation A.")
    );
    assert!(!requests[2].effective_system_prompt.contains("generation B"));
    assert!(
        requests[2]
            .tools
            .iter()
            .all(|tool| tool.name != "tool_generation_b")
    );
}

/// Issue #204 (case L, runtime level): the policy frozen at runtime
/// construction is the exact policy the admitted execution runs under.
/// The runtime is composed with a 10s hard deadline on the manual
/// monotonic clock; when the clock crosses that deadline, the loop fires
/// cancellation intent for exactly this execution and the
/// executor-proven `Cancelled` settles as the canonical `TimedOut` —
/// both facts journaled through the real attempt-admission path.
///
/// Happens-before: the executor publishes `started` only after its
/// executor-start frontier — at which point the frozen liveness window
/// is already running — and only then is the clock advanced, so the
/// deadline winner is provably the construction-time hard deadline and
/// no wall clock is involved. The settlement waiter is registered
/// before the advance, so the winner cannot settle unobserved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admitted_attempt_executes_under_the_frozen_tool_deadline_policy() {
    let (tool, mut started, _observed) = CauseProbeTool::new();
    let (registry, script) = cause_probe_registry_and_script(Arc::new(tool));
    let dir = tempfile::tempdir().expect("temp dir");
    let conversation_id = ConversationId::new("conv_35fc42a3-4f04-7145-8c5b-1a37fc603ef5");
    let (runtime, clock) =
        started_foreground_deadline_fixture(&dir, conversation_id, registry, script, &mut started)
            .await;

    let settled = runtime.settlement_signal().notified();
    tokio::pin!(settled);
    settled.as_mut().enable();
    clock.advance(10_000);
    within_liveness_guard("the admitted attempt to settle", settled).await;
    within_liveness_guard("runtime shutdown", runtime.shutdown())
        .await
        .expect("drain reaches quiescence");

    let events = runtime
        .tool_runtime()
        .durable_store()
        .read_events(None, 256)
        .expect("events")
        .events;
    assert!(
        events.iter().any(|envelope| matches!(
            &envelope.event,
            RuntimeEvent::ToolExecutionDeadlineFired {
                kind: rustx_transcript::tools::deadline::ToolDeadlineKind::Hard,
                ..
            }
        )),
        "the frozen construction-time hard deadline fired for the admitted execution"
    );
    assert!(
        events.iter().any(|envelope| matches!(
            &envelope.event,
            RuntimeEvent::ToolExecutionCancellationRequested {
                cause: rustx_transcript::tools::deadline::ToolCancellationCause::Deadline(
                    rustx_transcript::tools::deadline::ToolDeadlineKind::Hard
                ),
                ..
            }
        )),
        "the deadline winner's physical cancellation request is journaled"
    );
    assert!(
        events.iter().any(|envelope| matches!(
            &envelope.event,
            RuntimeEvent::ToolExecutionSettlementObserved {
                certainty: rustx_transcript::tools::deadline::ToolSettlementCertainty::Confirmed,
                ..
            }
        )),
        "the executor's proven settlement is journaled"
    );
    let completed = events
        .iter()
        .filter_map(|envelope| match &envelope.event {
            RuntimeEvent::ToolExecutionCompleted {
                tool_call_id,
                result,
                ..
            } if tool_call_id == &ToolCallId::new("call-cause-probe") => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(completed.len(), 1, "exactly one canonical tool result");
    assert!(
        matches!(completed[0].status, ToolExecutionStatus::TimedOut),
        "executor-proven cancellation after the deadline is the proven timeout: {:?}",
        completed[0].status
    );
}

#[tokio::test(flavor = "current_thread")]
async fn refused_inbound_is_rejected_before_attempt_readiness_work() {
    let dir = tempfile::tempdir().expect("temp dir");
    let conversation = ConversationId::new("conv_9b02a441-f4a1-7a3e-9000-000000000005");
    let store = Arc::new(rustx_session::Session::in_memory(conversation.clone()).unwrap());
    let (runtime, _) =
        headless_runtime_over_store(&dir, conversation.as_str(), store.clone()).await;
    {
        let mut state = runtime.inner.lock_state();
        state.child = Some(crate::runtime::driver::ChildControlState::default());
        state.child_mut().parent_guidance_sealed = true;
    }
    assert!(runtime.inner.lifecycle.activate());
    store
        .lock()
        .unwrap()
        .execute_batch("DROP TABLE entries")
        .unwrap();

    let result = runtime.submit_or_queue(
        rustx_transcript::message::types::UserSource::Agent {
            agent_id: AgentId::new("parent"),
        },
        text_content("late guidance"),
        super::SemanticInboundClass::ParentGuidance,
        None,
    );
    assert!(matches!(
        result,
        Err(super::InboundAdmissionError::GuidanceSealed)
    ));
    assert_eq!(runtime.inner.durability_failure_diagnostic(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mailbox_stop_keeps_followups_and_required_result_until_direct_resume() {
    let dir = tempfile::tempdir().unwrap();
    let (_release, gate) = model_release();
    let mut busy = one_turn_script();
    busy.insert(1, FakeStep::ParkUntilReleased(gate));
    let (runtime, model) = headless_runtime(
        &dir,
        vec![
            busy,
            one_turn_script(),
            one_turn_script(),
            one_turn_script(),
            one_turn_script(),
        ],
        None,
        None,
    )
    .await;
    runtime.activate();
    runtime.submit_inbound(text_content("busy")).await.unwrap();
    within_liveness_guard("busy request", async {
        model.parked().wait_for(|parked| *parked).await.unwrap();
    })
    .await;

    let mailbox = runtime.tool_runtime().mailbox();
    let first = runtime
        .queue_inbound(
            text_content("first"),
            rustx_session::inbox::input_correlation("first").unwrap(),
        )
        .unwrap();
    let mut result = runtime_inbound_message("required");
    result.kind = InboundKind::RequiredResult;
    mailbox.enqueue(result.clone()).unwrap();
    let second = runtime
        .queue_inbound(
            text_content("second"),
            rustx_session::inbox::input_correlation("second").unwrap(),
        )
        .unwrap();
    runtime.cancel_active_attempt().unwrap();
    within_liveness_guard("stop settlement", runtime.attempt_settlement(0)).await;
    let mut passive = runtime_inbound_message("passive");
    passive.kind = InboundKind::Inject;
    mailbox.enqueue(passive.clone()).unwrap();
    runtime.inner.dispatch_next();
    assert!(runtime.inner.store.admission_stopped().unwrap());
    assert!(!runtime.has_current_attempt());
    assert_eq!(
        mailbox.select_pending_batch().unwrap().unwrap().items.len(),
        4
    );

    let direct = runtime
        .submit_inbound(text_content("resume"))
        .await
        .unwrap();
    within_liveness_guard("all independent followups", runtime.attempt_settlement(4)).await;
    let requests = model.requests();
    assert_eq!(requests.len(), 5);
    for (id, start) in [
        (&passive.id, 1),
        (&direct.message_id, 1),
        (&first.message_id, 2),
        (&second.message_id, 3),
        (&result.id, 4),
    ] {
        for (index, request) in requests.iter().enumerate() {
            assert_eq!(
                request
                    .messages
                    .iter()
                    .filter(|message| message.canonical_id() == Some(id))
                    .count(),
                usize::from(index >= start),
                "{id} at request {index}"
            );
        }
    }
    assert!(!mailbox.has_pending().unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mailbox_passive_waits_and_required_result_joins_steered_request_once() {
    let dir = tempfile::tempdir().unwrap();
    let (release, gate) = model_release();
    let mut busy = one_turn_script();
    busy.insert(1, FakeStep::ParkUntilReleased(gate));
    let (runtime, model) = headless_runtime(&dir, vec![busy, one_turn_script()], None, None).await;
    runtime.activate();
    let mailbox = runtime.tool_runtime().mailbox();
    let mut passive = runtime_inbound_message("passive");
    passive.kind = InboundKind::Inject;
    mailbox.enqueue(passive.clone()).unwrap();
    runtime.inner.dispatch_next();
    assert!(!runtime.has_current_attempt());
    runtime.submit_inbound(text_content("start")).await.unwrap();
    within_liveness_guard("busy request", async {
        model.parked().wait_for(|parked| *parked).await.unwrap();
    })
    .await;
    let mut result = runtime_inbound_message("required");
    result.kind = InboundKind::RequiredResult;
    mailbox.enqueue(result.clone()).unwrap();
    let steer = runtime.submit_inbound(text_content("steer")).await.unwrap();
    release.send_replace(true);
    within_liveness_guard("inline delivery", runtime.attempt_settlement(0)).await;
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0]
            .messages
            .iter()
            .any(|message| message.canonical_id() == Some(&passive.id))
    );
    let ids: Vec<_> = requests[1]
        .messages
        .iter()
        .filter_map(|message| message.canonical_id())
        .filter(|id| **id == result.id || **id == steer.message_id)
        .cloned()
        .collect();
    assert_eq!(ids, [result.id, steer.message_id]);
    assert!(!mailbox.has_pending().unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mailbox_promotion_during_preparation_uses_promotion_order() {
    use crate::agent::execution::test_sync::StartBoundaryPause;
    use rustx_session::{PendingInboundRef, PendingMutationOutcome, PendingSteerScope};
    let dir = tempfile::tempdir().unwrap();
    let (pause, control, _) = StartBoundaryPause::install(true, false);
    let mut control = control.unwrap();
    let (runtime, model) = headless_runtime(
        &dir,
        vec![one_turn_script()],
        None,
        Some(CoordinatorProbe {
            start_boundary_pause: Some(pause),
            ..CoordinatorProbe::default()
        }),
    )
    .await;
    runtime.activate();
    let queued = runtime
        .queue_inbound(
            text_content("queued"),
            rustx_session::inbox::input_correlation("queued").unwrap(),
        )
        .unwrap();
    within_liveness_guard("queued preparation", control.await_park(1)).await;
    let direct = runtime
        .submit_inbound(text_content("direct"))
        .await
        .unwrap();
    let expected = PendingInboundRef {
        sequence: queued.inbound_sequence,
        revision: 0,
    };
    let attempt = AttemptId::for_conversation(&runtime.inner.conversation_id, 0);
    assert!(matches!(
        runtime
            .steer_queued(&attempt, &PendingSteerScope::Row { expected })
            .unwrap(),
        PendingMutationOutcome::Applied { .. }
    ));
    drop(control);
    within_liveness_guard("promoted request", runtime.attempt_settlement(0)).await;
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let ids: Vec<_> = requests[0]
        .messages
        .iter()
        .filter_map(|message| message.canonical_id())
        .filter(|id| **id == queued.message_id || **id == direct.message_id)
        .cloned()
        .collect();
    assert_eq!(ids, [direct.message_id, queued.message_id]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mailbox_stop_before_inline_commit_preserves_the_result() {
    for kind in [InboundKind::RequiredResult, InboundKind::Actionable] {
        stop_before_inline_commit(kind).await;
    }
}

async fn stop_before_inline_commit(kind: InboundKind) {
    use crate::agent::execution::test_sync::StartBoundaryPause;
    let dir = tempfile::tempdir().unwrap();
    let (pause, control, _) = StartBoundaryPause::install(true, false);
    let mut control = control.unwrap();
    let (runtime, model) = headless_runtime(
        &dir,
        vec![one_turn_script()],
        None,
        Some(CoordinatorProbe {
            start_boundary_pause: Some(pause),
            ..CoordinatorProbe::default()
        }),
    )
    .await;
    runtime.activate();
    runtime.submit_inbound(text_content("start")).await.unwrap();
    within_liveness_guard("first preparation", control.await_park(1)).await;
    let mailbox = runtime.tool_runtime().mailbox();
    let mut result = runtime_inbound_message("required");
    result.kind = kind.clone();
    mailbox.enqueue(result.clone()).unwrap();
    if kind == InboundKind::RequiredResult {
        runtime.submit_inbound(text_content("steer")).await.unwrap();
    }
    control.release();
    within_liveness_guard("inline preparation", control.await_park(2)).await;
    runtime.cancel_active_attempt().unwrap();
    drop(control);
    within_liveness_guard("cancel before commit", runtime.attempt_settlement(0)).await;
    assert_eq!(model.requests().len(), 1);
    let batch = mailbox.select_pending_batch().unwrap().unwrap();
    let pending: Vec<_> = batch
        .items
        .iter()
        .filter(|item| item.message.id == result.id)
        .collect();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].message.kind, InboundKind::QueuedMessage);
    assert!(runtime.inner.store.admission_stopped().unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_inject_survives_stop_and_reopen_before_first_request_commit() {
    use crate::agent::execution::test_sync::StartBoundaryPause;
    let dir = tempfile::tempdir().unwrap();
    let (pause, control, _) = StartBoundaryPause::install(true, false);
    let mut control = control.unwrap();
    let (runtime, model) = headless_runtime(
        &dir,
        vec![],
        None,
        Some(CoordinatorProbe {
            start_boundary_pause: Some(pause),
            ..CoordinatorProbe::default()
        }),
    )
    .await;
    runtime.activate();
    let mut passive = runtime_inbound_message("idle-inject");
    passive.kind = InboundKind::Inject;
    runtime
        .tool_runtime()
        .mailbox()
        .enqueue(passive.clone())
        .unwrap();
    let direct = runtime.submit_inbound(text_content("start")).await.unwrap();
    within_liveness_guard("idle preparation", control.await_park(1)).await;
    let queued = runtime
        .queue_inbound(
            text_content("later"),
            rustx_session::inbox::input_correlation("later").unwrap(),
        )
        .unwrap();
    runtime.cancel_active_attempt().unwrap();
    drop(control);
    within_liveness_guard("stop before first request", runtime.attempt_settlement(0)).await;
    assert_eq!(model.requests().len(), 0);
    runtime.shutdown().await.unwrap();
    drop(runtime);

    let (runtime, model) =
        headless_runtime(&dir, vec![one_turn_script(), one_turn_script()], None, None).await;
    runtime.activate();
    let pending = runtime.inner.store.load_pending().unwrap();
    assert_eq!(
        pending
            .iter()
            .map(|row| &row.message_id)
            .collect::<Vec<_>>(),
        [&passive.id, &direct.message_id, &queued.message_id]
    );
    runtime
        .submit_inbound(text_content("resume"))
        .await
        .unwrap();
    within_liveness_guard("resume then followup", runtime.attempt_settlement(1)).await;
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    for (index, request) in requests.iter().enumerate() {
        let count = |id| {
            request
                .messages
                .iter()
                .filter(|message| message.canonical_id() == Some(id))
                .count()
        };
        assert_eq!(count(&passive.id), 1);
        assert_eq!(count(&queued.message_id), index);
    }
    assert!(!runtime.tool_runtime().mailbox().has_pending().unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_job_burst_admits_one_request_with_or_without_human_steering() {
    for human in [true, false] {
        let fixture = headless_fixture().await;
        let started = tokio::time::Instant::now();
        for n in 0..5 {
            let mut message = runtime_inbound_message(&format!("job-test-{n}"));
            message.kind = rustx_transcript::message::types::InboundKind::RequiredResult;
            fixture
                .runtime
                .tool_runtime()
                .mailbox()
                .accept_draft(rustx_session::background_facts::inbound_draft(
                    message,
                    format!("background-terminal:exec_{n}"),
                ))
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        if human {
            fixture
                .runtime
                .submit_inbound(text_content("client"))
                .await
                .unwrap();
        }
        let ledger = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            await_settled_ledger(&fixture.runtime, 0),
        )
        .await
        .unwrap();
        if !human {
            assert!(started.elapsed() >= std::time::Duration::from_millis(500));
        }
        assert_eq!(fixture.model.requests().len(), 1);
        assert_eq!(ledger.iter().filter(|message|matches!(message,MessageBlock::User(user) if user.id.as_str().starts_with("job-test-"))).count(),5);
        assert_eq!(ledger.iter().filter(|message|matches!(message,MessageBlock::User(user) if user.source==rustx_transcript::message::types::UserSource::Human)).count(),usize::from(human));
    }
}

use super::*;
use crate::scheduler::{ScheduleBinding, ScheduleContext, SchedulerStore};

fn schedule_extensions() -> NativeAgentExtensions {
    NativeAgentExtensions::resolve(
        &serde_json::from_value(serde_json::json!({"native":{"scheduler":"direct"}})).unwrap(),
        &rustx_declarations::capabilities::selection::AgentContextDocument::default(),
    )
}

fn schedule_tools() -> ToolRegistry {
    let mut tools = ToolRegistry::new();
    for registration in crate::tools::native::schedule_test_registrations() {
        tools
            .register_with_execution_metadata(
                registration.definition,
                registration.executor,
                registration.normalizer,
                registration.foreground,
            )
            .unwrap();
    }
    tools
}
fn bind(tools: &rustx::tools::runtime::ConversationToolRuntime) -> Arc<SchedulerStore> {
    let store = Arc::new(SchedulerStore::open(std::path::Path::new(":memory:")).unwrap());
    tools
        .schedule()
        .bind(
            ScheduleContext {
                binding: ScheduleBinding {
                    session_id: crate::runtime::identity::SessionId::new(
                        "ses_01900000-0000-7000-8000-000000000001",
                    ),
                    node_id: crate::runtime::identity::SessionNodeId::new(
                        "node_01900000-0000-7000-8000-000000000001",
                    ),
                    conversation_id: tools.conversation_id().clone(),
                },
                settings: serde_json::json!({}),
                workspace_id: None,
            },
            store.clone(),
            Arc::new(tokio::sync::Notify::new()),
            tokio::sync::watch::channel(()).0,
        )
        .unwrap();
    store
}
fn reminder(id: &'static str, title: &str) -> ScriptedCall {
    ScriptedCall {
        id,
        tool_id: "native.schedule_create",
        name: "schedule_create",
        arguments: serde_json::json!({"title":title,"prompt":"Requested reminder","target":"this_session","rrule":"DTSTART:20991023T100000Z\nRRULE:FREQ=DAILY;COUNT=1"}),
    }
}
fn statuses(result: &AgentExecutionResult) -> Vec<serde_json::Value> {
    result
        .messages()
        .iter()
        .filter_map(|message| {
            if let MessageBlock::Tool(tool) = message {
                tool.result.content.iter().find_map(|part| {
                    if let rustx_transcript::tools::types::ToolResultContent::Json { value } = part
                    {
                        Some(value.clone())
                    } else {
                        None
                    }
                })
            } else {
                None
            }
        })
        .collect()
}
#[tokio::test]
async fn scheduler85_two_reminders_and_reused_provider_call_ids_have_distinct_native_occurrences() {
    let extensions = schedule_extensions();
    let (_dir, tools) = todo_tool_runtime("conv_01900000-0000-7000-8000-000000000001", &extensions);
    let store = bind(&tools);
    let model = fake_model(vec![
        tool_turn(&[reminder("same-call", "Morning")]),
        tool_turn(&[reminder("same-call", "Evening")]),
        stop_turn(),
    ]);
    let (result, _) = run_with_text(
        &extensions,
        &tools,
        schedule_tools(),
        model,
        "Remind me in the morning and evening",
    )
    .await;
    assert!(
        matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "{:?}",
        result.outcome
    );
    let rows = store.list(None, 0, 100, None, None).unwrap().items;
    assert_eq!(rows.len(), 2);
    let receipts = statuses(&result);
    assert_eq!(receipts.len(), 2);
    assert_ne!(receipts[0]["id"], receipts[1]["id"]);
    assert_eq!(receipts[0]["title"], "Morning");
    assert_eq!(receipts[1]["title"], "Evening");
}
#[tokio::test]
async fn scheduler_nine_model_mutations_share_one_live_human_grant() {
    let extensions = schedule_extensions();
    let (_dir, tools) = todo_tool_runtime("conv_01900000-0000-7000-8000-000000000002", &extensions);
    let store = bind(&tools);
    let calls = ["a", "b", "c", "d", "e", "f", "g", "h", "i"]
        .into_iter()
        .map(|id| reminder(id, id))
        .collect::<Vec<_>>();
    let model = fake_model(vec![tool_turn(&calls), stop_turn()]);
    let (result, _) = run_with_text(
        &extensions,
        &tools,
        schedule_tools(),
        model,
        "Create these nine reminders",
    )
    .await;
    assert!(matches!(result.outcome, AttemptOutcome::Completed { .. }));
    assert_eq!(store.list(None, 0, 100, None, None).unwrap().total, 9);
    let results = statuses(&result);
    assert_eq!(results.len(), 9);
    assert!(results.iter().all(|value| value["revision"] == 1));
}

#[tokio::test]
async fn schedule_list_saves_the_complete_selected_page_on_the_client() {
    use rustx_transcript::tools::types::ManagedOutputContinuation;
    let extensions = schedule_extensions();
    let fixture = common::native_fixture_inner(
        Vec::new(),
        rustx::tools::NativeToolPolicies::default(),
        &extensions,
        true,
    );
    let store = bind(&fixture.runtime);
    let calls = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]
        .into_iter()
        .map(|id| {
            let mut call = reminder(id, id);
            call.arguments["prompt"] = serde_json::json!(id.repeat(8500));
            call
        })
        .collect::<Vec<_>>();
    let list = ScriptedCall {
        id: "page",
        tool_id: "native.schedule_list",
        name: "schedule_list",
        arguments: serde_json::json!({"offset":1,"limit":8}),
    };
    let model = fake_model(vec![tool_turn(&calls), tool_turn(&[list]), stop_turn()]);
    let (result, _) = run_with_text(
        &extensions,
        &fixture.runtime,
        fixture.ordinary_registry,
        model,
        "Create these ten reminders and list the middle eight",
    )
    .await;
    let page = result
        .messages()
        .iter()
        .find_map(|m| match m {
            MessageBlock::Tool(t) if t.tool_call_id.as_str() == "page" => Some(t.result.clone()),
            _ => None,
        })
        .expect("schedule_list result");
    let Some(ManagedOutputContinuation::Complete { locator }) = page.managed_output.as_deref()
    else {
        panic!("missing complete list: {:?}", page.status)
    };
    let bytes = std::fs::read(locator).unwrap();
    let truncation = page.truncation.as_ref().unwrap();
    assert!(truncation.truncated && bytes.len() > 64 * 1024);
    assert_eq!(truncation.original_bytes, Some(bytes.len() as u64));
    let selected = store.list(None, 1, 8, None, None).unwrap();
    assert_eq!(selected.items.len(), 8);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        serde_json::json!(selected)
    );
}

async fn interleaving(source: UserSource, newer_human: bool) {
    let extensions = schedule_extensions();
    let (_dir, tools) = todo_tool_runtime("conv_01900000-0000-7000-8000-000000000003", &extensions);
    let store = bind(&tools);
    let (release, wait) = support::fake::model_release();
    let mut first = tool_turn(&[ScriptedCall {
        id: "read",
        tool_id: "native.schedule_list",
        name: "schedule_list",
        arguments: serde_json::json!({}),
    }]);
    first.insert(1, FakeStep::ParkUntilReleased(wait));
    let model = fake_model(vec![
        first,
        tool_turn(&[reminder("create", "Explicit requested reminder")]),
        stop_turn(),
    ]);
    let capability = common::capability_lease(schedule_tools(), &tools).await;
    let mut initial = inbound("initial-user-request", "Please create a reminder");
    initial.source = source.clone();
    let trigger =
        InitialTurnTrigger::FreshInbound(FreshInboundTurn::new(vec![initial.id.clone()]).unwrap());
    let request = AgentExecutionRequest {
        agent_id: AgentId::new("schedule-root"),
        conversation_id: tools.conversation_id().clone(),
        attempt_id: AttemptId::new("schedule-request"),
        conversation: rustx_session::working_set::WorkingSet::from_messages(vec![
            MessageBlock::User(initial),
        ])
        .unwrap(),
        initial_turn_trigger: trigger,
        model: support::attempt_model(model.clone(), "schedule-model"),
    };
    let mailbox = tools.mailbox();
    let mut parked = model.parked();
    let controller = tokio::spawn(async move {
        parked.wait_for(|parked| *parked).await.unwrap();
        if newer_human {
            mailbox
                .enqueue(inbound(
                    "human-before-latest",
                    "First explicit reminder request",
                ))
                .unwrap();
            mailbox
                .enqueue(inbound("latest-human", "Make the requested reminder"))
                .unwrap();
        }
        let mut tail = inbound(
            "runtime-notification",
            "A notification; this is not new scheduling authority",
        );
        tail.source = UserSource::Runtime;
        mailbox.enqueue(tail).unwrap();
        release.send(true).unwrap();
    });
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        request,
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        context_runtime(&model, &extensions),
        &tools,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .unwrap()
    .run()
    .await;
    controller.await.unwrap();
    assert!(
        matches!(result.outcome, AttemptOutcome::Completed { .. }),
        "{:?}",
        result.outcome
    );
    let rows = store.list(None, 0, 100, None, None).unwrap().items;
    if source == UserSource::Human || newer_human {
        assert_eq!(rows.len(), 1);
        assert!(
            statuses(&result)
                .iter()
                .any(|value| value["id"] == rows[0].id.0)
        );
    } else {
        assert_eq!(rows.len(), 0);
        assert!(result.messages().iter().any(|message|matches!(message,MessageBlock::Tool(tool) if matches!(&tool.result.status,rustx_transcript::tools::types::ToolExecutionStatus::Failed{error} if error.contains("live current Human request")))));
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduler85_runtime_notification_inside_human_request_preserves_the_grant() {
    interleaving(UserSource::Human, false).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduler85_latest_human_wins_even_when_runtime_follows_in_the_same_batch() {
    interleaving(UserSource::Human, true).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduler85_independent_runtime_activation_has_no_human_grant() {
    interleaving(UserSource::Runtime, false).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduler85_fresh_human_handoff_can_authorize_an_eligible_root_runtime_request() {
    interleaving(UserSource::Runtime, true).await;
}

#[tokio::test]
async fn scheduler85_historical_human_transcript_does_not_reopen_request_authority() {
    let extensions = schedule_extensions();
    let (_dir, tools) = todo_tool_runtime("conv_01900000-0000-7000-8000-000000000004", &extensions);
    let store = bind(&tools);
    let model = fake_model(vec![
        tool_turn(&[reminder("history", "Must be refused")]),
        stop_turn(),
    ]);
    let capability = common::capability_lease(schedule_tools(), &tools).await;
    let request = AgentExecutionRequest {
        agent_id: AgentId::new("schedule-root"),
        conversation_id: tools.conversation_id().clone(),
        attempt_id: AttemptId::new("independent-recovered-request"),
        conversation: rustx_session::working_set::WorkingSet::from_messages(vec![
            MessageBlock::User(inbound("old-human", "An old reminder request")),
        ])
        .unwrap(),
        initial_turn_trigger: InitialTurnTrigger::Continuation,
        model: support::attempt_model(model.clone(), "schedule-model"),
    };
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        request,
        capability.into_lease(),
        &cancellation,
        support::default_execution_policy(),
        context_runtime(&model, &extensions),
        &tools,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .unwrap()
    .run()
    .await;
    assert!(matches!(result.outcome, AttemptOutcome::Completed { .. }));
    assert_eq!(store.list(None, 0, 100, None, None).unwrap().total, 0);
    assert!(result.messages().iter().any(|message|matches!(message,MessageBlock::Tool(tool) if matches!(&tool.result.status,rustx_transcript::tools::types::ToolExecutionStatus::Failed{error} if error.contains("live current Human request")))));
}
#[tokio::test]
async fn scheduler85_fresh_human_text_without_native_root_binding_cannot_create_a_schedule() {
    let extensions = schedule_extensions();
    let (_dir, tools) = todo_tool_runtime("conv_01900000-0000-7000-8000-000000000005", &extensions);
    let model = fake_model(vec![
        tool_turn(&[reminder("child-like", "No root binding")]),
        stop_turn(),
    ]);
    let (result, _) = run_with_text(
        &extensions,
        &tools,
        schedule_tools(),
        model,
        "Explicit reminder text copied into an unbound execution",
    )
    .await;
    assert!(matches!(result.outcome, AttemptOutcome::Completed { .. }));
    assert!(tools.schedule().binding().is_none());
    assert!(result.messages().iter().any(|message|matches!(message,MessageBlock::Tool(tool) if matches!(&tool.result.status,rustx_transcript::tools::types::ToolExecutionStatus::Failed{error} if error.contains("native root Session binding")))));
}
#[test]
fn scheduler85_schedule_control_has_no_child_or_fixed_workflow_materialization() {
    for registration in crate::tools::native::schedule_test_registrations() {
        assert!(
            crate::tools::native::subagent_child_definition(
                &registration.definition.name,
                rustx_transcript::tools::types::ToolInvocationPolicy::default()
            )
            .is_none()
        );
        assert!(crate::tools::native::is_domain_control(
            &registration.definition.name
        ));
    }
    assert!(
        crate::runtime::workflow::selectable_builtin_tools()
            .iter()
            .all(|tool| !crate::tools::native::SCHEDULE_TOOL_NAMES.contains(&tool.name.as_str()))
    );
}

#[tokio::test]
async fn schedule_creation_and_pause_share_a_native_receipt_after_script_failure() {
    let extensions = NativeAgentExtensions::resolve(
        &serde_json::from_value(serde_json::json!({"native":{"scheduler":"code_mode"}})).unwrap(),
        &rustx_declarations::capabilities::selection::AgentContextDocument::default(),
    );
    let (_dir, tools) = todo_tool_runtime("conv_01900000-0000-7000-8000-000000000002", &extensions);
    let store = bind(&tools);
    let input = reminder("remind", "Morning").arguments;
    let code = format!(
        r#"
        const task = await tools.schedule_create({input});
        await tools.schedule_edit({{action:"update", id:task.id, revision:task.revision, active:false}});
        task.id = "forged";
        text({{native_receipts:{{3:{{tool_id:"native.schedule_create", result:task}}}}}});
        throw new Error("after pause");
    "#
    );
    let call = ScriptedCall {
        id: "schedule",
        tool_id: "tool-codemode",
        name: "codemode",
        arguments: serde_json::json!({"code":code}),
    };
    let model = fake_model(vec![tool_turn(&[call]), stop_turn()]);
    let (result, _) = run_with_text(
        &extensions,
        &tools,
        schedule_tools(),
        model,
        "Create and pause the reminder",
    )
    .await;
    let receipt = result
        .messages()
        .iter()
        .find_map(|m| match m {
            MessageBlock::Tool(t) => Some(t.result.model_facing_projection().as_text().clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        receipt.contains("native.schedule_create") && receipt.contains("native.schedule_edit"),
        "{receipt}"
    );
    let rows = store.list(None, 0, 100, None, None).unwrap().items;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].revision, 2);
    assert_eq!(rows[0].status, crate::scheduler::ScheduleStatus::Paused);
    assert!(
        receipt.contains("forged"),
        "the fake receipt remains plain output"
    );
    let headers = statuses(&result);
    assert_eq!(headers.len(), 1);
    let effects = headers[0]["native_receipts"].as_object().unwrap();
    assert_eq!(effects.len(), 2);
    assert!(
        effects
            .values()
            .all(|entry| entry["result"]["id"] == rows[0].id.0)
    );
}

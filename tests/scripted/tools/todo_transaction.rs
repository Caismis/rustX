use super::super::{common, support};
use rustx::durable::{CanonicalStore, ProjectionStore};

use std::sync::Arc;

use rustx::agent::{AgentCancellation, AgentExecution, AgentExecutionRequest};
use rustx::events::types::AttemptOutcome;
use rustx::message::types::{MessageBlock, UserContentBlock, UserMessageBlock, UserSource};
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId};
use rustx::runtime::types::CancellationReason;
use rustx::tools::todo::{TODO_TOOL_ID, TodoSnapshot, TodoStatus};

fn replace(id: &'static str, content: &'static str) -> support::fake::ScriptedCall {
    support::fake::ScriptedCall {
        id,
        tool_id: TODO_TOOL_ID,
        name: "todo_write",
        arguments: serde_json::json!({ "todos": [{"content": content, "status": "pending"}] }),
    }
}

fn turn(calls: &[support::fake::ScriptedCall]) -> Vec<Vec<support::fake::FakeStep>> {
    let mut first = vec![support::fake::FakeStep::Emit(ModelEvent::Started)];
    for (index, call) in calls.iter().enumerate() {
        first.extend(
            support::fake::tool_call_events(u32::try_from(index).expect("block index"), call)
                .into_iter()
                .map(support::fake::FakeStep::Emit),
        );
    }
    first.push(support::fake::FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    vec![
        first,
        vec![
            support::fake::FakeStep::Emit(ModelEvent::Started),
            support::fake::FakeStep::Emit(ModelEvent::TextDelta {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                text: "done".to_owned(),
            }),
            support::fake::FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ],
    ]
}

fn request(
    model: &Arc<support::fake::FakeModel>,
    conversation_id: &ConversationId,
) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-todo-transaction"),
        conversation_id: conversation_id.clone(),
        attempt_id: AttemptId::new("attempt-todo-transaction"),
        conversation: rustx::conversation::ConversationState::from_messages(vec![
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("message-todo-transaction"),
                content: vec![UserContentBlock::Text(rustx::message::content::TextBlock {
                    text: "plan the work".to_owned(),
                })],
                source: UserSource::Human,
                kind: rustx::message::types::InboundKind::Message,
                timestamp: None,
            }),
        ])
        .expect("bootstrap conversation"),
        initial_turn_trigger: rustx::agent::InitialTurnTrigger::Continuation,
        model: support::attempt_model(model.clone(), "todo-transaction-model"),
    }
}

fn context_runtime(model: &Arc<support::fake::FakeModel>) -> rustx::context::ContextRuntime {
    rustx::context::ContextRuntime::for_attempt(
        Arc::new(rustx::context::DefaultTokenEstimator),
        Some(rustx::context::AgentStatusEngine::default()),
        &support::attempt_model(model.clone(), "todo-transaction-model"),
        rustx::model::ModelTimeoutPolicy::default(),
        crate::scripted_suites::support::default_monotonic_clock(),
    )
    .expect("context runtime")
}

async fn run(
    fixture: &common::NativeFixture,
    calls: &[support::fake::ScriptedCall],
) -> common::DurableExecutionAudit {
    let model = support::fake::fake_model(turn(calls));
    let capability =
        common::capability_lease(fixture.ordinary_registry.clone(), &fixture.runtime).await;
    let (lease, coordinator) = capability.into_lease_and_coordinator();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        request(&model, fixture.runtime.conversation_id()),
        lease,
        &cancellation,
        crate::scripted_suites::support::default_execution_policy(),
        context_runtime(&model),
        &fixture.runtime,
        rustx::agent::AttemptLifecycle::full_access(),
    )
    .expect("conversation identity matches the tool runtime")
    .run()
    .await;
    let audit = common::durable_agent_result(result, fixture.store.as_ref());
    drop(coordinator);
    audit
}

fn canonical_list(audit: &common::DurableExecutionAudit) -> Option<TodoSnapshot> {
    audit
        .messages()
        .iter()
        .rev()
        .find_map(rustx::tools::todo::published_snapshot)
        .map(|published| published.expect("the runtime publishes a usable list"))
}

#[tokio::test]
async fn a_committed_batch_settles_the_list_on_its_own_published_snapshot() {
    let fixture = common::native_fixture();
    let audit = run(&fixture, &[replace("call-todo-a", "Write the parser")]).await;
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));

    let canonical = canonical_list(&audit).expect("the batch committed a todo result");
    assert_eq!(canonical.todos.len(), 1);
    assert_eq!(canonical.todos[0].content, "Write the parser");
    assert_eq!(
        fixture
            .runtime
            .todo_snapshot()
            .expect("the fixture composes the Todo extension"),
        canonical,
        "the conversation's list is exactly the list its history published"
    );
    assert!(
        !support::todo::has_staged(&fixture),
        "a committed batch leaves nothing provisional behind"
    );
}

#[tokio::test]
async fn concurrent_siblings_settle_in_canonical_order() {
    let fixture = common::native_fixture();
    let audit = run(
        &fixture,
        &[
            replace("call-todo-a", "Write the parser"),
            replace("call-todo-b", "Write the tests"),
        ],
    )
    .await;
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));

    let committed = fixture
        .runtime
        .todo_snapshot()
        .expect("the fixture composes the Todo extension");
    assert_eq!(committed.todos.len(), 1);
    assert_eq!(committed.todos[0].content, "Write the tests");
    assert_eq!(committed.todos[0].status, TodoStatus::Pending);
    assert_eq!(canonical_list(&audit).expect("published"), committed);
}

/// A batch that never becomes canonical leaves the list exactly as it was.
///
/// Reject the second Todo result inside the SQLite commit. The first insert
/// must roll back together with the second and release all provisional work.
#[tokio::test]
async fn a_batch_that_never_becomes_canonical_leaves_the_list_untouched() {
    let fixture = common::native_fixture();
    let before = fixture
        .runtime
        .todo_snapshot()
        .expect("the fixture composes the Todo extension");
    assert_eq!(before, TodoSnapshot::empty());
    fixture
        .store
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_second_todo BEFORE INSERT ON entries
         WHEN NEW.todo_publication = 1 AND EXISTS(SELECT 1 FROM entries WHERE todo_publication = 1)
         BEGIN SELECT RAISE(ABORT, 'scripted Todo persistence failure'); END;",
        )
        .unwrap();

    let audit = run(
        &fixture,
        &[
            replace("call-todo-first", "Write the parser"),
            replace("call-todo-second", "Write the tests"),
        ],
    )
    .await;

    assert!(
        matches!(audit.outcome, AttemptOutcome::Failed { .. }),
        "the failed canonical insert aborts the batch: {:?}",
        audit.outcome
    );
    assert!(
        canonical_list(&audit).is_none(),
        "no tool result became canonical, so no list was ever published"
    );
    assert_eq!(
        fixture
            .runtime
            .todo_snapshot()
            .expect("the fixture composes the Todo extension"),
        before,
        "the authority a restart would rebuild is the authority this process holds"
    );
    assert!(
        !support::todo::has_staged(&fixture),
        "the failed batch's provisional list was discarded, not left to leak into the next one"
    );
}

fn assistant(id: &str, text: &str) -> MessageBlock {
    MessageBlock::Assistant(rustx::message::types::AssistantMessageBlock {
        aborted: false,
        id: MessageId::new(id),
        content: vec![rustx::message::types::AssistantContentBlock::Text(
            rustx::message::content::TextBlock {
                text: text.to_owned(),
            },
        )],
    })
}

#[tokio::test]
async fn a_fresh_attach_carries_the_list_even_when_the_result_is_off_the_page() {
    let list = TodoSnapshot::new(vec![rustx::tools::todo::TodoTask {
        content: "Write the parser".to_owned(),
        status: TodoStatus::InProgress,
    }])
    .unwrap();
    let mut history = vec![
        rustx::message::types::MessageBlock::Assistant(
            rustx::message::types::AssistantMessageBlock {
                aborted: false,
                id: rustx::runtime::identity::MessageId::new("assistant"),
                content: vec![rustx::message::types::AssistantContentBlock::ToolCall(
                    rustx::tools::types::ToolCall {
                        id: rustx::runtime::identity::ToolCallId::new("call-message-todo"),
                        tool_id: rustx::runtime::identity::ToolId::new(
                            rustx::tools::todo::TODO_TOOL_ID,
                        ),
                        name: "todo_write".into(),
                        arguments: serde_json::json!({"todos": list.todos}),
                        arguments_error: None,
                    },
                )],
            },
        ),
        common::todo_result_message("message-todo", &list),
    ];
    history
        .extend((0..70).map(|index| assistant(&format!("message-after-{index}"), "kept working")));

    let fixture = support::runtime_client_fixture::RuntimeClientFixture::builder(
        "conv_14444bbf-1743-747e-a1b6-7291a1dc2c27",
    )
    .todo_extension()
    .durable_history(history)
    .build()
    .await;
    let (snapshot, _) = fixture
        .host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");

    assert!(
        !snapshot.transcript.entries.iter().any(|entry| matches!(
            &entry.item,
            rustx::observation::transcript::RuntimeClientTranscriptItem::Message {
                message: MessageBlock::Tool(_)
            }
        )),
        "the bounded page really has scrolled past the todo result"
    );
    assert_eq!(
        snapshot.todos,
        Some(list),
        "the client attaches to the list canonical history holds"
    );
}

#[tokio::test]
async fn a_conversation_without_a_list_attaches_to_the_empty_one() {
    let fixture = support::runtime_client_fixture::RuntimeClientFixture::builder(
        "conv_cd18ecea-715a-722c-892f-bc4e61b938aa",
    )
    .todo_extension()
    .build()
    .await;
    let (snapshot, _) = fixture
        .host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    assert_eq!(snapshot.todos, Some(TodoSnapshot::empty()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_projection_follows_a_committed_todo_result() {
    let fixture = support::runtime_client_fixture::RuntimeClientFixture::builder(
        "conv_87189567-c384-70e5-8639-32a413339834",
    )
    .todo_extension()
    .native_tools()
    .scripts(turn(&[replace("call-todo-live", "Write the parser")]))
    .build()
    .await;
    let (attachment, _) = fixture
        .host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach");
    let subscription = attachment
        .subscribe_view(rustx::runtime_client::RuntimeClientCursor::new(0))
        .expect("subscribe");
    let response = attachment
        .handle_request_async(rustx::runtime_client::RuntimeClientRequest::SubmitInbound {
            id: rustx::runtime_client::RequestId::new(1),
            content: vec![rustx::message::types::UserContentBlock::Text(
                rustx::message::content::TextBlock {
                    text: "plan the work".to_owned(),
                },
            )],
        })
        .await;
    assert!(
        matches!(
            response.result,
            Some(rustx::runtime_client::RuntimeClientResult::InboundAccepted { .. })
        ),
        "{response:?}"
    );
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let rustx::runtime_client::ViewDelivery::View(event) = subscription.next().await else {
                panic!("the subscription must stay open");
            };
            if event.snapshot.attempt.as_ref().is_some_and(|attempt| {
                matches!(
                    attempt.phase,
                    rustx::runtime_client::RuntimeClientAttemptPhase::Settled { .. }
                )
            }) {
                return;
            }
        }
    })
    .await
    .expect("the attempt settles");

    let (snapshot, _) = fixture
        .host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot");
    let projected = snapshot.todos.clone().expect("the runtime composes Todo");
    assert_eq!(projected.todos.len(), 1);
    assert_eq!(projected.todos[0].content, "Write the parser");
    assert_eq!(
        snapshot.todos,
        fixture.runtime.tool_runtime().todo_snapshot(),
        "the client projection and the runtime authority are one derivation"
    );
}

#[tokio::test]
async fn a_stage_no_result_published_is_never_promoted_by_a_later_batch() {
    let mut plane = support::todo::TodoPlane::open();
    std::fs::write(
        plane.fixture.runtime.workspace().root().join("read.txt"),
        "hello\n",
    )
    .expect("fixture file");

    let stranded = plane
        .run(serde_json::json!({ "todos": [{"content": "Written outside a batch", "status": "pending"}] }))
        .await;
    assert_eq!(
        stranded.status,
        rustx::tools::types::ToolExecutionStatus::Success
    );
    assert!(
        plane.has_staged(),
        "the executor staged a list nobody is going to commit"
    );

    let audit = run(
        &plane.fixture,
        &[support::fake::ScriptedCall {
            id: "call-read",
            tool_id: "tool-read",
            name: "read",
            arguments: serde_json::json!({ "path": "read.txt" }),
        }],
    )
    .await;
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));
    assert!(
        canonical_list(&audit).is_none(),
        "the batch published no list"
    );
    assert_eq!(
        plane.committed(),
        TodoSnapshot::empty(),
        "so the batch installed none"
    );
    assert!(
        plane.has_staged(),
        "the stage belongs to the batch that wrote it: the batch that ran \
         beside it neither inherited it nor promoted it"
    );

    plane.abandon();
    assert!(!plane.has_staged());
    assert_eq!(plane.committed(), TodoSnapshot::empty());
}

#[tokio::test]
async fn a_batch_that_cannot_hold_the_list_publishes_none() {
    let plane = support::todo::TodoPlane::open();
    let held = plane
        .run(serde_json::json!({ "todos": [{"content": "Held by another batch", "status": "pending"}] }))
        .await;
    assert_eq!(
        held.status,
        rustx::tools::types::ToolExecutionStatus::Success
    );

    let audit = run(
        &plane.fixture,
        &[replace("call-todo-a", "Write the parser")],
    )
    .await;
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));

    let refused = audit
        .messages()
        .iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) if tool.tool_id.as_str() == TODO_TOOL_ID => {
                Some(tool.result.clone())
            }
            _ => None,
        })
        .expect("the batch committed a todo result");
    match &refused.status {
        rustx::tools::types::ToolExecutionStatus::Failed { error } => assert!(
            error.starts_with("the task list is not open for this call"),
            "{error}"
        ),
        status => panic!("expected a rejected call, got {status:?}"),
    }
    assert!(
        canonical_list(&audit).is_none(),
        "a rejected call publishes no list"
    );
    assert_eq!(
        plane.committed(),
        TodoSnapshot::empty(),
        "and the authority never moved"
    );
}

#[tokio::test]
async fn a_committed_list_survives_the_compaction_that_retires_its_result() {
    let fixture = common::native_fixture();
    let audit = run(&fixture, &[replace("call-todo-a", "Write the parser")]).await;
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));
    let committed = fixture
        .runtime
        .todo_snapshot()
        .expect("the fixture composes the Todo extension");
    assert_eq!(committed.todos.len(), 1);

    let store = fixture.store.as_ref();
    let head = store.load_head().expect("head");
    let active = head.active_message_ids.clone();
    let (_first, _last) = (
        active.first().expect("an active span").clone(),
        active.last().expect("an active span").clone(),
    );
    let todo_result_id = audit
        .messages()
        .iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) if tool.tool_id.as_str() == TODO_TOOL_ID => {
                Some(tool.id.clone())
            }
            _ => None,
        })
        .expect("the batch committed a todo result");
    assert!(
        active.contains(&todo_result_id),
        "the result is model-visible before the compaction"
    );

    store
        .commit_projection(
            crate::scripted_suites::support::context::checkpoint_commit_fixture(
                store,
                crate::scripted_suites::support::context::checkpoint_fixture(
                    store,
                    "todo-checkpoint",
                    store.projected_history().unwrap().messages.len(),
                    "earlier work, summarized",
                ),
                None,
            ),
        )
        .expect("compaction");

    let compacted = store.load_head().expect("head after compaction");
    assert!(
        !compacted.active_message_ids.contains(&todo_result_id),
        "the result the list came from is no longer model-visible"
    );

    let dir = tempfile::tempdir().expect("temporary workspace");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let artifacts = dir.path().join("artifacts");
    std::fs::create_dir_all(&artifacts).expect("artifacts");
    let reopened = rustx::tools::runtime::ConversationToolRuntime::from_config(
        fixture.runtime.conversation_id().clone(),
        rustx::tools::runtime::ConversationRuntimeConfig {
            extensions: rustx::extensions::NativeAgentExtensions::with_todo(),
            durable_binding: Some(rustx::durable::ConversationStoreBinding::new(Arc::clone(
                &fixture.store,
            ))),
            ..rustx::tools::runtime::ConversationRuntimeConfig::new(&workspace, artifacts)
        },
    )
    .expect("a runtime over the compacted conversation");
    assert_eq!(
        reopened
            .todo_snapshot()
            .expect("the fixture composes the Todo extension"),
        committed,
        "compaction retires a result from the Surface; it never removes it from the Ledger"
    );
}

#[tokio::test]
async fn every_committed_list_survives_the_restart_that_reads_it_back() {
    let fixture = common::native_fixture();
    let audit = run(
        &fixture,
        &[
            replace("call-todo-create", "Write the parser"),
            support::fake::ScriptedCall {
                id: "call-todo-blank",
                tool_id: TODO_TOOL_ID,
                name: "todo_write",
                arguments: serde_json::json!({
                    "todos": [{"content": "   ", "status": "pending"}],
                }),
            },
        ],
    )
    .await;
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));

    let canonical_messages = audit.messages();

    let results: Vec<&rustx::message::types::ToolMessageBlock> = canonical_messages
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Tool(tool) if tool.tool_id.as_str() == TODO_TOOL_ID => Some(tool),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 2, "both calls settled canonically");
    assert!(matches!(
        &results[1].result.status,
        rustx::tools::types::ToolExecutionStatus::Failed { error }
            if error == "Todo content cannot be blank"
    ));
    assert!(
        results[1].result.content.is_empty() && results[1].result.todo_effects.is_empty(),
        "a rejected call publishes no list, because it mutated nothing"
    );

    let committed = fixture
        .runtime
        .todo_snapshot()
        .expect("the fixture composes the Todo extension");
    assert_eq!(committed.todos.len(), 1);
    assert_eq!(committed.todos[0].content, "Write the parser");
    committed
        .validate()
        .expect("the committed list is one a rebuild accepts");

    let dir = tempfile::tempdir().expect("temporary conversation");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::create_dir_all(dir.path().join("artifacts")).expect("artifacts");
    let conversation_id = ConversationId::new("conv_8d770ed6-0408-7452-8720-8efef25d2d37");
    let store = std::sync::Arc::new(
        rustx::durable::SqliteConversationStore::open(
            conversation_id.clone(),
            &dir.path().join("artifacts/conversation.sqlite"),
        )
        .expect("durable store"),
    );
    rustx::durable::CanonicalStore::initialize(store.as_ref(), audit.messages())
        .expect("seed the lineage");
    let restarted = rustx::tools::runtime::ConversationToolRuntime::from_config(
        conversation_id,
        rustx::tools::runtime::ConversationRuntimeConfig {
            extensions: rustx::extensions::NativeAgentExtensions::with_todo(),
            durable_binding: Some(rustx::durable::ConversationStoreBinding::new(store)),
            ..rustx::tools::runtime::ConversationRuntimeConfig::new(
                &workspace,
                dir.path().join("artifacts"),
            )
        },
    )
    .expect("the restarted runtime rebuilds the list it committed");
    assert_eq!(
        restarted
            .todos()
            .expect("the restarted runtime composes Todo")
            .committed(),
        committed
    );
}

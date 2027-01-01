#![allow(clippy::too_many_lines)]

use crate::launch_fixture::LaunchFixture;

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use rustx::local_runtime::composition::{
    HeadlessSessionDriver, LocalRuntimeDependencies, LocalSessionDriver,
};
use rustx::runtime::identity::{
    AttemptId, CapabilityRevision, ConversationId, EventId, InteractionId, MessageId, ToolCallId,
    ToolId, TurnId,
};
use rustx_events::interaction::{
    AnswerSpecification, InteractionRequester, InteractionSettlement, InteractionSubject,
    OptionAnswer, OptionSpecification, QuestionSpecification, QuestionnaireAnswer,
    QuestionnaireAnswerEntry, QuestionnaireResponse, QuestionnaireSpecification,
    QuestionnaireSubmission, SingleChoiceSpecification,
};
use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
use rustx_transcript::context::assembly::ContextGeneration;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    AgentStatusGenerationMetadata, AgentStatusModuleId, AssistantContentBlock,
    AssistantMessageBlock, ContextKind, InboundKind, MessageBlock, ToolMessageBlock,
    UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::tools::types::{
    ToolCall, ToolExecutionResult, ToolExecutionStatus, ToolResultContent,
};
use {
    rustx::model::RequestSnapshot, rustx_declarations::model::protocol::ModelProtocol,
    rustx_declarations::model::request_params::RequestParams,
    rustx_model::invocation_config::ModelInvocationConfig, rustx_model::snapshot::RequestIdentity,
};
use {
    rustx::model::catalog::MapCredentialEnvironment,
    rustx_model::capabilities::{ModelCapabilities, ModelCompat},
};
use {
    rustx::runtime::RuntimeResourceRevision,
    rustx_events::runtime::interaction::{InteractionRef, InteractionResponse},
};
use {
    rustx_session::{
        InboundDraft, Session, StoreError, TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT, TranscriptItem,
    },
    rustx_transcript::durable::canonical::TranscriptCursor,
};

const CONVERSATION: &str = "conv_d3f0725b-99d3-7819-91cf-1c74fdc6ef33";

fn fixed_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 24, 12, 0, 0)
        .single()
        .expect("valid fixed time")
}

fn conversation_id() -> ConversationId {
    ConversationId::new(CONVERSATION)
}

fn attempt() -> AttemptId {
    AttemptId::new("attempt-fnd05")
}

fn user_message(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(id),
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(fixed_time()),
    })
}

fn tool_call(call_id: &str) -> ToolCall {
    ToolCall {
        id: ToolCallId::new(call_id),
        tool_id: ToolId::new("tool-read"),
        name: "Read".to_owned(),
        arguments: serde_json::json!({"file_path": ".agents/skills/read/SKILL.md"}),
        arguments_error: None,
    }
}

fn assistant_with_call(message_id: &str, call: ToolCall) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new(message_id),
        content: vec![AssistantContentBlock::ToolCall(call)],
    })
}

fn tool_result(message_id: &str, call_id: &str, body: &str) -> MessageBlock {
    MessageBlock::Tool(ToolMessageBlock {
        occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
            rustx::runtime::identity::MessageId::new("assistant-read"),
            rustx_transcript::message::types::ContentBlockIndex::new(0),
        ),
        id: MessageId::new(message_id),
        tool_call_id: ToolCallId::new(call_id),
        tool_id: ToolId::new("tool-read"),
        result: ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: vec![ToolResultContent::Text(TextBlock {
                text: body.to_owned(),
            })],
            duration_ms: 1,
            exit_code: Some(0),
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: Some(Box::new(
                rustx_transcript::tools::types::ManagedOutputContinuation::Complete {
                    locator: "/tmp/rx-0000000000000001/r-0000000000000001.txt".into(),
                },
            )),
        }
        .into(),
    })
}

fn inbound_draft(id: &str, text: &str) -> InboundDraft {
    InboundDraft {
        message_id: Some(MessageId::new(id)),
        source: UserSource::Human,
        kind: InboundKind::Message,
        content: vec![UserContentBlock::Text(TextBlock {
            text: text.to_owned(),
        })],
        timestamp: fixed_time(),
        correlation: None,
    }
}

fn message_id(message: &MessageBlock) -> &MessageId {
    match message {
        MessageBlock::User(message) => &message.id,
        MessageBlock::Assistant(message) => &message.id,
        MessageBlock::Tool(message) => &message.id,
    }
}

fn page_message_ids(page: &rustx_session::TranscriptPage) -> Vec<String> {
    page.entries
        .iter()
        .filter_map(|entry| match &entry.item {
            TranscriptItem::Message { message } => Some(message_id(message).as_str().to_owned()),
            TranscriptItem::InteractionRequested { .. }
            | TranscriptItem::InteractionSettled { .. }
            | TranscriptItem::ConfigurationApplied { .. }
            | TranscriptItem::AttemptTerminal { .. }
            | TranscriptItem::WorkflowDelivery { .. }
            | TranscriptItem::InheritedTurn { .. } => None,
        })
        .collect()
}

fn client_page_message_ids(
    page: &rustx::observation::transcript::ViewTranscriptPage,
) -> Vec<String> {
    page.entries
        .iter()
        .filter_map(|entry| match &entry.item {
            rustx::observation::transcript::ViewTranscriptItem::Message { message } => {
                Some(message_id(message).as_str().to_owned())
            }
            rustx::observation::transcript::ViewTranscriptItem::InteractionRequested { .. }
            | rustx::observation::transcript::ViewTranscriptItem::InteractionSettled { .. }
            | rustx::observation::transcript::ViewTranscriptItem::ConfigurationApplied { .. }
            | rustx::observation::transcript::ViewTranscriptItem::WorkflowDelivery { .. }
            | rustx::observation::transcript::ViewTranscriptItem::AttemptTerminal { .. } => None,
        })
        .collect()
}

fn envelope(event_id: &str, turn: &str, event: RuntimeEvent) -> RuntimeEventEnvelope {
    RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(event_id),
        sequence: 0,
        conversation_id: conversation_id(),
        attempt_id: Some(attempt()),
        turn_id: Some(TurnId::new(turn)),
        timestamp: fixed_time(),
        event,
    }
}

fn requested_interaction(interaction_id: &InteractionId) -> RuntimeEventEnvelope {
    envelope(
        &format!("interaction-requested-event:{interaction_id}"),
        "interaction",
        RuntimeEvent::InteractionRequested {
            interaction_id: interaction_id.clone(),
            subject: InteractionSubject::Questionnaire {
                invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                    call_id: rustx::runtime::identity::ToolCallId::new("questionnaire-call"),
                },
                requester: InteractionRequester {
                    tool_id: rustx::runtime::identity::ToolId::new("tool-ask-user"),
                    tool_name: "ask_user_question".to_owned(),
                    origin: rustx_transcript::tools::types::ToolOrigin::Builtin,
                },
                questionnaire: QuestionnaireSpecification {
                    questions: vec![QuestionSpecification {
                        id: None,
                        question: "Which environment?".to_owned(),
                        header: "Environment".to_owned(),
                        answer: AnswerSpecification::SingleChoice(SingleChoiceSpecification {
                            external_url: None,
                            options: vec![
                                OptionSpecification {
                                    label: "staging".to_owned(),
                                    description: "A safe test environment.".to_owned(),
                                    preview: None,
                                },
                                OptionSpecification {
                                    label: "production".to_owned(),
                                    description: "The live environment.".to_owned(),
                                    preview: None,
                                },
                            ],
                            allow_custom: true,
                        }),
                    }],
                },
            },
        },
    )
}

fn settled_interaction(interaction_id: &InteractionId) -> RuntimeEventEnvelope {
    envelope(
        &format!("interaction-settled-event:{interaction_id}"),
        "interaction",
        RuntimeEvent::InteractionSettled {
            interaction_id: interaction_id.clone(),
            settlement: InteractionSettlement::QuestionnaireSubmitted {
                submission: QuestionnaireSubmission {
                    answers: vec![QuestionnaireAnswerEntry {
                        question_index: 0,
                        answer: QuestionnaireAnswer::Option(OptionAnswer { option_index: 0 }),
                    }],
                },
            },
        },
    )
}

#[test]
fn requirement_01_adoption_is_the_transcript_visibility_frontier() {
    let store = Session::in_memory(conversation_id()).expect("store");
    store.initialize(&[]).expect("initialize");
    assert_eq!(
        store
            .load_transcript_page(None, 10)
            .expect("empty page")
            .entries,
        [] as [rustx_session::TranscriptEntry; 0]
    );

    let accepted = store
        .accept_inbound(inbound_draft("user-1", "durable first"))
        .expect("accept inbound");
    let page = store
        .load_transcript_page(None, 10)
        .expect("page after acceptance");
    assert_eq!(page.entries, [] as [rustx_session::TranscriptEntry; 0]);
    assert_eq!(store.load_pending().expect("pending").len(), 1);
    store
        .adopt_pending_batch(accepted.sequence, None)
        .expect("adopt inbound");

    let rejected = store.accept_inbound(InboundDraft {
        content: Vec::new(),
        ..inbound_draft("user-rejected", "never visible")
    });
    assert!(matches!(rejected, Err(StoreError::EmptyContent)));
    assert_eq!(
        page_message_ids(&store.load_transcript_page(None, 10).expect("page")),
        vec!["user-1".to_owned()]
    );
}

#[test]
fn requirement_02_projection_compaction_preserves_every_canonical_transcript_entry() {
    let store = Session::in_memory(conversation_id()).unwrap();
    let original = vec![user_message("user-a", "a"), user_message("user-b", "b")];
    store.initialize(&original).unwrap();
    let receipt = super::checkpoint(&store, "P1", 2, "summary");
    assert_eq!(
        store.load_head().unwrap().active_message_ids,
        [] as [rustx::runtime::MessageId; 0]
    );
    assert_eq!(
        store.projection_head().unwrap().unwrap(),
        receipt.checkpoint
    );
    assert!(matches!(
        store.projected_history().unwrap().messages[0],
        rustx_model::input::ModelInputMessage::Derived(_)
    ));
    assert_eq!(
        page_message_ids(&store.load_transcript_page(None, 10).unwrap()),
        ["user-a", "user-b"]
    );
    assert_eq!(store.load_canonical().unwrap(), original);
}

#[test]
fn requirement_03_bootstrap_page_is_bounded() {
    let store = Session::in_memory(conversation_id()).expect("store");
    let messages = (0..(TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT + 6))
        .map(|index| user_message(&format!("user-{index:02}"), "history"))
        .collect::<Vec<_>>();
    store.initialize(&messages).expect("initialize");

    let page = store
        .load_transcript_page(None, TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT)
        .expect("bootstrap page");
    assert_eq!(page.entries.len(), TRANSCRIPT_BOOTSTRAP_PAGE_LIMIT);
    assert_eq!(page_message_ids(&page).first(), Some(&"user-06".to_owned()));
    assert_eq!(page_message_ids(&page).last(), Some(&"user-69".to_owned()));
    assert!(page.next_cursor.is_some(), "older history needs a cursor");
}

#[test]
fn requirement_04_older_pages_have_stable_order_without_duplicates_or_gaps() {
    let store = Session::in_memory(conversation_id()).expect("store");
    let messages = (0..9)
        .map(|index| user_message(&format!("user-{index}"), "history"))
        .collect::<Vec<_>>();
    store.initialize(&messages).expect("initialize");

    let newest = store.load_transcript_page(None, 3).expect("newest page");
    let before = newest.next_cursor.expect("older cursor");
    store
        .append_canonical(&user_message("user-9", "new append"))
        .expect("append after page");
    let older = store
        .load_transcript_page(Some(before), 3)
        .expect("older page");
    let oldest = store
        .load_transcript_page(older.next_cursor, 3)
        .expect("oldest page");

    let mut ids = page_message_ids(&oldest);
    ids.extend(page_message_ids(&older));
    ids.extend(page_message_ids(&newest));
    assert_eq!(
        ids,
        (0..9)
            .map(|index| format!("user-{index}"))
            .collect::<Vec<_>>()
    );
    let unique = ids.iter().collect::<HashSet<_>>();
    assert_eq!(unique.len(), ids.len());
}

const MODELS_TOML: &str = r#"[providers.local]
protocol = "openai_chat_completions"
base_url = "https://local.issue110.invalid/v1"
api_key = "$RUSTX_ISSUE110_KEY"

[models."local/issue110-model"]
provider = "local"
id = "issue110-model"
context_window = 128000
max_output_tokens = 4096

[models."local/issue110-model".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."local/issue110-model".compat]
chat_reasoning_replay = "omit"
"#;

const RUNTIME_CONFIG_TOML: &str = r#"agent_id = "agent-issue110"


[agent]
[agent.model]
model = "local/issue110-model"
"#;

fn startup(root: &Path) -> LaunchFixture {
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let config = root.join("rustx.toml");
    std::fs::write(&config, format!("{RUNTIME_CONFIG_TOML}\n{MODELS_TOML}")).expect("rustx.toml");
    LaunchFixture {
        config,
        startup_session: rustx::local_runtime::StartupSession::Empty,
        workspace,
        runtime_root: root.join("private"),
    }
}

fn dependencies() -> LocalRuntimeDependencies {
    LocalRuntimeDependencies {
        credentials: Some(Arc::new(MapCredentialEnvironment::new([(
            "RUSTX_ISSUE110_KEY".to_owned(),
            "issue110-secret".to_owned(),
        )]))),
        ..LocalRuntimeDependencies::default()
    }
}

fn session_database(
    paths: &LaunchFixture,
    session: &rustx::runtime::identity::SessionId,
) -> std::path::PathBuf {
    paths
        .runtime_root
        .join("sessions")
        .join(session.as_str())
        .join("store.sqlite")
}

async fn seed_composed_store(paths: &mut LaunchFixture, messages: &[MessageBlock]) {
    let runtime = LocalSessionDriver::compose(&paths.resolve(), &dependencies())
        .await
        .unwrap();
    runtime.shutdown().await.unwrap();
    let catalog = rustx::local_runtime::session::SessionCatalog::open_existing(&paths.runtime_root)
        .unwrap()
        .unwrap();
    let session = catalog.persisted_session_ids()[0].clone();
    let store = Session::open(
        runtime.runtime().conversation_id().clone(),
        &session_database(paths, &session),
    )
    .unwrap();
    for message in messages {
        store.append_canonical(message).unwrap();
    }
    paths.startup_session = rustx::local_runtime::StartupSession::Select {
        session,
        node: None,
    };
}
fn composed_store(paths: &LaunchFixture) -> Session {
    let catalog = rustx::local_runtime::session::SessionCatalog::open_existing(&paths.runtime_root)
        .unwrap()
        .unwrap();
    let session = catalog.persisted_session_ids()[0].clone();
    let id = catalog.lineage(&session, None).unwrap().0.conversation_id;
    Session::open(id, &session_database(paths, &session)).unwrap()
}
fn selected_dependencies(paths: &LaunchFixture) -> LocalRuntimeDependencies {
    LocalRuntimeDependencies {
        startup_session: paths.startup_session.clone(),
        ..dependencies()
    }
}

fn initialized_snapshot(host: &rustx::session_view::ViewHost) -> rustx::session_view::ViewSnapshot {
    host.checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("explicit native read cut")
        .0
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requirement_05_detach_and_reattach_reads_the_same_durable_transcript() {
    let root = tempfile::tempdir().expect("root");
    let mut paths = startup(root.path());
    seed_composed_store(&mut paths, &[user_message("seed-user", "persisted")]).await;
    let runtime = LocalSessionDriver::compose(&(paths).resolve(), &selected_dependencies(&paths))
        .await
        .expect("interactive composition");

    let first = runtime.host().attach().expect("first attach");
    let first_snapshot = initialized_snapshot(runtime.host());
    runtime.host().detach(first.attachment_id());
    let _second = runtime.host().attach().expect("reattach");
    let second_snapshot = initialized_snapshot(runtime.host());
    assert_eq!(first_snapshot.transcript, second_snapshot.transcript);
    assert_eq!(
        page_message_ids(
            &runtime
                .runtime()
                .transcript_page(None, 64)
                .expect("runtime page")
        ),
        vec!["seed-user".to_owned()]
    );
    runtime
        .shutdown()
        .await
        .expect("drain interactive composition");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requirement_06_headless_history_is_available_to_a_later_client() {
    let root = tempfile::tempdir().expect("root");
    let mut paths = startup(root.path());
    seed_composed_store(&mut paths, &[]).await;
    let headless_ids = {
        let headless =
            HeadlessSessionDriver::compose(&(paths).resolve(), &selected_dependencies(&paths))
                .await
                .expect("headless composition");
        assert!(!headless.tool_runtime().is_session_view_bound());
        let settled = headless.runtime().settlement_signal().notified();
        tokio::pin!(settled);
        settled.as_mut().enable();
        let accepted = headless
            .runtime()
            .submit_inbound(vec![UserContentBlock::Text(TextBlock {
                text: "accepted while headless".to_owned(),
            })])
            .await
            .expect("headless inbound acceptance");
        settled.await;
        let page = headless
            .runtime()
            .transcript_page(None, 64)
            .expect("headless page");
        let ids = page_message_ids(&page);
        assert_eq!(
            ids.first().map(String::as_str),
            Some(accepted.message_id.as_str())
        );
        headless
            .shutdown()
            .await
            .expect("release the native owner before reopening");
        ids
    };

    let interactive =
        LocalSessionDriver::compose(&(paths).resolve(), &selected_dependencies(&paths))
            .await
            .expect("interactive reopen");
    let _ = interactive.host().attach().expect("later attach");
    assert_eq!(
        client_page_message_ids(&initialized_snapshot(interactive.host()).transcript),
        headless_ids
    );
    interactive
        .shutdown()
        .await
        .expect("drain reopened composition");
}

#[test]
fn requirement_07_agent_status_is_excluded_from_normal_transcript() {
    let store = Session::in_memory(conversation_id()).expect("store");
    store.initialize(&[]).expect("initialize");
    let accepted_context = store
        .accept_inbound(InboundDraft {
            message_id: Some(MessageId::new("status-1")),
            source: UserSource::Runtime,
            kind: InboundKind::Context(ContextKind::AgentStatus(
                AgentStatusGenerationMetadata::new(fixed_time(), vec![AgentStatusModuleId::Time])
                    .expect("valid Agent Status metadata"),
            )),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "internal status".to_owned(),
            })],
            timestamp: fixed_time(),
            correlation: None,
        })
        .expect("status context acceptance");
    let pending = store.select_pending_batch().unwrap().unwrap();
    assert!(
        pending.for_idle().is_none(),
        "status alone cannot start work"
    );
    assert_eq!(
        store
            .load_transcript_page(None, 10)
            .expect("page before status adoption")
            .entries,
        [] as [rustx_session::TranscriptEntry; 0]
    );
    store
        .adopt_pending_batch(accepted_context.sequence, None)
        .expect("status context adoption");
    store
        .append_canonical(&user_message("visible-1", "visible"))
        .expect("visible message");
    let canonical = store.load_canonical().expect("canonical");
    assert!(
        canonical
            .iter()
            .any(|message| message_id(message).as_str() == "status-1")
    );
    assert_eq!(
        page_message_ids(&store.load_transcript_page(None, 10).expect("page")),
        vec!["visible-1".to_owned()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requirement_11_interaction_audits_page_without_recovering_a_waiter() {
    let root = tempfile::tempdir().expect("root");
    let mut paths = startup(root.path());
    seed_composed_store(&mut paths, &[]).await;
    let store = composed_store(&paths);
    let interaction_id = super::audit_id(&attempt(), 1);
    let mut requested = requested_interaction(&interaction_id);
    requested.conversation_id = store.conversation_id().clone();
    store
        .append_interaction_audit(requested)
        .expect("requested audit");
    let mut settled = settled_interaction(&interaction_id);
    settled.conversation_id = store.conversation_id().clone();
    store
        .append_interaction_audit(settled)
        .expect("settled audit");

    drop(store);

    let runtime = LocalSessionDriver::compose(&(paths).resolve(), &selected_dependencies(&paths))
        .await
        .expect("cold reopen");
    let attachment = runtime
        .host()
        .attach()
        .expect("attach after audit recovery");
    let snapshot = initialized_snapshot(runtime.host());
    assert_eq!(
        snapshot.pending_interactions,
        [] as [rustx::observation::interaction::ViewInteractionHeader; 0]
    );
    assert_eq!(
        snapshot.inbound.pending,
        [] as [rustx::session_view::InboundItemView; 0]
    );
    let page = runtime
        .host()
        .transcript_page(None, 10)
        .expect("historical audit page");
    assert!(matches!(
        page.entries[0].item,
        rustx::observation::transcript::ViewTranscriptItem::InteractionRequested { .. }
    ));
    assert!(matches!(
        page.entries[1].item,
        rustx::observation::transcript::ViewTranscriptItem::InteractionSettled { .. }
    ));
    assert!(matches!(
        runtime
            .host()
            .respond_interaction(
                &InteractionRef::new(
                    ConversationId::new("conv_9add3a87-aac5-73c8-8191-ffa50f4b3d32"),
                    interaction_id,
                ),
                InteractionResponse::Questionnaire {
                    response: QuestionnaireResponse::Submitted(QuestionnaireSubmission {
                        answers: vec![QuestionnaireAnswerEntry {
                            question_index: 0,
                            answer: QuestionnaireAnswer::Option(OptionAnswer { option_index: 0 }),
                        }],
                    }),
                },
            )
            .await,
        Err(rustx::session_view::ViewError::InteractionNotPending { .. })
    ));
    drop(attachment);
}

#[test]
fn interaction_audit_transition_is_the_only_cursor_returning_interaction_path() {
    let store = Session::in_memory(conversation_id()).expect("store");
    store.initialize(&[]).expect("initialize");
    let interaction_id = super::audit_id(&attempt(), 1);
    let requested = requested_interaction(&interaction_id);
    let requested_event_id = requested.event_id.clone();

    assert!(matches!(
        store.append_fixture_event(requested.clone()),
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(
        store
            .read_events(None, 10)
            .expect("Journal after rejected request")
            .events,
        [] as [rustx_events::types::RuntimeEventEnvelope; 0]
    );
    assert_eq!(
        store
            .load_transcript_page(None, 10)
            .expect("transcript after rejected request")
            .entries,
        [] as [rustx_session::TranscriptEntry; 0]
    );

    let (persisted_requested, requested_cursor) = store
        .append_interaction_audit(requested)
        .expect("specialized request transition");
    assert_eq!(persisted_requested.event_id, requested_event_id);
    let requested_page = store
        .load_transcript_page(None, 10)
        .expect("requested transcript page");
    assert_eq!(requested_page.entries.len(), 1);
    assert_eq!(requested_page.entries[0].cursor, requested_cursor);
    assert!(matches!(
        requested_page.entries[0].item,
        TranscriptItem::InteractionRequested { .. }
    ));

    let settled = settled_interaction(&interaction_id);
    assert!(matches!(
        store.append_fixture_event(settled.clone()),
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(
        store
            .read_events(None, 10)
            .expect("Journal after rejected settlement")
            .events
            .len(),
        1
    );
    assert_eq!(
        store
            .load_transcript_page(None, 10)
            .expect("transcript after rejected settlement")
            .entries
            .len(),
        1
    );

    let (persisted_settled, settled_cursor) = store
        .append_interaction_audit(settled)
        .expect("specialized settlement transition");
    assert!(persisted_settled.event_id.as_str().contains("settled"));
    assert!(requested_cursor < settled_cursor);
    let page = store
        .load_transcript_page(None, 10)
        .expect("settled transcript page");
    assert_eq!(
        page.entries
            .iter()
            .map(|entry| entry.cursor)
            .collect::<Vec<_>>(),
        vec![requested_cursor, settled_cursor]
    );
    assert!(matches!(
        page.entries[1].item,
        TranscriptItem::InteractionSettled { .. }
    ));

    assert!(matches!(
        store.append_interaction_audit(requested_interaction(&interaction_id)),
        Err(StoreError::TerminalViolation(_))
    ));
    assert!(matches!(
        store.append_interaction_audit(settled_interaction(&interaction_id)),
        Err(StoreError::TerminalViolation(_))
    ));
    assert_eq!(
        store
            .read_events(None, 10)
            .expect("final Journal")
            .events
            .len(),
        2,
        "the specialized lifecycle remains exactly once"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requirement_12_transcript_paging_preserves_session_view_cursor_invariants() {
    let root = tempfile::tempdir().expect("root");
    let mut paths = startup(root.path());
    seed_composed_store(
        &mut paths,
        &[
            user_message("cursor-1", "one"),
            user_message("cursor-2", "two"),
            user_message("cursor-3", "three"),
        ],
    )
    .await;
    let runtime = LocalSessionDriver::compose(&(paths).resolve(), &selected_dependencies(&paths))
        .await
        .expect("interactive composition");
    let attachment = runtime.host().attach().expect("attach");
    let live_before = runtime
        .host()
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot")
        .1;
    let newest_page = runtime
        .host()
        .transcript_page(None, 2)
        .expect("bounded newest transcript page");
    assert_eq!(
        client_page_message_ids(&newest_page),
        vec!["cursor-2", "cursor-3"]
    );
    let oldest_cursor = newest_page.next_cursor.expect("older page cursor");
    let older = runtime
        .host()
        .transcript_page(Some(oldest_cursor), 2)
        .expect("older transcript page");
    assert_eq!(client_page_message_ids(&older), vec!["cursor-1"]);
    let live_after = runtime
        .host()
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("snapshot")
        .1;
    assert_eq!(live_before, live_after);
    attachment.detach();
    runtime.shutdown().await.expect("drain paging composition");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requirement_14_cold_reopen_keeps_history_and_refreshes_resources() {
    let root = tempfile::tempdir().expect("root");
    let mut paths = startup(root.path());
    let skill = paths.workspace.join(".agents/skills/reopened");
    std::fs::create_dir_all(&skill).expect("skill directory");
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: reopened\ndescription: first\n---\nfirst\n",
    )
    .expect("first skill");
    seed_composed_store(&mut paths, &[user_message("cold-user", "history")]).await;
    let first = LocalSessionDriver::compose(&(paths).resolve(), &selected_dependencies(&paths))
        .await
        .expect("first composition");
    let first_page = first.host().transcript_page(None, 64).expect("first page");
    first
        .shutdown()
        .await
        .expect("join first composition before cold reopen");
    drop(first);

    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: reopened\ndescription: second\n---\nsecond\n",
    )
    .expect("updated skill");
    let second = LocalSessionDriver::compose(&(paths).resolve(), &selected_dependencies(&paths))
        .await
        .expect("cold reopen");
    let second_page = second
        .host()
        .transcript_page(None, 64)
        .expect("reopened page");
    assert_eq!(first_page, second_page);
    let reopened_capabilities = second.capability().current_snapshot().skills().clone();
    let reopened_skill = reopened_capabilities
        .catalog_entries()
        .iter()
        .find(|entry| entry.name == "reopened")
        .expect("reopened Skill is discovered");
    assert_eq!(reopened_skill.description, "second");
    second.shutdown().await.expect("drain reopened composition");
}

#[test]
fn requirement_15_old_request_snapshot_reconstructs_old_system_bytes() {
    let store = Session::in_memory(conversation_id()).expect("store");
    store
        .initialize(&[user_message("snapshot-user", "history")])
        .expect("initialize");
    let head = store.load_head().expect("head");
    let mut snapshot = RequestSnapshot::new(
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        RequestIdentity {
            attempt_id: attempt(),
            turn: TurnId::new("1"),
            retry_number: 0,
        },
        rustx_model::context::resources::LedgerFrontier((head.revision).get()),
        "old frozen System bytes".to_owned(),
        Vec::new(),
        RuntimeResourceRevision::new(1),
        ModelInvocationConfig {
            replay_binding: Some("test-binding".into()),
            model: "old-model".to_owned(),
            protocol: ModelProtocol::OpenAiChatCompletions,
            max_output_tokens: 64,
            request_params: RequestParams::new(),
            capabilities: ModelCapabilities::text_only(),
            compat: ModelCompat::default(),
        },
        1024,
        None,
        Vec::new(),
        CapabilityRevision::new(1),
        ContextGeneration {
            id: 1,
            contributors: Vec::new(),
        },
        None,
        Vec::new(),
    );
    crate::freeze_request(&store, &mut snapshot);
    store.open_request_turn(&snapshot).unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, fixed_time())
        .expect("old request start");
    store
        .append_canonical(&user_message("new-history", "later"))
        .expect("later history");

    let loaded = store
        .load_request_snapshot(&snapshot.request_id)
        .expect("snapshot");
    assert_eq!(loaded.effective_system_prompt, "old frozen System bytes");
    assert_eq!(
        loaded.runtime_resource_revision,
        RuntimeResourceRevision::new(1)
    );
    assert!(
        !store
            .load_transcript_page(None, 10)
            .expect("transcript")
            .entries
            .iter()
            .any(|entry| serde_json::to_string(&entry.item)
                .expect("item JSON")
                .contains("old frozen System bytes"))
    );
}

#[test]
fn requirement_16_read_tool_result_is_pageable_after_source_disappears() {
    let directory = tempfile::tempdir().expect("workspace");
    let skill = directory.path().join(".agents/skills/read/SKILL.md");
    std::fs::create_dir_all(skill.parent().expect("skill parent")).expect("skill directory");
    std::fs::write(&skill, "old skill body").expect("skill body");

    let store = Session::in_memory(conversation_id()).expect("store");
    store.initialize(&[]).expect("initialize");
    store
        .append_canonical(&assistant_with_call(
            "assistant-read",
            tool_call("call-read"),
        ))
        .expect("Assistant call");
    store
        .append_canonical(&tool_result(
            "tool-result-read",
            "call-read",
            "old skill body",
        ))
        .expect("ToolResult");
    std::fs::remove_file(skill).expect("remove source file");

    let page = store.load_transcript_page(None, 10).expect("page by value");
    let result = page.entries.iter().find_map(|entry| match &entry.item {
        TranscriptItem::Message {
            message: MessageBlock::Tool(tool),
        } => Some(tool),
        TranscriptItem::Message { .. }
        | TranscriptItem::InteractionRequested { .. }
        | TranscriptItem::InteractionSettled { .. }
        | TranscriptItem::ConfigurationApplied { .. }
        | TranscriptItem::AttemptTerminal { .. }
        | TranscriptItem::WorkflowDelivery { .. }
        | TranscriptItem::InheritedTurn { .. } => None,
    });
    let result = result.expect("ToolResult remains in transcript");
    assert!(result.result.content.iter().any(|content| {
        matches!(content, ToolResultContent::Text(text) if text.text == "old skill body")
    }));
    assert!(result.result.managed_output.is_some());
}

#[test]
fn transcript_cursor_is_a_stable_exclusive_position() {
    let cursor = TranscriptCursor::new(42);
    assert_eq!(cursor.get(), 42);
    assert_eq!(cursor.to_string(), "42");
}

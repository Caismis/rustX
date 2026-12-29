use super::*;
use rustx::local_runtime::search::{CatchUpBudget, CatchUpStatus};
use rustx::message::types::{
    AssistantContentBlock, AssistantMessageBlock, InboundKind, UserMessageBlock, UserSource,
};
use rustx::model::ModelInputMessage;
use rustx::runtime::identity::MessageId;

const RECALL_ERROR_CODE: &str = "ERR_WAL_CHECKPOINT_9042";
const RECALL_IMPLICIT_PROMPT: &str = "optimize recover_existing";
const RECALL_FALLBACK_PROMPT: &str = "Please check what we discussed before.";
const RECALL_CODE_MODE_PROMPT: &str = "optimize recover_existing current_turn_secret_763";
const RECALL_OTHER_SESSION_MARKER: &str = "OTHER_SESSION_SECRET_9999";

fn user_msg(index: usize, text: String) -> MessageBlock {
    MessageBlock::User(UserMessageBlock {
        id: MessageId::new(format!("msg_018f0000-0000-7000-8000-{index:012x}")),
        content: vec![UserContentBlock::Text(TextBlock { text })],
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(chrono::Utc::now()),
    })
}

fn assistant_msg(index: usize, text: String) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        id: MessageId::new(format!("msg_018f0000-0000-7000-8000-{index:012x}")),
        aborted: false,
        content: vec![AssistantContentBlock::Text(TextBlock { text })],
    })
}

fn recall_history() -> Vec<MessageBlock> {
    let mut history = vec![
        user_msg(1, "Investigate the wal_sync.rs failure path.".to_owned()),
        assistant_msg(
            2,
            format!(
                "Confirmed {RECALL_ERROR_CODE} inside recover_existing in wal_sync.rs during checkpoint flush."
            ),
        ),
        user_msg(3, "Acknowledge the finding.".to_owned()),
        assistant_msg(4, "Saved investigation notes for follow-up.".to_owned()),
    ];
    for idx in 5..25 {
        history.push(user_msg(
            idx,
            format!(
                "Recorded routine module check {idx} covering parser alignment, buffer sizing, and retry backoff diagnostics."
            ),
        ));
    }
    history.push(user_msg(
        25,
        format!("retained-tail {}", "x".repeat(90_000)),
    ));
    history
}

fn prime_search_index(driver: &Driver) {
    let scope = driver
        .store
        .capture_history_scope()
        .expect("capture history scope");
    let outcome = driver
        .sessions
        .search_index()
        .catch_up_lineage(&driver.access.session.id, &scope, CatchUpBudget::default())
        .expect("prime search index");
    assert_eq!(outcome.status, CatchUpStatus::Complete, "{outcome:?}");
}

fn assert_no_pointers_in_canonical_or_system(
    driver: &Driver,
    reconstructed: &rustx::model::ModelRequest,
) {
    assert!(
        !reconstructed
            .effective_system_prompt
            .contains("<conversation-recall-pointers>"),
        "recall pointers must never enter effective_system_prompt"
    );
    let canonical_json =
        serde_json::to_string(&driver.canonical_history()).expect("serialize canonical history");
    assert!(
        !canonical_json.contains("<conversation-recall-pointers>"),
        "recall pointers must never be written to canonical history"
    );
}

fn assert_pointers_in_request_only(
    reconstructed: &rustx::model::ModelRequest,
    expect_present: bool,
) {
    let request_only_has_pointers = reconstructed.messages.iter().any(|message| {
        matches!(
            message,
            ModelInputMessage::RequestOnly(
                rustx::model::RequestOnlyModelContext::RuntimeFeedback { text }
            ) if text.contains("<conversation-recall-pointers>")
        )
    });
    assert_eq!(
        request_only_has_pointers, expect_present,
        "unexpected request-only recall pointer state"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recall_with_strategy_b_pointers_recovers_exact_error() {
    let Some(emulator) = ProviderEmulator::start("conversation_recall_with_pointers").await else {
        return;
    };
    let setup = Setup {
        initial_history: recall_history(),
        auxiliary: Some(format!("emulator/{SUMMARY_MODEL}")),
        ..Setup::new(&format!("emulator/{CHAT_MODEL}"))
    };
    let driver = Driver::start(&emulator, &setup).await;
    driver.compact_context().await.expect("manual compaction");
    prime_search_index(&driver);

    driver.submit(RECALL_IMPLICIT_PROMPT);
    let (_, outcome) = driver.settle().await;
    if !matches!(outcome, RuntimeClientOutcome::Completed { .. }) {
        emulator.finish().await;
        panic!("{outcome:?}");
    }
    let requests = emulator.requests().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["model"], SUMMARY_MODEL);
    assert_eq!(requests[1]["model"], CHAT_MODEL);
    assert_eq!(requests[2]["model"], CHAT_MODEL);
    assert!(body_text(&requests[1]).contains("<conversation-recall-pointers>"));
    assert!(
        driver
            .committed_assistant_text()
            .contains(RECALL_ERROR_CODE)
    );

    await_history_len(&driver, 2).await;
    let snapshots = crate::common::request_snapshots(&driver.request_history());
    let primary = driver.reconstruct_request(&snapshots[0].identity).unwrap();
    assert_no_pointers_in_canonical_or_system(&driver, &primary);
    assert_pointers_in_request_only(&primary, true);
    assert!(
        primary
            .effective_system_prompt
            .contains("tools.conversation_search")
            && primary
                .effective_system_prompt
                .contains("tools.conversation_read")
    );
    emulator.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recall_without_pointers_recovers_via_validated_cues() {
    let Some(emulator) = ProviderEmulator::start("conversation_recall_cue_fallback").await else {
        return;
    };
    let setup = Setup {
        initial_history: recall_history(),
        auxiliary: Some(format!("emulator/{SUMMARY_MODEL}")),
        ..Setup::new(&format!("emulator/{CHAT_MODEL}"))
    };
    let driver = Driver::start(&emulator, &setup).await;
    driver.compact_context().await.expect("manual compaction");
    prime_search_index(&driver);

    driver.submit(RECALL_FALLBACK_PROMPT);
    let (_, outcome) = driver.settle().await;
    if !matches!(outcome, RuntimeClientOutcome::Completed { .. }) {
        emulator.finish().await;
        panic!("{outcome:?}");
    }
    let requests = emulator.requests().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["model"], SUMMARY_MODEL);
    assert!(!body_text(&requests[1]).contains("<conversation-recall-pointers>"));
    assert!(body_text(&requests[1]).contains("## Retrieval Cues"));
    assert!(
        driver
            .committed_assistant_text()
            .contains(RECALL_ERROR_CODE)
    );

    await_history_len(&driver, 2).await;
    let snapshots = crate::common::request_snapshots(&driver.request_history());
    let primary = driver.reconstruct_request(&snapshots[0].identity).unwrap();
    assert_no_pointers_in_canonical_or_system(&driver, &primary);
    assert_pointers_in_request_only(&primary, false);
    emulator.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn code_mode_recall_enforces_lineage_scope_and_current_input_exclusion() {
    let Some(emulator) = ProviderEmulator::start("conversation_recall_code_mode").await else {
        return;
    };
    let setup = Setup {
        initial_history: recall_history(),
        auxiliary: Some(format!("emulator/{SUMMARY_MODEL}")),
        ..Setup::new(&format!("emulator/{CHAT_MODEL}"))
    };
    let driver = Driver::start(&emulator, &setup).await;

    // Seed and index a separate session so cross-session isolation is verified through codemode.
    let other_paths = LaunchFixture {
        config: driver.root.path().join("rustx.toml"),
        startup_session: rustx::local_runtime::StartupSession::Empty,
        workspace: driver.root.path().join("workspace"),
        runtime_root: driver.root.path().join("private"),
    };
    let other_env = HostEnvironment::from_paths(
        other_paths.workspace.clone(),
        driver.root.path().join(".test-host"),
    )
    .expect("other host environment");
    let (_, other_input) = other_paths
        .request()
        .session_input(&other_env)
        .expect("other session input");
    let other_session = driver
        .sessions
        .create_session(SessionPersistentState::from_input(&other_input))
        .await
        .expect("other session")
        .session;
    let other_access = driver
        .sessions
        .acquire_session(&other_session.id, None)
        .await
        .expect("other access");
    let other_store = SqliteConversationStore::open(
        other_access.node.conversation_id.clone(),
        &other_access.database_path,
    )
    .expect("other store");
    other_store
        .append_canonical_batch(&[user_msg(
            100,
            format!("Unrelated session note {RECALL_OTHER_SESSION_MARKER}"),
        )])
        .expect("seed other session");
    let other_scope = other_store
        .capture_history_scope()
        .expect("other history scope");
    let other_index = driver
        .sessions
        .search_index()
        .catch_up_lineage(&other_session.id, &other_scope, CatchUpBudget::default())
        .expect("index other session");
    assert_eq!(other_index.status, CatchUpStatus::Complete);

    driver.compact_context().await.expect("manual compaction");
    prime_search_index(&driver);

    driver.submit(RECALL_CODE_MODE_PROMPT);
    let (_, outcome) = driver.settle().await;
    if !matches!(outcome, RuntimeClientOutcome::Completed { .. }) {
        emulator.finish().await;
        panic!("{outcome:?}");
    }
    let requests = emulator.requests().await;
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0]["model"], SUMMARY_MODEL);
    assert!(body_text(&requests[1]).contains("tools.conversation_read"));
    assert!(body_text(&requests[1]).contains("tools.conversation_search"));
    assert!(
        driver
            .committed_assistant_text()
            .contains(RECALL_ERROR_CODE)
    );

    await_history_len(&driver, 3).await;
    let snapshots = crate::common::request_snapshots(&driver.request_history());
    let primary = driver.reconstruct_request(&snapshots[0].identity).unwrap();
    assert_no_pointers_in_canonical_or_system(&driver, &primary);
    assert_pointers_in_request_only(&primary, true);
    assert!(
        primary
            .effective_system_prompt
            .contains("tools.conversation_search")
            && primary
                .effective_system_prompt
                .contains("tools.conversation_read")
    );
    emulator.finish().await;
}

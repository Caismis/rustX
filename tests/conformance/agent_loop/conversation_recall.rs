use super::*;
use rustx::local_runtime::search::{CatchUpBudget, CatchUpStatus, SearchIndexStore};
use rustx::runtime::identity::MessageId;
use rustx_model::input::ModelInputMessage;
use rustx_transcript::message::types::{
    AssistantContentBlock, AssistantMessageBlock, InboundKind, UserMessageBlock, UserSource,
};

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
    reconstructed: &rustx_model::types::ModelRequest,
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
    reconstructed: &rustx_model::types::ModelRequest,
    expect_present: bool,
) {
    let request_only_has_pointers = reconstructed.messages.iter().any(|message| {
        matches!(
            message,
            ModelInputMessage::RequestOnly(
                rustx_model::input::RequestOnlyModelContext::RuntimeFeedback { text }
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
    replay_recall(RecallCase::Pointers).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recall_without_pointers_recovers_via_validated_cues() {
    replay_recall(RecallCase::Cues).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recall_with_a_missing_index_recovers_the_same_original() {
    replay_recall(RecallCase::MissingIndex).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn locked_index_does_not_block_recovery_of_the_original() {
    replay_recall(RecallCase::LockedIndex).await;
}

enum RecallCase {
    Pointers,
    Cues,
    MissingIndex,
    LockedIndex,
}

async fn replay_recall(case: RecallCase) {
    use RecallCase::{Cues, LockedIndex, MissingIndex, Pointers};
    let (scenario, prompt) = match case {
        Pointers => ("conversation_recall_with_pointers", RECALL_IMPLICIT_PROMPT),
        Cues => ("conversation_recall_cue_fallback", RECALL_FALLBACK_PROMPT),
        MissingIndex => ("conversation_recall_missing_index", RECALL_IMPLICIT_PROMPT),
        LockedIndex => ("conversation_recall_locked_index", RECALL_IMPLICIT_PROMPT),
    };
    let expect_pointers = matches!(case, Pointers);
    let Some(emulator) = ProviderEmulator::start(scenario).await else {
        return;
    };
    let setup = Setup {
        initial_history: recall_history(),
        auxiliary: Some(format!("emulator/{SUMMARY_MODEL}")),
        ..Setup::new(&format!("emulator/{CHAT_MODEL}"))
    };
    let root = tempfile::tempdir().unwrap();
    let search = root.path().join("private/search");
    let blocker = match case {
        Pointers | Cues => None,
        MissingIndex => {
            std::fs::create_dir(search.parent().unwrap()).unwrap();
            std::fs::write(search, b"offline").unwrap();
            None
        }
        LockedIndex => {
            let path = search.join("index.sqlite");
            drop(SearchIndexStore::open_or_create(&path).unwrap());
            let connection = rusqlite::Connection::open(path).unwrap();
            connection
                .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE")
                .unwrap();
            Some(connection)
        }
    };
    let driver = Driver::start_in(root, &emulator, &setup).await;
    driver.compact_context().await.expect("manual compaction");
    if matches!(case, Pointers | Cues) {
        prime_search_index(&driver);
    }
    let path = driver.sessions.search_index().index_path().to_owned();
    assert_eq!(path.exists(), !matches!(case, MissingIndex));

    #[cfg(feature = "test-support")]
    let _ = rustx::context::recall::measurement::take();
    #[cfg(feature = "test-support")]
    let started = std::time::Instant::now();
    driver.submit(prompt);
    let (_, outcome) = driver.settle().await;
    #[cfg(feature = "test-support")]
    let elapsed = started.elapsed();
    #[cfg(feature = "test-support")]
    let [histories, scopes, lookups] = rustx::context::recall::measurement::take();
    if !matches!(outcome, ViewOutcome::Completed { .. }) {
        emulator.finish().await;
        panic!("{outcome:?}");
    }
    assert_eq!(path.exists(), !matches!(case, MissingIndex));
    if let Some(connection) = blocker {
        assert!(!connection.is_autocommit());
        drop(connection);
        SearchIndexStore::open_readonly(&path).unwrap();
    }
    let requests = emulator.requests().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["model"], SUMMARY_MODEL);
    assert_eq!(requests[1]["model"], CHAT_MODEL);
    assert_eq!(requests[2]["model"], CHAT_MODEL);
    let input = body_text(&requests[1]);
    assert_eq!(
        input.contains("<conversation-recall-pointers>"),
        expect_pointers
    );
    assert!(input.contains("## Retrieval Cues") && input.contains(prompt));
    assert!(
        driver
            .committed_assistant_text()
            .contains(RECALL_ERROR_CODE)
    );

    await_history_len(&driver, 2).await;
    let snapshots = crate::common::request_snapshots(&driver.request_history());
    let primary = driver.reconstruct_request(&snapshots[0].identity).unwrap();
    assert_no_pointers_in_canonical_or_system(&driver, &primary);
    assert_pointers_in_request_only(&primary, expect_pointers);
    let tokens: u64 = primary
        .messages
        .iter()
        .filter_map(|message| match message {
            ModelInputMessage::RequestOnly(
                rustx_model::input::RequestOnlyModelContext::RuntimeFeedback { text },
            ) if text.contains("<conversation-recall-pointers>") => Some(
                rustx_session::context_resources::bytes_to_tokens(text.len() as u64),
            ),
            _ => None,
        })
        .sum();
    assert!(tokens <= 400 && (tokens > 0) == expect_pointers);
    #[cfg(feature = "test-support")]
    println!(
        "recall_wire {}",
        serde_json::json!({
            "scenario":scenario, "wall_ns":elapsed.as_nanos(), "pointer_tokens":tokens,
            "requests":requests.len(), "histories":histories, "scopes":scopes, "lookups":lookups,
        })
    );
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
    let other_store = Session::open(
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
    if !matches!(outcome, ViewOutcome::Completed { .. }) {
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

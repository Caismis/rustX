//! Code Mode commits private snapshots in the canonical Tool transaction.

use crate::sqlite::test_support::{
    envelope, response_complete, response_start, store, success_result,
};
use crate::{
    CanonicalStore, CodeModeStore, CodeModeStoreCommit, ConversationStore, ConversationStoreError,
    JournalStore, LineageSeed, ProjectionStore, SqliteConversationStore, ToolCompletion,
    ToolRoundHandover,
};
use rustx_types::events::types::RuntimeEvent;
use rustx_types::message::types::{
    AssistantContentBlock, AssistantMessageBlock, ContentBlockIndex, MessageBlock,
    ToolCallOccurrenceRef, ToolMessageBlock,
};
use rustx_types::runtime::identity::{ConversationId, MessageId, ToolCallId, ToolId, TurnId};
use rustx_types::tools::types::{ToolCall, ToolExecutionStatus};
use serde_json::json;

fn script(
    store: &SqliteConversationStore,
    name: &str,
    snapshot: CodeModeStore,
    fail_commit: bool,
) -> Result<(), ConversationStoreError> {
    let attempt = response_start(store, name);
    let event = |suffix: &str, event| {
        let mut fact = envelope(
            store.conversation_id(),
            &format!("{name}-{suffix}"),
            Some(attempt.clone()),
            event,
        );
        fact.turn_id = Some(TurnId::new("1"));
        fact
    };
    store.append_event(event("turn", RuntimeEvent::TurnStarted))?;
    let call = ToolCall {
        id: ToolCallId::new(format!("call-{name}")),
        tool_id: ToolId::new(rustx_types::tools::types::CODE_MODE_TOOL_ID),
        name: "codemode".into(),
        arguments: json!({"code": "return 1"}),
        arguments_error: None,
    };
    let assistant = MessageId::new(format!("assistant-{name}"));
    let owner = ToolCallOccurrenceRef::new(assistant.clone(), ContentBlockIndex::new(0));
    store.append_canonical_with_event(
        &MessageBlock::Assistant(AssistantMessageBlock {
            id: assistant.clone(),
            aborted: false,
            content: vec![AssistantContentBlock::ToolCall(call.clone())],
        }),
        event(
            "proposal",
            RuntimeEvent::AssistantMessageCommitted {
                message_id: assistant,
                aborted: false,
            },
        ),
    )?;
    store.append_event(event(
        "started",
        RuntimeEvent::ToolExecutionStarted {
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
        },
    ))?;
    let result = std::sync::Arc::new(success_result("Script completed"));
    let message = MessageBlock::Tool(ToolMessageBlock {
        id: MessageId::new(format!("result-{name}")),
        occurrence: owner.clone(),
        tool_call_id: call.id.clone(),
        tool_id: call.tool_id.clone(),
        result: result.clone(),
    });
    let committed = event(
        "result",
        RuntimeEvent::ToolMessageCommitted {
            message_id: message.id().clone(),
            tool_call_id: call.id.clone(),
        },
    );
    let handover = ToolRoundHandover {
        completions: vec![ToolCompletion {
            facts: vec![],
            completed: event(
                "completed",
                RuntimeEvent::ToolExecutionCompleted {
                    tool_call_id: call.id,
                    tool_id: call.tool_id,
                    result,
                },
            ),
        }],
        code_mode_store: Some(CodeModeStoreCommit { owner, snapshot }),
        turn_completed: event("turn-end", RuntimeEvent::TurnCompleted),
        next_turn: None,
    };
    if fail_commit {
        store.arm_fail_event_times(1);
    }
    store.commit_tool_result_batch(
        &[message],
        &[committed],
        crate::hooks::ToolBatchHooks::None,
        Some(handover),
    )?;
    response_complete(store, &attempt);
    Ok(())
}

#[test]
fn reopen_and_forks_retain_only_their_own_prefix() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let id = ConversationId::generate();
    let parent = SqliteConversationStore::open(id.clone(), &path).unwrap();
    parent.initialize(&[]).unwrap();
    let mut snapshot = parent.code_mode_store().unwrap();
    snapshot
        .values
        .insert("private-key".into(), json!([false, null, {"key": 42}]));
    script(&parent, "first", snapshot, false).unwrap();
    let first = parent.code_mode_store().unwrap();
    assert_eq!(
        first.values["private-key"],
        json!([false, null, {"key": 42}])
    );
    assert!(first.position.is_some());
    drop(parent);
    let parent = SqliteConversationStore::open(id, &path).unwrap();
    assert_eq!(parent.code_mode_store().unwrap(), first);
    let mut deleted = parent.code_mode_store().unwrap();
    deleted.values.clear();
    script(&parent, "second", deleted, false).unwrap();
    assert!(parent.code_mode_store().unwrap().values.is_empty());
    let history = parent
        .read_lineage_cut(parent.load_head().unwrap().revision)
        .unwrap();
    assert!(
        !serde_json::to_string(&history.canonical)
            .unwrap()
            .contains("private-key")
    );
    let child = ConversationId::generate();
    SqliteConversationStore::create_fork(&path, &child, &history, 2).unwrap();
    let branch = SqliteConversationStore::open_bound_existing(
        child,
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    assert_eq!(branch.code_mode_store().unwrap(), first);
    let mut changed = branch.code_mode_store().unwrap();
    changed.values.insert("private-key".into(), json!("branch"));
    script(&branch, "third", changed, false).unwrap();
    assert_eq!(
        branch.code_mode_store().unwrap().values["private-key"],
        json!("branch")
    );
    assert!(parent.code_mode_store().unwrap().values.is_empty());

    // Independent Session forks copy canonical entries under fresh identities.
    let seed = crate::lineage_remap::remap_seed(
        &ConversationId::generate(),
        &history.canonical[..2],
        &history.surface_history[..2],
        &[],
        &[],
        &[],
    )
    .unwrap()
    .with_code_mode_history(&history.code_mode_history)
    .unwrap();
    let copy = store();
    copy.initialize_lineage(&seed).unwrap();
    assert_eq!(copy.code_mode_store().unwrap().values, first.values);
    let empty = LineageSeed::history(vec![])
        .with_code_mode_history(&history.code_mode_history)
        .unwrap();
    assert_eq!(
        empty.code_mode_history(),
        &crate::CodeModeStoreHistory::default()
    );
}

#[test]
fn stale_snapshot_cannot_replace_a_newer_commit() {
    let store = store();
    store.initialize(&[]).unwrap();
    let mut stale = store.code_mode_store().unwrap();
    stale.values.insert("stale".into(), json!(true));
    let mut current = store.code_mode_store().unwrap();
    current.values.insert("current".into(), json!(true));
    script(&store, "current", current, false).unwrap();
    let committed = store.code_mode_store().unwrap();
    let error = script(&store, "stale", stale, false).unwrap_err();
    assert!(error.to_string().contains("store changed"), "{error}");
    assert_eq!(store.code_mode_store().unwrap(), committed);
    assert_eq!(store.load_canonical().unwrap().len(), 3);
}

#[test]
fn failed_commit_rolls_back_success_and_recovery_does_not_replay_the_script() {
    let store = store();
    store.initialize(&[]).unwrap();
    let mut staged = CodeModeStore::default();
    staged.values.insert("lost".into(), json!(true));
    let error = script(&store, "failed", staged, true).unwrap_err();
    assert!(error.to_string().contains("fault injected"), "{error}");
    assert_eq!(store.code_mode_store().unwrap(), CodeModeStore::default());
    assert!(
        !store
            .read_events(None, 32)
            .unwrap()
            .events
            .iter()
            .any(|event| { matches!(event.event, RuntimeEvent::ToolExecutionCompleted { .. }) })
    );
    for _ in 0..2 {
        crate::recovery::recover(&store, &rustx_types::runtime::types::SystemClock).unwrap();
        let ledger = store.load_canonical().unwrap();
        assert_eq!(ledger.len(), 2);
        assert!(matches!(&ledger[1], MessageBlock::Tool(tool)
            if matches!(&tool.result.status, ToolExecutionStatus::OutcomeUnknown { detail }
                if detail.contains("Store changes were discarded") && detail.contains("External actions"))));
        assert_eq!(store.code_mode_store().unwrap(), CodeModeStore::default());
    }
}

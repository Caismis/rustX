//! Canonical ledger, surface, and transcript regressions of the SQLite store.

use crate::sqlite::test_support::*;
use crate::sqlite::*;
use crate::{CanonicalStore, InboxStore, JournalStore, ObservationStore, ProjectionStore};
use crate::{ConversationStoreError, InboundDraft};
use rustx_conversation::ConversationState;
use rustx_types::message::content::TextBlock;
use rustx_types::message::types::{
    AssistantContentBlock, InboundKind, MessageBlock, UserMessageBlock, UserSource,
};
use rustx_types::message::types::{AssistantMessageBlock, ToolMessageBlock};
use rustx_types::runtime::identity::{ConversationId, MessageId, ToolCallId, ToolId};
use rustx_types::tools::types::{ToolCall, ToolExecutionResult, ToolExecutionStatus};
use std::sync::Arc;

mod append_head;
mod code_mode_store;
mod initialization_state;
mod layout;
mod surface_identity;

#[test]
fn snapshot_transcript_excludes_later_tool_results() {
    use rustx_types::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
    let store = store();
    let call = ToolCall {
        id: ToolCallId::new("call-1"),
        tool_id: ToolId::new("tool-bash"),
        name: "bash".into(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let owner = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("a"),
        content: vec![
            AssistantContentBlock::Text(TextBlock {
                text: "thinking".into(),
            }),
            AssistantContentBlock::ToolCall(call.clone()),
        ],
    });
    store.initialize(&[owner]).unwrap();
    let valid = ToolMessageBlock {
        id: MessageId::new("result"),
        occurrence: ToolCallOccurrenceRef::new(MessageId::new("a"), ContentBlockIndex::new(1)),
        tool_call_id: call.id,
        tool_id: call.tool_id,
        result: ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: vec![],
            duration_ms: 0,
            exit_code: None,
            artifacts: vec![],
            truncation: None,
            workflow: None,
            managed_output: None,
        }
        .into(),
    };
    let cut = crate::TranscriptSnapshotCut {
        bootstrap_through: store.load_transcript_page(None, 1).unwrap().entries[0]
            .cursor
            .get(),
        journal_through: 0,
        messages: vec![MessageId::new("a")],
        pending: Vec::new(),
    };
    store
        .append_canonical(&MessageBlock::Tool(valid.clone()))
        .unwrap();
    let historical = store.load_transcript_snapshot(&cut).unwrap();
    assert_eq!(historical.entries.len(), 1);
    assert!(
        historical.entries[0].tool_calls[0].result.is_none(),
        "later Tool association cannot enter captured membership"
    );
}

#[test]
fn canonical_tool_results_validate_exact_ownership_and_roll_back() {
    use rustx_types::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
    let store = store();
    let call = ToolCall {
        id: ToolCallId::new("call-1"),
        tool_id: ToolId::new("tool-bash"),
        name: "bash".into(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let owner = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("a"),
        content: vec![
            AssistantContentBlock::Text(TextBlock {
                text: "thinking".into(),
            }),
            AssistantContentBlock::ToolCall(call.clone()),
        ],
    });
    store.initialize(&[owner]).unwrap();
    let valid = ToolMessageBlock {
        id: MessageId::new("result"),
        occurrence: ToolCallOccurrenceRef::new(MessageId::new("a"), ContentBlockIndex::new(1)),
        tool_call_id: call.id,
        tool_id: call.tool_id,
        result: ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Success,
            content: vec![],
            duration_ms: 0,
            exit_code: None,
            artifacts: vec![],
            truncation: None,
            workflow: None,
            managed_output: None,
        }
        .into(),
    };
    let mut missing = valid.clone();
    missing.occurrence.assistant_message_id = MessageId::new("missing");
    let mut text = valid.clone();
    text.occurrence.block_index = ContentBlockIndex::new(0);
    let mut outside = valid.clone();
    outside.occurrence.block_index = ContentBlockIndex::new(2);
    let mut wrong_call = valid.clone();
    wrong_call.tool_call_id = ToolCallId::new("wrong");
    let mut wrong_tool = valid.clone();
    wrong_tool.tool_id = ToolId::new("wrong");
    for invalid in [missing, text, outside, wrong_call, wrong_tool] {
        assert!(
            store
                .append_canonical(&MessageBlock::Tool(invalid))
                .is_err()
        );
        assert_eq!(
            store.load_canonical().unwrap().len(),
            1,
            "failed result leaves no ledger row"
        );
        assert!(
            store.load_transcript_page(None, 1).unwrap().entries[0].tool_calls[0]
                .result
                .is_none()
        );
    }
    store
        .append_canonical(&MessageBlock::Tool(valid.clone()))
        .unwrap();
    let mut duplicate = valid.clone();
    duplicate.id = MessageId::new("duplicate");
    assert!(
        store
            .append_canonical(&MessageBlock::Tool(duplicate))
            .is_err()
    );
    let second = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("b"),
        content: vec![AssistantContentBlock::ToolCall(ToolCall {
            id: valid.tool_call_id.clone(),
            tool_id: valid.tool_id.clone(),
            name: "bash".into(),
            arguments: serde_json::json!({}),
            arguments_error: None,
        })],
    });
    store.append_canonical(&second).unwrap();
    let mut reused = valid;
    reused.occurrence = ToolCallOccurrenceRef::new(MessageId::new("b"), ContentBlockIndex::new(0));
    assert!(store.append_canonical(&MessageBlock::Tool(reused)).is_err());
    assert_eq!(store.load_canonical().unwrap().len(), 3);
    assert!(
        store.load_transcript_page(None, 1).unwrap().entries[0].tool_calls[0]
            .result
            .is_none()
    );
}

#[test]
fn transcript_tool_reads_seek_occurrences_and_result_message_indexes() {
    let store = store();
    let connection = store.conn.lock().unwrap();
    let plan = connection
        .prepare(&format!(
            "EXPLAIN QUERY PLAN {}",
            super::tools::RESULT_POSITION
        ))
        .unwrap()
        .query_map(rusqlite::params!["assistant", 0], |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.contains("SEARCH entries USING INDEX entries_tool_result_idx"),
        "{plan}"
    );
    assert!(
        !plan.contains("SCAN ") && !plan.contains("TEMP B-TREE"),
        "{plan}"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn transcript_tool_lineage_seed_keeps_retired_reused_call_occurrences() {
    let call = ToolCall {
        id: ToolCallId::new("call-1"),
        tool_id: ToolId::new("tool-bash"),
        name: "bash".into(),
        arguments: serde_json::json!({}),
        arguments_error: None,
    };
    let assistant = |id| {
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new(id),
            content: vec![AssistantContentBlock::ToolCall(call.clone())],
        })
    };
    let result = |id, owner: &str, text: &str| {
        MessageBlock::Tool(ToolMessageBlock {
            occurrence: rustx_types::message::types::ToolCallOccurrenceRef::new(
                rustx_types::runtime::identity::MessageId::new(owner),
                rustx_types::message::types::ContentBlockIndex::new(0),
            ),
            id: MessageId::new(id),
            tool_call_id: call.id.clone(),
            tool_id: call.tool_id.clone(),
            result: ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: vec![rustx_types::tools::types::ToolResultContent::Text(
                    rustx_types::message::content::TextBlock { text: text.into() },
                )],
                duration_ms: 1,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        })
    };
    let canonical = vec![assistant("a"), result("ra", "a", "old-result")];
    let store = store();
    store.initialize(&canonical).unwrap();
    store
        .commit_projection(crate::sqlite::test_support::checkpoint_commit_fixture(
            &store,
            crate::sqlite::test_support::checkpoint_fixture(&store, "P1", 2, "retired A"),
            None,
        ))
        .unwrap();
    store.append_canonical(&assistant("b")).unwrap();
    let unresolved = crate::observation::transcript::transcript_page_view(
        store.load_transcript_page(None, 1).unwrap(),
    )
    .unwrap();
    let current = &unresolved.entries[0].tool_calls[0];
    assert_eq!(current.message_id, Some(MessageId::new("b")));
    assert!(matches!(
        current.state,
        crate::observation::tool::ForegroundToolState::Assembled { .. }
    ));
    assert!(
        !serde_json::to_string(current)
            .unwrap()
            .contains("old-result")
    );
    store
        .append_canonical(&result("rb", "b", "new-result"))
        .unwrap();
    let page = store.load_transcript_page(None, 10).unwrap();
    let tools: Vec<_> = page
        .entries
        .iter()
        .flat_map(|entry| &entry.tool_calls)
        .collect();
    assert_eq!(tools.len(), 2);
    for (tool, owner, text) in [(tools[0], "a", "old-result"), (tools[1], "b", "new-result")] {
        assert_eq!(tool.message_id, MessageId::new(owner));
        assert_eq!(
            tool.result.as_ref().unwrap().content,
            vec![rustx_types::tools::types::ToolResultContent::Text(
                rustx_types::message::content::TextBlock { text: text.into() }
            )]
        );
    }
}

#[test]
fn agent_transcript_tools_resolve_native_results_across_page_boundaries() {
    let store = store();
    store.initialize(&[user_message("u", "Run")]).unwrap();
    let calls = ["first", "second"].map(|id| ToolCall {
        id: ToolCallId::new(id),
        tool_id: ToolId::new("tool-bash"),
        name: "bash".into(),
        arguments: serde_json::json!({"command": id}),
        arguments_error: None,
    });
    store
        .append_canonical(&MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new("assistant"),
            content: calls
                .iter()
                .cloned()
                .map(AssistantContentBlock::ToolCall)
                .collect(),
        }))
        .unwrap();
    let before = store.load_transcript_page(None, 1).unwrap();
    assert_eq!(before.entries[0].tool_calls.len(), 2);
    assert!(
        before.entries[0]
            .tool_calls
            .iter()
            .all(|tool| tool.result.is_none())
    );
    let unresolved = crate::observation::transcript::transcript_page_view(before.clone()).unwrap();
    for (index, tool) in unresolved.entries[0].tool_calls.iter().enumerate() {
        assert_eq!(tool.message_id, Some(MessageId::new("assistant")));
        assert_eq!(tool.block_index.get() as usize, index);
        assert!(matches!(
            tool.state,
            crate::observation::tool::ForegroundToolState::Assembled { .. }
        ));
    }
    for (index, call) in calls.iter().enumerate().rev() {
        store
            .append_canonical(&MessageBlock::Tool(ToolMessageBlock {
                occurrence: rustx_types::message::types::ToolCallOccurrenceRef::new(
                    rustx_types::runtime::identity::MessageId::new("assistant"),
                    rustx_types::message::types::ContentBlockIndex::new(
                        u32::try_from(index).unwrap(),
                    ),
                ),
                id: MessageId::new(format!("result-{index}")),
                tool_call_id: call.id.clone(),
                tool_id: call.tool_id.clone(),
                result: ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: if index == 0 {
                        ToolExecutionStatus::Success
                    } else {
                        ToolExecutionStatus::Failed {
                            error: "native failure".into(),
                        }
                    },
                    content: Vec::new(),
                    duration_ms: 1,
                    exit_code: None,
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
                .into(),
            }))
            .unwrap();
    }
    let tail = store.load_transcript_page(None, 2).unwrap();
    let older = store.load_transcript_page(tail.next_cursor, 1).unwrap();
    assert_eq!(older.entries[0].cursor, before.entries[0].cursor);
    let tools = &older.entries[0].tool_calls;
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool.call.id.as_str())
            .collect::<Vec<_>>(),
        vec!["first", "second"]
    );
    assert!(matches!(
        tools[0].result.as_ref().unwrap().status,
        ToolExecutionStatus::Success
    ));
    assert!(matches!(
        tools[1].result.as_ref().unwrap().status,
        ToolExecutionStatus::Failed { .. }
    ));
    let original_results: Vec<_> = tools.iter().map(|tool| tool.result.clone()).collect();
    let projected = crate::observation::transcript::transcript_page_view(older).unwrap();
    for (tool, expected) in projected.entries[0].tool_calls.iter().zip(original_results) {
        assert!(matches!(
            tool.state,
            crate::observation::tool::ForegroundToolState::Assembled { .. }
        ));
        assert_eq!(tool.committed_result, expected);
        assert!(tool.result_source.is_none());
    }
}

#[test]
fn historical_surface_survives_later_append() {
    let store = store();
    let a = MessageBlock::User(UserMessageBlock {
        id: MessageId::new("a"),
        content: draft("a").content,
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    });
    let b = MessageBlock::User(UserMessageBlock {
        id: MessageId::new("b"),
        content: draft("b").content,
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    });
    store.initialize(std::slice::from_ref(&a)).unwrap();
    let first = store.load_head().unwrap().revision;
    store.append_canonical(&b).unwrap();
    assert_eq!(
        store.reconstruct_surface(first).unwrap(),
        vec![MessageId::new("a")]
    );
}

#[test]
fn canonical_summary_payload_is_not_a_canonical_message() {
    let store = store();
    store.initialize(&[user_message("a", "A")]).unwrap();
    let input = serde_json::json!({"role":"user","id":"summary","source":"runtime","kind":{"compaction_summary":{}},"content":[]});
    assert!(serde_json::from_value::<MessageBlock>(input).is_err());
    assert_eq!(store.load_canonical().unwrap(), [user_message("a", "A")]);
    assert_eq!(
        store.read_events(None, 64).unwrap().events,
        [] as [rustx_types::events::types::RuntimeEventEnvelope; 0]
    );
}

#[test]
fn pending_message_identity_cannot_be_reused_by_a_canonical_append() {
    let store = store();
    let accepted = store
        .accept_inbound(InboundDraft {
            message_id: Some(MessageId::new("shared-message-id")),
            ..draft("pending")
        })
        .unwrap();
    let conflicting = user_message("shared-message-id", "canonical");
    assert!(matches!(
        store.append_canonical(&conflicting),
        Err(ConversationStoreError::DuplicateMessageId(id))
            if id == MessageId::new("shared-message-id")
    ));
    assert_eq!(store.load_pending().unwrap().len(), 1);
    assert_eq!(store.load_pending().unwrap()[0].sequence, accepted.sequence);
    assert_eq!(
        store.load_canonical().unwrap(),
        [] as [rustx_types::message::types::MessageBlock; 0]
    );
}

#[test]
fn corrupt_surface_operation_reference_fails_closed() {
    let store = store();
    store.initialize(&[user_message("a", "A")]).unwrap();
    let connection = store.conn.lock().unwrap();
    connection.execute_batch("PRAGMA foreign_keys=OFF; UPDATE entries SET record=json_set(record,'$.id','missing') WHERE position=1 AND kind='message'; PRAGMA foreign_keys=ON").unwrap();
    drop(connection);
    assert_eq!(store.load_head().unwrap().revision, SurfaceRevision::new(1));
    assert!(matches!(
        store.reconstruct_surface(SurfaceRevision::new(1)),
        Err(ConversationStoreError::InvalidReference(detail))
            if detail.contains("Surface operation references")
    ));
}

#[test]
fn durable_hot_bootstrap_is_bounded_to_current_surface() {
    let store = store();
    let messages: Vec<_> = (0..100)
        .map(|index| user_message(&format!("m{index}"), "history"))
        .collect();
    store.initialize(&messages).unwrap();
    let revision = store.load_head().unwrap().revision;
    let receipt = store
        .commit_projection(crate::sqlite::test_support::checkpoint_commit_fixture(
            &store,
            crate::sqlite::test_support::checkpoint_fixture(
                &store,
                "bootstrap-checkpoint",
                99,
                "bounded",
            ),
            None,
        ))
        .unwrap();
    let history = store.projected_history().unwrap();
    let active = history
        .messages
        .into_iter()
        .filter_map(|m| m.as_canonical().cloned())
        .collect::<Vec<_>>();
    let active_ids = active.iter().map(|m| m.id().clone()).collect();
    let state = ConversationState::from_durable_head(
        active,
        active_ids,
        revision,
        receipt.checkpoint.activation.activation.0,
    )
    .unwrap();
    assert_eq!(state.ledger().len(), 1);
    assert_eq!(state.surface().len(), 1);
    assert_eq!(state.surface_access().history_enumerations(), 0);
    assert_eq!(state.ledger().access().enumerations(), 0);
    assert_eq!(
        store.load_canonical_page(None, 3).unwrap().messages.len(),
        3
    );
}

#[test]
fn t14_canonical_after_boundary_uses_original_ledger_and_selected_revision() {
    use rustx_types::observation::content::CanonicalContentLocator;
    let store = store();
    store.initialize(&[]).unwrap();
    let opening = store
        .append_canonical(&user_message("opening", "ordinary boundary"))
        .unwrap();
    let original_id = "assistant-".repeat(128);
    let closing = store
        .append_canonical(&assistant_message(&original_id, "canonical closing"))
        .unwrap();
    let locator = CanonicalContentLocator::ByLedgerPosition {
        position: closing.ledger_position,
    };
    let revision = closing.observation.read_cut.surface_revision;
    {
        let connection = store.lock().unwrap();
        connection
            .execute_batch("UPDATE entries SET header_json=NULL")
            .unwrap();
        connection
            .execute(
                "UPDATE entries SET record=json_set(record,'$.message','unreadable original body') WHERE message_ordinal=?1",
                [closing.ledger_position],
            )
            .unwrap();
    }
    assert_eq!(
        store
            .canonical_boundary_message_id(revision, &locator)
            .unwrap(),
        MessageId::new(original_id),
        "After resolves the original identity without a body or display header"
    );
    assert!(matches!(
        store.canonical_boundary_message_id(
            opening.observation.read_cut.surface_revision,
            &locator,
        ),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert!(matches!(
        store.surface_boundary_message_id(revision, &locator),
        Err(ConversationStoreError::InvalidReference(_))
    ));
    assert_eq!(
        store
            .surface_boundary_message_id(
                revision,
                &CanonicalContentLocator::ByLedgerPosition {
                    position: opening.ledger_position,
                },
            )
            .unwrap(),
        MessageId::new("opening"),
        "Before retains its ordinary inbound boundary semantics"
    );
}

#[test]
fn t14_t20_atomic_canonical_batch_owns_one_finite_shared_observation_proof() {
    let store = SqliteConversationStore::in_memory(ConversationId::new(
        "conv_2be184c1-ab11-725b-82c3-81daea936180",
    ))
    .unwrap();
    store.initialize(&[]).unwrap();
    let messages = (0..73)
        .map(|index| user_message(&format!("batch-{index}"), &format!("body-{index}")))
        .collect::<Vec<_>>();
    let receipts = store.append_canonical_batch(&messages).unwrap();
    assert_eq!(receipts.len(), 73);
    let batch = &receipts[0].observation;
    assert_eq!(
        (batch.first_position, batch.last_position, batch.count),
        (1, 73, 73)
    );
    assert_eq!(batch.read_cut.ledger_through, 73);
    assert_eq!(batch.read_cut.transcript_total, 73);
    assert_eq!(batch.head.len(), 8);
    assert_eq!(batch.head.first().unwrap().ledger_position, Some(66));
    assert_eq!(batch.head.last().unwrap().ledger_position, Some(73));
    assert!(batch.has_opening_user);
    assert_eq!(batch.opening_preview.as_deref(), Some("body-0"));
    assert_eq!(batch.journal_range, None);
    for (ordinal, receipt) in receipts.iter().enumerate() {
        assert!(Arc::ptr_eq(batch, &receipt.observation));
        assert_eq!(receipt.ordinal, ordinal as u64);
        assert_eq!(receipt.ledger_position, ordinal as u64 + 1);
    }
    let follow = store
        .append_canonical(&user_message("follow", "after-batch"))
        .unwrap();
    assert_eq!(follow.observation.count, 1);
    assert_eq!(follow.ordinal, 0);
    assert_eq!(follow.ledger_position, 74);
    assert_eq!(
        batch.read_cut.ledger_through, 73,
        "immutable batch does not jump to the new source head"
    );
}

#[test]
fn fleet_fork_displays_the_original_post_without_delegation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let parent = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
    parent.initialize(&[]).unwrap();
    let mut post = draft("Board post");
    post.source = UserSource::Fleet;
    post.correlation = Some("fleet:team:run:first:member".into());
    let (accepted, _) = parent.accept_fleet(post, None).unwrap();
    parent.adopt_pending_batch(accepted.sequence, None).unwrap();
    assert!(parent.verified_fleet(&accepted.message_id).unwrap());
    let cut = parent
        .read_lineage_cut(parent.load_head().unwrap().revision)
        .unwrap();
    let child = ConversationId::generate();
    SqliteConversationStore::create_fork(&path, &child, &cut, 1).unwrap();
    let fork = SqliteConversationStore::open_bound_existing(
        child,
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    let seed = crate::LineageSeed::replayed(cut.canonical, cut.surface_history)
        .unwrap()
        .with_adopted_batches(cut.adopted_batches)
        .unwrap();
    let copied = store();
    copied.initialize_lineage(&seed).unwrap();
    for destination in [fork, copied] {
        let history = destination
            .load_messages(std::slice::from_ref(&accepted.message_id))
            .unwrap();
        assert_eq!(history, vec![MessageBlock::User(accepted.message.clone())]);
        assert!(
            crate::recovery_frontier::batch_task(&history, false, |id| destination
                .verified_fleet(id))
            .unwrap()
            .is_none()
        );
        assert!(
            destination
                .recovery_frontier()
                .unwrap()
                .continuation_task
                .is_none()
        );
    }
}

#[test]
fn lineage_reserves_names_without_copying_control_across_reopen_and_tree_forks() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite");
    let root = ConversationId::generate();
    let addresses = crate::reading::InheritedAddresses {
        agent_names: [rustx_types::runtime::subagent::AgentTaskName::parse("reviewer").unwrap()]
            .into(),
        last_job: Some(rustx_types::runtime::identity::JobId::new(1001).unwrap()),
    };
    let seed = crate::LineageSeed::history(vec![user_message("m1", "reviewer 1001")])
        .with_addresses(&addresses);
    {
        let store = SqliteConversationStore::open(root.clone(), &path).unwrap();
        store.initialize_lineage(&seed).unwrap();
        store.initialize_lineage(&seed).unwrap();
        let changed = seed
            .clone()
            .with_addresses(&crate::reading::InheritedAddresses::default());
        assert!(matches!(
            store.initialize_lineage(&changed),
            Err(ConversationStoreError::InitialHistoryMismatch)
        ));
    }
    let store = SqliteConversationStore::open(root, &path).unwrap();
    store.initialize(seed.canonical()).unwrap();
    assert_eq!(store.inherited_addresses().unwrap(), addresses);
    let cut = store.read_lineage_cut(SurfaceRevision::new(1)).unwrap();
    assert_eq!(cut.addresses, addresses);
    let child = ConversationId::generate();
    SqliteConversationStore::create_fork(&path, &child, &cut, 1).unwrap();
    let fork = SqliteConversationStore::open_bound_existing(
        child,
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    assert_eq!(fork.inherited_addresses().unwrap(), addresses);
    assert!(fork.recovery_frontier().unwrap().background.is_empty());
    assert!(fork.recovery_frontier().unwrap().subagents.is_empty());
}

#[test]
fn lineage_prefix_cut_freezes_journal_only_activity_before_first_message() {
    let store = store();
    store.initialize(&[]).unwrap();
    let before = store.read_lineage_cut(SurfaceRevision::new(0)).unwrap();
    let first = response_start(&store, "no-message");
    response_complete(&store, &first);
    let after = store.read_lineage_cut(SurfaceRevision::new(0)).unwrap();
    assert_eq!(before.read_cut.ledger_through, 0);
    assert_eq!(after.read_cut.ledger_through, 0);
    assert!(after.source_journal_through > before.source_journal_through);

    let omitted = response_start(&store, "omitted");
    let accepted = store.accept_inbound(draft("new prompt")).unwrap();
    let adopted = store
        .adopt_pending_batch(accepted.sequence, Some(omitted))
        .unwrap();
    let message = adopted.items[0].message.id.clone();
    let historical = store
        .read_message_lineage_cut(store.load_head().unwrap().revision, &message, false)
        .unwrap();
    assert_eq!(
        historical.source_journal_through,
        after.source_journal_through
    );
    for frozen in [before, after] {
        let cut = store
            .observation_fork_cut(0, frozen.source_journal_through)
            .unwrap();
        assert_eq!(cut.read.journal, frozen.read_cut.journal);
        assert_eq!(cut.read.ledger_through, 0);
    }
}

#[test]
fn lineage_prefix_cut_retains_the_last_turn_settlement_and_never_moves() {
    let store = store();
    store.initialize(&[]).unwrap();
    append_completed_turns(&store, 0, 2, false);
    let retained = store.observation_read_cut().unwrap().ledger_through;
    let cut = store.observation_prefix_cut(retained).unwrap();
    let settled: u64 = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT MAX(wire_sequence) FROM entries WHERE attempt_id='response-frontier-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        cut.read.journal >= settled,
        "prefix through {retained} ends at {} before turn settlement {settled}",
        cut.read.journal
    );

    append_completed_turns(&store, 2, 1, false);
    let after = store.observation_prefix_cut(retained).unwrap();
    assert_eq!(after.read.journal, cut.read.journal);
    assert_eq!(after.read.ledger_through, retained);
    assert_eq!(
        (
            after.read.transcript,
            after.read.transcript_total,
            after.read.surface_revision,
            after.read.pending_through,
            after.read.pending_total,
            after.transcript_total,
            after.surface_revision,
            after.inherited_through,
        ),
        (
            cut.read.transcript,
            cut.read.transcript_total,
            cut.read.surface_revision,
            cut.read.pending_through,
            cut.read.pending_total,
            cut.transcript_total,
            cut.surface_revision,
            cut.inherited_through,
        ),
        "every retained data frontier belongs to the prefix, not the native head"
    );
}

#[test]
fn lineage_prefix_cut_keeps_shared_adoption_whole() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.accept_inbound(draft("batch one")).unwrap();
    let second = store.accept_inbound(draft("batch two")).unwrap();
    let attempt = response_start(&store, "batch");
    let queued = store.observation_read_cut().unwrap();
    assert_eq!(queued.read.pending_total, 2);
    let adopted = store
        .adopt_pending_batch(second.sequence, Some(attempt.clone()))
        .unwrap();
    assert_eq!(adopted.items.len(), 2);
    let adoption = adopted.adoption.expect("batch adoption fact").sequence;
    response_complete(&store, &attempt);
    let settled: u64 = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT MAX(wire_sequence) FROM entries WHERE attempt_id=?1",
            [attempt.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let connection = store.lock().unwrap();
    for position in [1, 2] {
        assert_eq!(
            super::message_turn_end(&connection, store.conversation_id(), position).unwrap(),
            Some(settled),
            "adopted batch member {position} must keep its shared Attempt"
        );
    }
    let mut statement = connection
        .prepare("SELECT position FROM entries WHERE message_ordinal IS NOT NULL ORDER BY position")
        .unwrap();
    let member_positions = statement
        .query_map([], |row| row.get::<_, u64>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    drop(statement);
    drop(connection);
    for through in member_positions {
        let cut = crate::reading::EntryReadCut {
            conversation_id: store.conversation_id().clone(),
            through,
        };
        assert!(matches!(
            store.observation_entry_cut(&cut, None),
            Err(ConversationStoreError::ObservationCutExpired)
        ));
    }
    let queued = store
        .observation_entry_cut(&queued.read.entry_cut(), None)
        .unwrap();
    assert_eq!(queued.ledger_through, 0);
    assert_eq!(queued.read.pending_total, 0);
    let before = store.observation_prefix_cut(1).unwrap();
    assert_eq!(before.ledger_through, 0);
    assert!(before.read.journal < adoption);
    let after = store.observation_prefix_cut(2).unwrap();
    assert_eq!(after.ledger_through, 2);
    assert!(after.read.journal >= adoption);
    assert_eq!(
        store
            .observation_entry_cut(&after.read.entry_cut(), None)
            .unwrap()
            .ledger_through,
        2
    );
    let interior = store.read_lineage_cut(SurfaceRevision::new(1)).unwrap();
    assert_eq!(interior.canonical, [] as [MessageBlock; 0]);
    let full = store.read_lineage_cut(SurfaceRevision::new(2)).unwrap();
    assert_eq!(full.whole_prefix(1), 0);
    assert_eq!(full.whole_prefix(2), 2);

    let inherited = crate::LineageSeed::replayed(full.canonical, full.surface_history)
        .unwrap()
        .with_adopted_batches(full.adopted_batches)
        .unwrap();
    let child = crate::sqlite::test_support::store();
    child.initialize_lineage(&inherited).unwrap();
    child.initialize(inherited.canonical()).unwrap();
    assert_eq!(child.observation_prefix_cut(1).unwrap().ledger_through, 0);
    let copied = child.read_lineage_cut(SurfaceRevision::new(2)).unwrap();
    assert_eq!(copied.whole_prefix(1), 0);
}

#[test]
fn lineage_prefix_cut_unsettled_prefix_excludes_later_turn_pre_adoption_events() {
    let store = store();
    store.initialize(&[]).unwrap();
    let retained = store.accept_inbound(draft("retained input")).unwrap();
    let adoption = store
        .adopt_pending_batch(retained.sequence, None)
        .unwrap()
        .adoption
        .unwrap();
    let _retained_attempt = response_start(&store, "retained");
    let later_attempt = response_start(&store, "later");
    let later_start: u64 = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT wire_sequence FROM entries WHERE attempt_id=?1 AND event_kind='attempt_started'",
            [later_attempt.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let later = store.accept_inbound(draft("later input")).unwrap();
    store
        .adopt_pending_batch(later.sequence, Some(later_attempt))
        .unwrap();
    let connection = store.lock().unwrap();
    assert_eq!(
        super::message_turn_lead(&connection, 2).unwrap(),
        Some(later_start),
        "the later entry owns the turn that starts before its adoption"
    );
    drop(connection);
    let cut = store.observation_prefix_cut(1).unwrap();
    assert_eq!(cut.ledger_through, 1);
    assert!(
        cut.read.journal < later_start,
        "unsettled prefix {} must stop before later turn start {later_start}, retained adoption {}",
        cut.read.journal,
        adoption.sequence
    );
}

#[test]
fn lineage_prefix_cut_through_a_prompt_keeps_its_own_turn_facts() {
    let store = store();
    store.initialize(&[]).unwrap();
    let accepted = store.accept_inbound(draft("prompt")).unwrap();
    store
        .adopt_pending_batch(accepted.sequence, None)
        .unwrap()
        .adoption
        .unwrap();
    let attempt = response_start(&store, "prompt");
    response_message(&store, &attempt, "prompt-answer");
    response_complete(&store, &attempt);
    let attempt_start: u64 = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT wire_sequence FROM entries WHERE attempt_id=?1 AND event_kind='attempt_started'",
            [attempt.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    let response_frontier: u64 = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT header_journal FROM entries WHERE message_ordinal=2",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let cut = store.observation_prefix_cut(1).unwrap();
    assert_eq!(
        cut.read.journal, attempt_start,
        "a prompt inside the retained turn keeps its own Attempt start"
    );
    assert!(
        cut.read.journal < response_frontier,
        "the Journal prefix through a prompt ends before its own response commit"
    );
}

#[test]
fn lineage_prefix_cut_through_an_attempt_message_stops_before_its_later_message() {
    let store = store();
    store.initialize(&[]).unwrap();
    let accepted = store.accept_inbound(draft("prompt")).unwrap();
    store
        .adopt_pending_batch(accepted.sequence, None)
        .unwrap()
        .adoption
        .unwrap();
    let attempt = response_start(&store, "prompt");
    response_message(&store, &attempt, "first answer");
    response_message(&store, &attempt, "second answer");
    response_complete(&store, &attempt);
    let second_frontier: u64 = store
        .lock()
        .unwrap()
        .query_row(
            "SELECT header_journal FROM entries WHERE message_ordinal=3",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let cut = store.observation_prefix_cut(2).unwrap();
    assert_eq!(cut.ledger_through, 2);
    assert!(
        cut.read.journal < second_frontier,
        "a prefix through the first answer {} must stop before the second answer frontier {second_frontier}",
        cut.read.journal
    );
}

#[test]
fn lineage_prefix_queries_use_indexed_seeks() {
    let store = store();
    store.initialize(&[]).unwrap();
    append_completed_turns(&store, 0, 1, false);
    let connection = store.lock().unwrap();
    for (sql, index) in [
        (super::MESSAGE_FRONTIER_SQL, "entries_message_ordinal"),
        (
            super::MESSAGE_ATTEMPT_SQL,
            "entries_journal_message_id_kind_idx",
        ),
        (super::ATTEMPT_FIRST_SQL, "entries_journal_attempt_kind_idx"),
        (super::ATTEMPT_END_SQL, "entries_journal_attempt_kind_idx"),
    ] {
        let mut statement = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let parameters = statement.parameter_count();
        let plan: Vec<String> = statement
            .query_map(
                rusqlite::params_from_iter(vec![rusqlite::types::Value::Null; parameters]),
                |row| row.get(3),
            )
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            plan.iter().all(|detail| !detail.contains("SCAN entries")),
            "{sql}: {plan:?}"
        );
        assert!(
            plan.iter().any(|detail| detail.contains(index)),
            "{sql}: {plan:?}"
        );
    }
}

#[test]
fn lineage_replays_inline_and_deferred_producer_followups_after_reopen() {
    use crate::observation::transcript::{
        RuntimeClientInboundReceipt, RuntimeClientMessageDescriptor, transcript_header_view,
    };
    use rustx_types::message::types::ProducerTrigger;
    use rustx_types::runtime::identity::AgentId;

    let source = store();
    let mut expected = Vec::new();
    for (trigger, sender) in [
        (ProducerTrigger::ScheduledPrompt, UserSource::Runtime),
        (
            ProducerTrigger::Continuation,
            UserSource::Agent {
                agent_id: AgentId::new("child"),
            },
        ),
        (ProducerTrigger::Actionable, UserSource::Runtime),
    ] {
        expected.push(Some(RuntimeClientInboundReceipt {
            trigger,
            followup: true,
        }));
        for deferred in [false, true] {
            let mut input = draft("start a turn");
            input.kind = trigger.inbound_kind();
            input.source = sender.clone();
            if deferred {
                input.message_id = Some(MessageId::new(format!("{trigger:?}{}", "x".repeat(300))));
            }
            let accepted = source.accept_inbound(input).unwrap();
            let writer = source.clone();
            source
                .write_batch(move |tx| {
                    let mut validation =
                        append_validation::Batch::begin(&writer.conn.append_validation);
                    writer.adopt_pending_tx(tx, &mut validation, accepted.sequence, None, true)
                })
                .unwrap();
        }
    }
    let revision = SurfaceRevision::new(6);
    let full = source.read_lineage_cut(revision).unwrap();
    let seed = crate::LineageSeed::replayed(full.canonical, full.surface_history)
        .unwrap()
        .with_inbound_receipts(&full.inbound_receipts)
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fork.db");
    let id = ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e19");
    let child = SqliteConversationStore::open(id.clone(), &path).unwrap();
    child.initialize_lineage(&seed).unwrap();
    drop(child);
    let child = SqliteConversationStore::open(id, &path).unwrap();
    child.initialize(seed.canonical()).unwrap();
    assert_eq!(
        child.read_lineage_cut(revision).unwrap().inbound_receipts,
        full.inbound_receipts
    );
    for reader in [&source, &child] {
        let cut = reader.observation_read_cut().unwrap();
        let page = transcript_header_view(reader.transcript_header_page(&cut, None, 8).unwrap());
        assert_eq!(
            page.entries
                .iter()
                .map(|entry| entry.inbound)
                .collect::<Vec<_>>(),
            expected
        );
        let deferred = page
            .deferred_entries
            .into_iter()
            .map(|entry| {
                crate::observation::bounded::decode_domain_value::<RuntimeClientMessageDescriptor>(
                    entry.value.unwrap(),
                )
                .unwrap()
                .inbound
            })
            .collect::<Vec<_>>();
        assert_eq!(deferred, expected);
    }
}

#[test]
fn lineage_retains_interrupted_proposal_bytes_without_relaxing_settled_arguments() {
    use rustx_types::message::types::ContentBlockIndex;
    let seed = |aborted, arguments| {
        crate::LineageSeed::history(vec![MessageBlock::Assistant(AssistantMessageBlock {
            aborted,
            id: MessageId::new("partial"),
            content: vec![AssistantContentBlock::ToolCall(ToolCall {
                id: ToolCallId::new("proposal"),
                tool_id: ToolId::new("tool-write"),
                name: "write".into(),
                arguments,
                arguments_error: None,
            })],
        })])
    };
    let raw = crate::CanonicalRawToolArguments {
        message_id: MessageId::new("partial"),
        block_index: ContentBlockIndex::new(0),
        bytes: br#"{"path":"#.to_vec(),
    };
    let partial = || seed(true, serde_json::Value::Null);
    let copy = partial()
        .with_raw_tool_arguments(vec![raw.clone()])
        .unwrap();
    assert_eq!(copy.raw_tool_arguments(), std::slice::from_ref(&raw));
    assert!(
        seed(false, serde_json::Value::Null)
            .with_raw_tool_arguments(vec![raw.clone()])
            .is_err()
    );
    assert!(
        seed(true, serde_json::json!({}))
            .with_raw_tool_arguments(vec![raw.clone()])
            .is_err()
    );
    assert!(
        partial()
            .with_raw_tool_arguments(vec![raw.clone(), raw.clone()])
            .is_err()
    );
    assert!(
        partial()
            .with_raw_tool_arguments(vec![crate::CanonicalRawToolArguments {
                bytes: vec![0xff],
                ..raw
            }])
            .is_err()
    );
}

#[test]
fn fork_trace_prefix_seeks_each_branch_at_its_own_boundary() {
    use rusqlite::StatementStatus;
    for size in [16, 256] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fork.sqlite");
        let root = SqliteConversationStore::open(ConversationId::generate(), &path).unwrap();
        let seed: Vec<_> = (0..size)
            .map(|i| user_message(&format!("question-{i}"), "seed"))
            .collect();
        root.initialize(&seed).unwrap();
        let cut = root
            .read_lineage_cut(rustx_conversation::SurfaceRevision::new(size))
            .unwrap();
        let child_id = ConversationId::generate();
        SqliteConversationStore::create_fork(&path, &child_id, &cut, size / 2).unwrap();
        let child = SqliteConversationStore::open(child_id, &path).unwrap();
        let inherited = child.observation_fork_cut(size / 2, 0).unwrap();
        assert_eq!(inherited.transcript_total, size / 2);
        let conn = child.lock().unwrap();
        let mut query = conn.prepare(super::PREFIX_TRANSCRIPT_SQL).unwrap();
        let last: u64 = query.query_row([size / 2], |row| row.get(0)).unwrap();
        assert_eq!(last, inherited.read.transcript);
        assert!(query.get_status(StatementStatus::VmStep) < 300);
        drop(query);
        drop(conn);
        child.accept_inbound(draft("one")).unwrap();
        let second = child.accept_inbound(draft("two")).unwrap();
        child.adopt_pending_batch(second.sequence, None).unwrap();
        let conn = child.lock().unwrap();
        let mut query = conn.prepare(super::WHOLE_LEDGER_PREFIX_SQL).unwrap();
        let first: u64 = query.query_row([size / 2 + 1], |row| row.get(0)).unwrap();
        assert_eq!(first, size / 2 + 1);
        assert!(query.get_status(StatementStatus::VmStep) < 700);
    }
}

//! Fork and tree-node publication, including failed publication and node switching.

use super::super::{SESSION_LIST_PAGE_LIMIT, SESSION_TREE_PAGE_LIMIT};
use super::*;
use crate::durable::CanonicalStore;
use crate::durable::ProjectionStore;

/// An empty fork at the first user message remains visible in the resume list.
/// The unused classification only applies to the untouched root-`New` shell.
#[test]
#[allow(clippy::too_many_lines)] // Empty fork provenance and exact list-order scenario.
fn fork_at_first_prompt_is_still_resume_visible() {
    let (_directory, mut catalog, _config) = open_catalog();
    let visible = |catalog: &SessionCatalog| {
        catalog
            .list_page(None, 0, SESSION_LIST_PAGE_LIMIT)
            .expect("resume page")
            .sessions
    };

    let (root_session, root_node, _) = catalog
        .lineage(&first_session(&catalog), None)
        .map(|(node, state)| (first_session(&catalog), node, state))
        .expect("root lineage");
    // List order follows UTC metadata, not creation sequence. Pin this
    // fixture's timestamps so wall-clock adjustment cannot reorder rows.
    let created_at = chrono::DateTime::<Utc>::from_timestamp(1_577_836_800, 0).unwrap();
    catalog
        .document
        .sessions
        .get_mut(&root_session)
        .unwrap()
        .created_at = created_at;
    let root_store = store_for(&catalog, &root_session, &root_node.conversation_id);
    root_store
        .append_canonical(&user("only-prompt", "the first prompt"))
        .unwrap();
    let revision = root_store.load_head().expect("root head").revision;
    let source = lineage_at(&root_store, &root_node.conversation_id, revision);
    let (fork, _editor) = catalog
        .prepare_fork_session(
            &state(),
            &source,
            &MessageId::new("only-prompt"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .expect("prepare fork at the first user message");
    let fork_id = fork.session_id.clone();
    let fork_conversation = fork.conversation_id.clone();
    catalog
        .publish_session(
            &fork,
            SessionNodeOrigin::Fork {
                source_journal_through: 0,
                source_session: root_session,
                source_node: root_node.id.clone(),
                source_surface_revision: revision,
                source_message: MessageId::new("only-prompt"),
                source_locator: fixture_source_locator(&root_store, "only-prompt"),
                side: crate::local_runtime::session::LineageSide::Before,
                source_retained: crate::local_runtime::session::tests::fixture_source_position(
                    &root_store,
                    "only-prompt",
                ) - 1,
            },
        )
        .expect("publish empty fork");
    catalog
        .document
        .sessions
        .get_mut(&fork_id)
        .unwrap()
        .created_at = created_at + chrono::Duration::seconds(1);

    // The fork destination is genuinely empty — initial Surface, no
    // canonical message, no Pending Inbound — and used anyway.
    let fork_store = store_for(&catalog, &fork_id, &fork_conversation);
    assert_eq!(
        fork_store.load_canonical().expect("fork canonical"),
        [] as [crate::message::types::MessageBlock; 0]
    );
    assert_eq!(
        fork_store.load_head().expect("fork head").revision,
        SurfaceRevision::INITIAL
    );
    assert!(
        !catalog.is_session_unused(&fork_id).expect("empty fork"),
        "an empty fork destination is used by provenance"
    );
    let ids = visible(&catalog)
        .into_iter()
        .map(|summary| summary.id)
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        vec![fork_id, first_session(&catalog)],
        "an empty fork is visible because of its origin"
    );
}

#[test]
#[allow(clippy::too_many_lines)] // One shared source exercises every product lineage cut.
fn lineage_product_paths_preserve_reused_provider_ids_without_compaction() {
    use crate::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
    let (_directory, mut catalog, _config) = open_catalog();
    let assistant = |id: &str, index: usize| {
        let mut content = vec![
            AssistantContentBlock::Text(TextBlock {
                text: "reason".into()
            });
            index
        ];
        content.push(AssistantContentBlock::ToolCall(ToolCall {
            id: ToolCallId::new("call-1"),
            tool_id: ToolId::new("tool-bash"),
            name: "bash".into(),
            arguments: serde_json::json!({"command": "pwd"}),
            arguments_error: None,
        }));
        MessageBlock::Assistant(AssistantMessageBlock {
            aborted: false,
            id: MessageId::new(id),
            content,
        })
    };
    let result = |id: &str, owner: &str, index: u32, text: &str| {
        MessageBlock::Tool(ToolMessageBlock {
            id: MessageId::new(id),
            occurrence: ToolCallOccurrenceRef::new(
                MessageId::new(owner),
                ContentBlockIndex::new(index),
            ),
            tool_call_id: ToolCallId::new("call-1"),
            tool_id: ToolId::new("tool-bash"),
            result: ToolExecutionResult {
                todo_effects: Vec::new(),
                deliveries: Vec::new(),
                status: ToolExecutionStatus::Success,
                content: vec![crate::tools::types::ToolResultContent::Text(TextBlock {
                    text: text.into(),
                })],
                duration_ms: 1,
                exit_code: None,
                artifacts: vec![],
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        })
    };
    let history = vec![
        user("user-A", "A"),
        assistant("assistant-A", 1),
        result("result-A", "assistant-A", 1, "old-result"),
        user("user-B", "B"),
        assistant("assistant-B", 2),
        result("result-B", "assistant-B", 2, "new-result"),
        user("after-B", "continue"),
    ];
    let (source_conversation, source_session, source_node) = append_history(&catalog, &history);
    let source_store = store_for(&catalog, &source_session, &source_conversation);
    let revision = source_store.load_head().unwrap().revision;
    // Exactly the canonical/Surface/history materialization used by SessionController.
    let source = lineage_at(&source_store, &source_conversation, revision);
    assert_eq!(source.messages, source.canonical);
    assert!(
        source
            .surface_history
            .iter()
            .all(|op| matches!(op, crate::conversation::SurfaceOp::Append { .. }))
    );
    source_store.projected_history().unwrap();
    let (early, _) = catalog
        .prepare_fork_session(
            &state(),
            &source,
            &MessageId::new("user-B"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .unwrap();
    let (late, _) = catalog
        .prepare_fork_session(
            &state(),
            &source,
            &MessageId::new("after-B"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .unwrap();
    let (tree, _) = catalog
        .prepare_tree_node(
            &source_session,
            &state(),
            &source,
            &MessageId::new("after-B"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .unwrap();
    for (destination, expected) in [(&early, 1), (&late, 2), (&tree, 2)] {
        let store = store_for(
            &catalog,
            &destination.session_id,
            &destination.conversation_id,
        );
        let copied = store.load_canonical().unwrap();
        store.projected_history().unwrap();
        let results: Vec<_> = copied
            .iter()
            .filter_map(|m| match m {
                MessageBlock::Tool(t) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), expected);
        for (index, tool) in results.iter().enumerate() {
            assert_eq!(tool.tool_call_id, ToolCallId::new("call-1"));
            assert_eq!(tool.occurrence.block_index.get() as usize, index + 1);
            assert_eq!(
                tool.occurrence.assistant_message_id.as_str()
                    == ["assistant-A", "assistant-B"][index],
                destination.conversation_id == tree.conversation_id,
                "only tree nodes share canonical message identities"
            );
            let owner = copied
                .iter()
                .find(|m| m.id() == &tool.occurrence.assistant_message_id)
                .unwrap();
            let MessageBlock::Assistant(owner) = owner else {
                panic!("Assistant owner")
            };
            let AssistantContentBlock::ToolCall(call) = &owner.content[index + 1] else {
                panic!("Tool block")
            };
            assert_eq!(call.id, tool.tool_call_id);
            assert_eq!(call.tool_id, tool.tool_id);
            assert_eq!(
                tool.result.content,
                vec![crate::tools::types::ToolResultContent::Text(TextBlock {
                    text: ["old-result", "new-result"][index].into()
                })]
            );
        }
        if expected == 1 {
            assert!(
                !serde_json::to_string(&copied)
                    .unwrap()
                    .contains("new-result")
            );
        }
        drop(store);
        let reopened = store_for(
            &catalog,
            &destination.session_id,
            &destination.conversation_id,
        );
        let mut before = None;
        let mut observed = 0;
        loop {
            let page = reopened.load_transcript_page(before, 1).unwrap();
            for entry in page.entries {
                for tool in entry.tool_calls {
                    let canonical_result = results
                        .iter()
                        .find(|result| {
                            result.occurrence.assistant_message_id == tool.message_id
                                && result.occurrence.block_index == tool.block_index
                        })
                        .expect("indexed result has its exact canonical owner after reopen");
                    assert_eq!(tool.result.as_ref(), Some(canonical_result.result.as_ref()));
                    assert_eq!(tool.call.id, ToolCallId::new("call-1"));
                    observed += 1;
                }
            }
            before = page.next_cursor;
            if before.is_none() {
                break;
            }
        }
        assert_eq!(observed, expected);
    }
    catalog
        .publish_node(
            &source_session,
            &tree,
            source_node.clone(),
            SessionNodeOrigin::Fork {
                source_journal_through: 0,
                source_session: source_session.clone(),
                source_node,
                source_surface_revision: revision,
                source_message: MessageId::new("after-B"),
                source_locator: fixture_source_locator(&source_store, "after-B"),
                side: crate::local_runtime::session::LineageSide::Before,
                source_retained: crate::local_runtime::session::tests::fixture_source_position(
                    &source_store,
                    "after-B",
                ) - 1,
            },
        )
        .unwrap();
}

#[test]
fn failed_fork_publication_is_not_visible() {
    let (_directory, mut catalog, _config) = open_catalog();
    let history = source_history();
    let (source_conversation, source_session, source_node) = append_history(&catalog, &history);
    let source_store = store_for(&catalog, &source_session, &source_conversation);
    let revision = source_store.load_head().expect("source head").revision;
    let source = lineage_at(&source_store, &source_conversation, revision);

    let (fork, _) = catalog
        .prepare_fork_session(
            &state(),
            &source,
            &MessageId::new("source-user-c"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .expect("prepare fork");
    catalog.arm_write_fault_before_rename();
    assert!(matches!(
        catalog.publish_session(
            &fork,
            SessionNodeOrigin::Fork {
                source_journal_through: 0,
                source_session,
                source_node,
                source_surface_revision: revision,
                source_message: MessageId::new("source-user-c"),
                source_locator: fixture_source_locator(&source_store, "source-user-c"),
                side: crate::local_runtime::session::LineageSide::Before,
                source_retained: crate::local_runtime::session::tests::fixture_source_position(
                    &source_store,
                    "source-user-c"
                ) - 1,
            },
        ),
        Err(SessionError::CatalogCommit {
            error: CatalogCommitError::NotCommitted { .. }
        })
    ));
    assert_eq!(
        catalog
            .snapshot(&first_session(&catalog))
            .expect("source remains active")
            .node_count,
        1,
        "failed fork publication does not expose a half-created node"
    );
}

#[test]
fn fork_uses_retained_surface_revision_after_real_compaction() {
    let (_directory, catalog, _config) = open_catalog();
    let history = source_history();
    let (source_conversation, source_session, _source_node) = append_history(&catalog, &history);
    let source_store = store_for(&catalog, &source_session, &source_conversation);
    let retained_revision = source_store.load_head().expect("source head").revision;
    source_store
        .commit_projection(
            crate::scripted_suites::support::context::checkpoint_commit_fixture(
                &source_store,
                crate::scripted_suites::support::context::checkpoint_fixture(
                    &source_store,
                    "compaction-summary",
                    1,
                    "compacted A",
                ),
                None,
            ),
        )
        .expect("real compaction commit");
    let retained = lineage_at(&source_store, &source_conversation, retained_revision);
    assert_eq!(retained.messages.len(), history.len());

    let (prepared_fork, editor_content) = catalog
        .prepare_fork_session(
            &state(),
            &retained,
            &MessageId::new("source-user-c"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .expect("fork retained revision");
    assert_eq!(editor_content, vec![text("C")]);
    assert_eq!(
        prepared_fork.display_preview.as_deref(),
        Some("A"),
        "the fork's retained prefix opens with the same first user message"
    );
    let fork_store = store_for(
        &catalog,
        &prepared_fork.session_id,
        &prepared_fork.conversation_id,
    );
    assert_eq!(
        fork_store.load_canonical().expect("fork history").len(),
        history.len() - 1,
        "fork stops immediately before the selected retained user boundary"
    );
}

#[test]
fn fork_seeds_before_user_and_returns_uncommitted_prompt() {
    let (_directory, catalog, _config) = open_catalog();
    let history = source_history();
    let (source_conversation, source_session, _source_node) = append_history(&catalog, &history);
    let source_store = store_for(&catalog, &source_session, &source_conversation);
    let revision = source_store.load_head().expect("source head").revision;
    let source = lineage_at(&source_store, &source_conversation, revision);

    let mut current_session_intent = state();
    current_session_intent.model.as_mut().unwrap().model =
        serde_json::from_value(serde_json::json!("provider/current-session-intent"))
            .expect("current model");
    let (prepared, editor_content) = catalog
        .prepare_fork_session(
            &current_session_intent,
            &source,
            &MessageId::new("source-user-c"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .expect("prepare fork");
    assert_eq!(
        prepared.state, current_session_intent,
        "lineage history selection cannot restore old node-local control state"
    );
    assert_eq!(editor_content, vec![text("C")]);
    let destination_store = store_for(&catalog, &prepared.session_id, &prepared.conversation_id);
    let prefix = destination_store
        .load_canonical()
        .expect("fork canonical prefix");
    assert_eq!(prefix.len(), 3);
    assert!(prefix.iter().all(|message| {
        !matches!(message, MessageBlock::User(user) if user.id == MessageId::new("source-user-c"))
    }));

    let source_after_prepare = source
        .messages
        .iter()
        .map(crate::conversation::message_id_of)
        .collect::<Vec<_>>();
    assert_eq!(source_after_prepare.len(), 4);
    assert_eq!(
        source_store
            .load_canonical()
            .expect("source remains untouched")
            .len(),
        4
    );
}

#[test]
fn fork_preserves_earlier_status_and_excludes_selected_turn_status() {
    let (_directory, catalog, _config) = open_catalog();
    let history = vec![
        user("source-user-a", "A"),
        status("status-before", "Status1"),
        user("source-user-c", "C"),
        status("status-after", "Status2"),
    ];
    let (source_conversation, source_session, _source_node) = append_history(&catalog, &history);
    let source_store = store_for(&catalog, &source_session, &source_conversation);
    let revision = source_store.load_head().expect("source head").revision;
    let source = lineage_at(&source_store, &source_conversation, revision);

    let (prepared, editor_content) = catalog
        .prepare_fork_session(
            &state(),
            &source,
            &MessageId::new("source-user-c"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .expect("prepare fork");
    assert_eq!(editor_content, vec![text("C")]);
    let prefix = store_for(&catalog, &prepared.session_id, &prepared.conversation_id)
        .load_canonical()
        .expect("fork prefix");
    assert_eq!(prefix.len(), 2);
    assert!(matches!(
        &prefix[1],
        MessageBlock::User(message)
            if matches!(
                &message.kind,
                InboundKind::Context(ContextKind::AgentStatus(_))
            )
                && message.content == vec![text("Status1")]
    ));
    assert!(prefix.iter().all(|message| {
        !matches!(message, MessageBlock::User(message)
            if message.content == vec![text("C")] || message.content == vec![text("Status2")])
    }));
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn tree_branch_is_a_distinct_linear_node_and_failed_publication_is_invisible() {
    let (_directory, mut catalog, _config) = open_catalog();
    let history = source_history();
    let (source_conversation, source_session, source_node) = append_history(&catalog, &history);
    let source_store = store_for(&catalog, &source_session, &source_conversation);
    let revision = source_store.load_head().expect("source head").revision;
    let source = lineage_at(&source_store, &source_conversation, revision);

    let before_failed = catalog.snapshot(&source_session).expect("source snapshot");
    let failed = catalog
        .prepare_session(&state(), &[])
        .expect("prepare private destination");
    std::fs::remove_file(&failed.database_path).expect("remove private seed");
    assert!(matches!(
        catalog.publish_session(&failed, SessionNodeOrigin::New),
        Err(SessionError::Catalog { .. })
    ));
    assert_eq!(
        catalog
            .snapshot(&source_session)
            .expect("after failed publication"),
        before_failed
    );

    let (prepared, _editor) = catalog
        .prepare_tree_node(
            &source_session,
            &state(),
            &source,
            &MessageId::new("source-user-c"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .expect("prepare tree node");
    let branch_conversation = prepared.conversation_id.clone();
    let snapshot = catalog
        .publish_node(
            &source_session,
            &prepared,
            source_node.clone(),
            SessionNodeOrigin::Fork {
                source_journal_through: 0,
                source_session: source_session.clone(),
                source_node,
                source_surface_revision: revision,
                source_message: MessageId::new("source-user-c"),
                source_locator: fixture_source_locator(&source_store, "source-user-c"),
                side: crate::local_runtime::session::LineageSide::Before,
                source_retained: crate::local_runtime::session::tests::fixture_source_position(
                    &source_store,
                    "source-user-c",
                ) - 1,
            },
        )
        .expect("publish tree node");
    assert_eq!(snapshot.node_count, 2);
    assert_eq!(snapshot.active_conversation_id, branch_conversation);
    let (attached_node, _) = catalog
        .conversation_lineage(&source_session, &source_conversation)
        .expect("attached source survives a different default node");
    assert_eq!(attached_node.conversation_id, source_conversation);
    assert_ne!(attached_node.id, snapshot.active_node);
    // Explicit historical node routing reads the graph without moving
    // the durable default node.
    let (selected, _) = catalog
        .lineage(&source_session, Some(&attached_node.id))
        .expect("explicit historical node routing");
    assert_eq!(selected.id, attached_node.id);
    assert_eq!(
        catalog.snapshot(&source_session).unwrap().active_node,
        snapshot.active_node
    );

    let nodes = catalog
        .node_page(&source_session, 0, SESSION_TREE_PAGE_LIMIT)
        .expect("tree node page")
        .nodes;
    assert_eq!(snapshot.active_node, nodes[1].id);
    assert_ne!(nodes[0].conversation_id, branch_conversation);
    assert!(
        nodes
            .iter()
            .all(|node| node.conversation_id != source_conversation
                || node.origin == SessionNodeOrigin::New)
    );
    assert_eq!(
        catalog
            .list_page(None, 0, SESSION_LIST_PAGE_LIMIT)
            .expect("list page")
            .sessions
            .len(),
        1,
        "tree branch stays in one Session"
    );

    // Session and node ordinals are independent domains. A new Session
    // after a tree branch must not reuse the branch's globally unique
    // SessionNodeId.
    let new_session = catalog
        .prepare_session(&state(), &[])
        .expect("prepare new session after tree branch");
    assert_ne!(new_session.node_id, snapshot.active_node);
    catalog
        .publish_session(&new_session, SessionNodeOrigin::New)
        .expect("publish new session after tree branch");
    assert_eq!(
        catalog
            .list_page(None, 0, SESSION_LIST_PAGE_LIMIT)
            .expect("list page")
            .sessions
            .len(),
        2,
        "the new Session is independently visible"
    );
    assert_eq!(
        catalog.persisted_session_ids().len(),
        2,
        "both Sessions remain durable catalog state"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn tree_nodes_switch_between_independent_lineages_without_rewind() {
    let (_directory, mut catalog, _config) = open_catalog();
    let history = source_history();
    let (source_conversation, source_session, source_node) = append_history(&catalog, &history);
    let source_store = store_for(&catalog, &source_session, &source_conversation);
    let revision = source_store.load_head().expect("source head").revision;
    let source = lineage_at(&source_store, &source_conversation, revision);

    let (prepared_a, _) = catalog
        .prepare_tree_node(
            &source_session,
            &state(),
            &source,
            &MessageId::new("source-user-a"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .expect("prepare branch A");
    catalog
        .publish_node(
            &source_session,
            &prepared_a,
            source_node.clone(),
            SessionNodeOrigin::Fork {
                source_journal_through: 0,
                source_session: source_session.clone(),
                source_node: source_node.clone(),
                source_surface_revision: revision,
                source_message: MessageId::new("source-user-a"),
                source_locator: fixture_source_locator(&source_store, "source-user-a"),
                side: crate::local_runtime::session::LineageSide::Before,
                source_retained: crate::local_runtime::session::tests::fixture_source_position(
                    &source_store,
                    "source-user-a",
                ) - 1,
            },
        )
        .expect("publish branch A");
    let (prepared_b, _) = catalog
        .prepare_tree_node(
            &source_session,
            &state(),
            &source,
            &MessageId::new("source-user-c"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .expect("prepare branch B");
    catalog
        .publish_node(
            &source_session,
            &prepared_b,
            source_node.clone(),
            SessionNodeOrigin::Fork {
                source_journal_through: 0,
                source_session: source_session.clone(),
                source_node: source_node.clone(),
                source_surface_revision: revision,
                source_message: MessageId::new("source-user-c"),
                source_locator: fixture_source_locator(&source_store, "source-user-c"),
                side: crate::local_runtime::session::LineageSide::Before,
                source_retained: crate::local_runtime::session::tests::fixture_source_position(
                    &source_store,
                    "source-user-c",
                ) - 1,
            },
        )
        .expect("publish branch B");

    let nodes = catalog
        .node_page(&source_session, 0, SESSION_TREE_PAGE_LIMIT)
        .expect("all branch nodes")
        .nodes;
    assert_eq!(nodes.len(), 3);
    let branch_a = &nodes[1];
    let branch_b = &nodes[2];
    assert_ne!(branch_a.conversation_id, branch_b.conversation_id);
    let destination_store_a = store_for(&catalog, &source_session, &branch_a.conversation_id);
    let destination_store_b = store_for(&catalog, &source_session, &branch_b.conversation_id);
    destination_store_a
        .append_canonical(&user("branch-a-late", "A later"))
        .expect("mutate branch A");
    destination_store_b
        .append_canonical(&user("branch-b-late", "B later"))
        .expect("mutate branch B");

    let selected_a = catalog
        .set_current_node(&source_session, Some(&branch_a.id))
        .expect("select branch A");
    assert_eq!(selected_a.active_conversation_id, branch_a.conversation_id);
    let selected_b = catalog
        .set_current_node(&source_session, Some(&branch_b.id))
        .expect("select branch B");
    assert_eq!(selected_b.active_conversation_id, branch_b.conversation_id);
    let selected_a_again = catalog
        .set_current_node(&source_session, Some(&branch_a.id))
        .expect("select branch A again");
    assert_eq!(
        selected_a_again.active_conversation_id,
        branch_a.conversation_id
    );

    let ids_a = destination_store_a
        .load_canonical()
        .expect("branch A history")
        .into_iter()
        .map(|message| crate::conversation::message_id_of(&message))
        .collect::<BTreeSet<_>>();
    let ids_b = destination_store_b
        .load_canonical()
        .expect("branch B history")
        .into_iter()
        .map(|message| crate::conversation::message_id_of(&message))
        .collect::<BTreeSet<_>>();
    assert!(ids_a.contains(&MessageId::new("branch-a-late")));
    assert!(!ids_a.contains(&MessageId::new("branch-b-late")));
    assert!(ids_b.contains(&MessageId::new("branch-b-late")));
    assert!(!ids_b.contains(&MessageId::new("branch-a-late")));
}

#[test]
fn surface_revision_is_a_linear_history_boundary() {
    let (_directory, catalog, _config) = open_catalog();
    let (conversation, session, _node) = append_history(&catalog, &source_history());
    let store = store_for(&catalog, &session, &conversation);
    let first = store
        .load_surface_snapshot(SurfaceRevision::new(2))
        .expect("historical revision");
    let head = store.load_head().expect("head");
    assert_eq!(first.len(), 2);
    assert!(head.revision > SurfaceRevision::new(2));
}

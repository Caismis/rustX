use super::*;
use crate::durable::CanonicalStore;
use crate::durable::JournalStore;
use crate::durable::ProjectionStore;

pub(super) fn todo_result(id: &str, call: &str, subject: &str) -> MessageBlock {
    MessageBlock::Tool(ToolMessageBlock {
        occurrence: crate::message::types::ToolCallOccurrenceRef::new(
            crate::runtime::identity::MessageId::new("source-todo-call"),
            crate::message::types::ContentBlockIndex::new(0),
        ),
        id: MessageId::new(id),
        tool_call_id: ToolCallId::new(call),
        tool_id: ToolId::new(crate::tools::code_mode::TOOL_ID),
        result: ToolExecutionResult {
            deliveries: Vec::new(),
            status: ToolExecutionStatus::Failed {
                error: "script threw after todo_write".into(),
            },
            todo_effects: vec![crate::tools::todo::TodoEffect {
                child: Some(crate::tools::todo::TodoChild {
                    attempt_id: crate::runtime::identity::AttemptId::new("attempt-todo"),
                    child_sequence: 3,
                }),
                snapshot: crate::tools::todo::TodoSnapshot::new(vec![
                    crate::tools::todo::TodoTask {
                        content: subject.to_owned(),
                        status: crate::tools::todo::TodoStatus::Pending,
                    },
                ])
                .unwrap()
                .into(),
            }],
            content: Vec::new(),
            duration_ms: 1,
            exit_code: None,
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: None,
        }
        .into(),
    })
}

pub(super) fn todo_call(id: &str, call: &str) -> MessageBlock {
    MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new(id),
        content: vec![AssistantContentBlock::ToolCall(ToolCall {
            id: ToolCallId::new(call),
            tool_id: ToolId::new(crate::tools::code_mode::TOOL_ID),
            name: crate::tools::code_mode::NAME.to_owned(),
            arguments: serde_json::json!({"code": "await todo_write({todos:[{content:'Write the parser',status:'pending'}]}); throw Error()"}),
            arguments_error: None,
        })],
    })
}

pub(super) fn todo_list_of(store: &SqliteConversationStore) -> crate::tools::todo::TodoSnapshot {
    crate::tools::todo::ConversationTodoList::rebuilt(
        store.conversation_id().clone(),
        &store
            .load_canonical()
            .expect("destination canonical history"),
    )
    .expect("the destination rebuilds a usable list")
    .committed()
}

#[test]
fn a_fork_inherits_the_canonical_state_of_the_boundary_it_cuts_at() {
    let (_directory, catalog, _config) = open_catalog();
    let history = vec![
        user("source-user-a", "A"),
        todo_call("source-todo-call", "call-todo"),
        todo_result("source-todo-result", "call-todo", "Write the parser"),
        user("source-user-c", "C"),
    ];
    let (source_conversation, source_session, _source_node) = append_history(&catalog, &history);
    let source_store = store_for(&catalog, &source_session, &source_conversation);
    let expected = todo_list_of(&source_store);
    assert_eq!(expected.todos[0].content, "Write the parser");

    let _head = source_store.load_head().expect("source head");
    source_store
        .commit_projection(
            crate::scripted_suites::support::context::checkpoint_commit_fixture(
                &source_store,
                crate::scripted_suites::support::context::checkpoint_fixture(
                    &source_store,
                    "source-compaction-summary",
                    3,
                    "earlier work, summarized",
                ),
                None,
            ),
        )
        .expect("real compaction commit");

    let compacted = source_store.load_head().expect("compacted head");
    let source = lineage_at(&source_store, &source_conversation, compacted.revision);
    let (prepared, editor_content) = catalog
        .prepare_fork_session(
            &state(),
            &source,
            &MessageId::new("source-user-c"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .expect("fork at the surviving boundary");
    assert_eq!(editor_content, vec![text("C")]);

    let fork_store = store_for(&catalog, &prepared.session_id, &prepared.conversation_id);
    assert_eq!(
        todo_list_of(&fork_store),
        expected,
        "the fork inherits the conversation state in effect at its boundary"
    );
    assert_eq!(
        fork_store
            .load_head()
            .expect("fork head")
            .active_message_ids
            .len(),
        3,
        "the earlier canonical cut precedes checkpoint activation and retains the eligible original prefix"
    );
}

#[test]
fn ordinary_and_projection_forks_keep_compacted_fleet_history_without_authority() {
    use crate::durable::{InboundDraft, InboxStore};

    let (_directory, catalog, _config) = open_catalog();
    let (conversation, session, _) = append_history(&catalog, &[]);
    let parent = store_for(&catalog, &session, &conversation);
    let (post, _) = parent
        .accept_fleet(
            InboundDraft {
                message_id: None,
                source: UserSource::Fleet,
                kind: InboundKind::Message,
                content: vec![text("Original Board post")],
                timestamp: chrono::Utc::now(),
                correlation: Some("fleet:team:run:first:member".into()),
            },
            None,
        )
        .unwrap();
    parent.adopt_pending_batch(post.sequence, None).unwrap();
    for block in [
        todo_call("source-todo-call", "call-todo"),
        todo_result("source-todo-result", "call-todo", "Write the parser"),
        user("boundary", "Next task"),
    ] {
        parent.append_canonical(&block).unwrap();
    }
    let revision = compact_the_retired_span(&parent);
    let source = lineage_at(&parent, &conversation, revision);
    let activation = parent.projection_head().unwrap().unwrap().activation;
    let projection = parent
        .read_projection_lineage_cut(activation.ledger, activation.activation)
        .unwrap();
    let (ordinary, _) = catalog
        .prepare_fork_session(
            &state(),
            &source,
            &MessageId::new("boundary"),
            crate::local_runtime::session::LineageSide::Before,
        )
        .unwrap();
    let projected = catalog
        .prepare_projection_fork(&state(), &projection)
        .unwrap();
    for fork in [ordinary, projected] {
        let child = store_for(&catalog, &fork.session_id, &fork.conversation_id);
        let history = child.load_canonical().unwrap();
        let Some(MessageBlock::User(copied)) = history.first() else {
            panic!("expected historical Fleet input, got {history:?}")
        };
        assert_eq!(copied.source, UserSource::Fleet);
        assert_eq!(copied.content, post.message.content);
        assert!(!child.verified_fleet(&copied.id).unwrap());
        assert!(!child.verified_pending_fleet(&copied.id).unwrap());
    }
    assert!(parent.verified_fleet(&post.message_id).unwrap());
}

fn compact_the_retired_span(store: &SqliteConversationStore) -> SurfaceRevision {
    let _head = store.load_head().expect("source head");
    store
        .commit_projection(
            crate::scripted_suites::support::context::checkpoint_commit_fixture(
                store,
                crate::scripted_suites::support::context::checkpoint_fixture(
                    store,
                    "source-compaction-summary",
                    3,
                    "earlier work, summarized",
                ),
                None,
            ),
        )
        .expect("real compaction commit");
    store.load_head().expect("compacted head").revision
}

pub(super) fn shape(message: &MessageBlock) -> String {
    match message {
        MessageBlock::User(user) => {
            let text = user
                .content
                .iter()
                .map(|block| match block {
                    UserContentBlock::Text(block) => block.text.clone(),
                    other => format!("{other:?}"),
                })
                .collect::<Vec<_>>()
                .join(" ");
            format!("user({:?}, {text})", user.kind)
        }
        MessageBlock::Assistant(assistant) => format!("assistant({})", assistant.content.len()),
        MessageBlock::Tool(tool) => format!("tool({})", tool.tool_id),
    }
}

fn shapes(messages: &[MessageBlock]) -> Vec<String> {
    messages.iter().map(shape).collect()
}

fn canonical_shapes(store: &SqliteConversationStore) -> Vec<String> {
    shapes(&store.load_canonical().expect("canonical history"))
}

fn surface_shapes(store: &SqliteConversationStore) -> Vec<String> {
    let head = store.load_head().expect("head");
    shapes(
        &store
            .load_surface_snapshot(head.revision)
            .expect("Surface snapshot"),
    )
}

const SELECTED_BOUNDARY: &str = "user(Message, C)";

fn reported_boundaries(
    store: &SqliteConversationStore,
) -> Vec<(SurfaceRevision, String, MessageId)> {
    let revision = store.load_head().expect("head").revision;
    store
        .load_user_message_boundaries(revision)
        .expect("historical boundaries")
        .into_iter()
        .map(|boundary| {
            (
                boundary.surface_revision,
                shape(&MessageBlock::User(boundary.message.clone())),
                boundary.message.id,
            )
        })
        .collect()
}

fn compacted_source_and_its_fork(
    catalog: &SessionCatalog,
) -> (
    SqliteConversationStore,
    ConversationId,
    SqliteConversationStore,
    PreparedLineage,
    crate::tools::todo::TodoSnapshot,
) {
    let history = vec![
        user("source-user-a", "A"),
        todo_call("source-todo-call", "call-todo"),
        todo_result("source-todo-result", "call-todo", "Write the parser"),
        user("source-user-c", "C"),
    ];
    let (source_conversation, source_session, _source_node) = append_history(catalog, &history);
    let source_store = store_for(catalog, &source_session, &source_conversation);
    let expected = todo_list_of(&source_store);
    assert_eq!(expected.todos[0].content, "Write the parser");
    let compacted = compact_the_retired_span(&source_store);
    let activation = source_store
        .read_lineage_cut(compacted)
        .unwrap()
        .projections
        .iter()
        .last()
        .unwrap()
        .unwrap()
        .activation
        .clone();
    let cut = source_store
        .read_projection_lineage_cut(activation.ledger, activation.activation)
        .unwrap();
    let clone = catalog.prepare_projection_fork(&state(), &cut).unwrap();
    let clone_store = store_for(catalog, &clone.session_id, &clone.conversation_id);
    let source_facts = source_store
        .read_lineage_cut(compacted)
        .unwrap()
        .projections;
    let copied_facts = clone_store
        .read_lineage_cut(clone_store.load_head().unwrap().revision)
        .unwrap()
        .projections;
    assert_eq!(copied_facts.len(), source_facts.len());
    for (source, copied) in source_facts.iter().zip(copied_facts.iter()) {
        let (source, copied) = (source.unwrap(), copied.unwrap());
        assert_eq!(copied.activation.origin, source.activation.origin);
        assert!(copied.activation.destination_installation.is_some());
        assert_eq!(
            copied.candidate.summary_metadata,
            source.candidate.summary_metadata
        );
        assert_ne!(
            copied.candidate.checkpoint_id,
            source.candidate.checkpoint_id
        );
        clone_store
            .projection_checkpoint(&copied.candidate.checkpoint_id)
            .unwrap();
    }
    assert!(
        clone_store.read_events(None, 64).unwrap().events.is_empty(),
        "inherited checkpoint installation owns no destination execution fact"
    );
    (
        source_store,
        source_conversation,
        clone_store,
        clone,
        expected,
    )
}

#[test]
fn a_copy_branches_where_its_source_branches() {
    let (_directory, catalog, _config) = open_catalog();
    let (source_store, source_conversation, clone_store, clone, expected) =
        compacted_source_and_its_fork(&catalog);

    let source_boundaries = reported_boundaries(&source_store);
    let clone_boundaries = reported_boundaries(&clone_store);
    let positions = |boundaries: &[(SurfaceRevision, String, MessageId)]| {
        boundaries
            .iter()
            .map(|(revision, shape, _)| (*revision, shape.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        positions(&clone_boundaries),
        positions(&source_boundaries),
        "the copy offers the branch points the source offers, in the same \
             historical positions"
    );

    let fork = |store: &SqliteConversationStore,
                conversation: &ConversationId,
                boundaries: &[(SurfaceRevision, String, MessageId)]| {
        let (revision, _, message_id) = boundaries
            .iter()
            .find(|(_, shape, _)| shape == SELECTED_BOUNDARY)
            .expect("the selected boundary");
        catalog
            .prepare_fork_session(
                &state(),
                &lineage_at(store, conversation, *revision),
                message_id,
                crate::local_runtime::session::LineageSide::Before,
            )
            .expect("fork at the reported boundary")
    };
    let (source_fork, source_editor) =
        fork(&source_store, &source_conversation, &source_boundaries);
    let (clone_fork, clone_editor) = fork(&clone_store, &clone.conversation_id, &clone_boundaries);
    let source_fork_store = store_for(
        &catalog,
        &source_fork.session_id,
        &source_fork.conversation_id,
    );
    let clone_fork_store = store_for(
        &catalog,
        &clone_fork.session_id,
        &clone_fork.conversation_id,
    );

    assert_eq!(clone_editor, vec![text("C")]);
    assert_eq!(
        clone_editor, source_editor,
        "the same boundary is restored to the editor from either lineage"
    );
    assert_eq!(
        canonical_shapes(&clone_fork_store),
        canonical_shapes(&source_fork_store),
        "a fork of the copy inherits the canonical prefix a fork of the source \
             inherits"
    );
    assert_eq!(
        surface_shapes(&clone_fork_store),
        surface_shapes(&source_fork_store),
        "and shows what that fork shows"
    );

    assert!(
        !canonical_shapes(&clone_fork_store)
            .iter()
            .any(|shape| shape == SELECTED_BOUNDARY),
        "a fork cannot inherit the very message it hands back to the editor"
    );
    assert_eq!(
        todo_list_of(&clone_fork_store),
        expected,
        "and still inherits the conversation state in effect at that boundary"
    );
    assert_eq!(
        todo_list_of(&clone_fork_store),
        todo_list_of(&source_fork_store)
    );
}

#[test]
fn a_tree_node_of_a_copy_branches_where_its_source_branches() {
    let (_directory, mut catalog, _config) = open_catalog();
    let (source_store, source_conversation, clone_store, clone, expected) =
        compacted_source_and_its_fork(&catalog);

    let (source_session, _, _) = catalog
        .lineage(&first_session(&catalog), None)
        .map(|(node, state)| (first_session(&catalog), node, state))
        .expect("source lineage");
    catalog
        .publish_session(&clone, SessionNodeOrigin::New)
        .expect("publish independent clone before branching");
    let branch =
        |store: &SqliteConversationStore, session_id: &SessionId, conversation: &ConversationId| {
            let (revision, _, message_id) = reported_boundaries(store)
                .into_iter()
                .find(|(_, shape, _)| shape == SELECTED_BOUNDARY)
                .expect("the selected boundary");
            catalog
                .prepare_tree_node(
                    session_id,
                    &state(),
                    &lineage_at(store, conversation, revision),
                    &message_id,
                    crate::local_runtime::session::LineageSide::Before,
                )
                .expect("branch at the reported boundary")
        };
    let (source_node, source_editor) = branch(&source_store, &source_session, &source_conversation);
    let (clone_node, clone_editor) =
        branch(&clone_store, &clone.session_id, &clone.conversation_id);
    assert_eq!(clone_editor, vec![text("C")]);
    assert_eq!(clone_editor, source_editor);

    let source_node_store = store_for(
        &catalog,
        &source_node.session_id,
        &source_node.conversation_id,
    );
    let clone_node_store = store_for(
        &catalog,
        &clone_node.session_id,
        &clone_node.conversation_id,
    );
    assert_eq!(
        canonical_shapes(&clone_node_store),
        canonical_shapes(&source_node_store),
        "a branch of the copy inherits the canonical prefix a branch of the \
             source inherits"
    );
    assert!(
        !canonical_shapes(&clone_node_store)
            .iter()
            .any(|shape| shape == SELECTED_BOUNDARY),
        "a branch cannot inherit the very message it hands back to the editor"
    );
    assert_eq!(
        todo_list_of(&clone_node_store),
        expected,
        "and still inherits the conversation state in effect at that boundary"
    );
}

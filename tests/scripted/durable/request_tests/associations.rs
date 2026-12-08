//! Frozen association replay and materialization limits.
use super::manifest_store::{selected_snapshot, selected_tool_batch};
use super::*;
use crate::durable::sqlite::request::snapshot::load_request_snapshot_bounded;

#[test]
fn frozen_associations_survive_real_sqlite_reopen_and_new_append() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("associations.sqlite");
    let conversation = ConversationId::new("conv_7ac87de2-c758-7b2a-8ba9-000000000002");
    let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    store.projected_history().unwrap();
    store
        .append_canonical_batch(&selected_tool_batch("reopen-first"))
        .unwrap();
    let (first, request) = selected_snapshot(&store, 1);
    store
        .commit_model_turn_start(&[], &first, Utc::now())
        .unwrap();
    drop(store);
    let store = SqliteConversationStore::open(conversation, &path).unwrap();
    assert_eq!(
        store.load_request_snapshot(&first.request_id).unwrap(),
        first
    );
    assert_eq!(
        store.reconstruct_model_request(&first.request_id).unwrap(),
        request
    );
    store
        .append_canonical_batch(&selected_tool_batch("reopen-second"))
        .unwrap();
    let (second, request) = selected_snapshot(&store, 2);
    store
        .commit_model_turn_start(&[], &second, Utc::now())
        .unwrap();
    assert_eq!(
        store.reconstruct_model_request(&second.request_id).unwrap(),
        request
    );
    assert_eq!(
        store.load_request_snapshot(&first.request_id).unwrap(),
        first
    );
}

#[test]
fn compaction_replaces_associations_without_changing_old_request_cuts() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.projected_history().unwrap();
    store
        .append_canonical_batch(&selected_tool_batch("before-compaction"))
        .unwrap();
    let (old, old_request) = selected_snapshot(&store, 1);
    store
        .commit_model_turn_start(&[], &old, Utc::now())
        .unwrap();
    let candidate = crate::durable::sqlite::test_support::checkpoint_fixture(
        &store,
        "association-checkpoint",
        2,
        "summary with no tools",
    );
    store
        .commit_projection(
            crate::durable::sqlite::test_support::checkpoint_commit_fixture(
                &store, candidate, None,
            ),
        )
        .unwrap();
    let (compacted, compacted_request) = selected_snapshot(&store, 2);
    assert!(compacted.tool_associations.is_empty());
    store
        .commit_model_turn_start(&[], &compacted, Utc::now())
        .unwrap();
    store
        .append_canonical_batch(&selected_tool_batch("after-compaction"))
        .unwrap();
    let (tail, tail_request) = selected_snapshot(&store, 3);
    assert_eq!(tail.tool_associations.len(), 1);
    store
        .commit_model_turn_start(&[], &tail, Utc::now())
        .unwrap();
    for (snapshot, request) in [
        (old, old_request),
        (compacted, compacted_request),
        (tail, tail_request),
    ] {
        assert_eq!(
            store.load_request_snapshot(&snapshot.request_id).unwrap(),
            snapshot
        );
        assert_eq!(
            store
                .reconstruct_model_request(&snapshot.request_id)
                .unwrap(),
            request
        );
    }
}

#[test]
fn oversized_raw_wire_ids_preserve_the_original_flat_snapshot_byte_budget() {
    let store = store();
    store.initialize(&[]).unwrap();
    store.projected_history().unwrap();
    let mut messages = selected_tool_batch("large-raw-wire");
    let raw = ToolCallId::new("invalid provider wire label / 水".repeat(4000));
    let MessageBlock::Assistant(assistant) = &mut messages[0] else {
        unreachable!()
    };
    let AssistantContentBlock::ToolCall(call) = &mut assistant.content[0] else {
        unreachable!()
    };
    call.id.clone_from(&raw);
    let MessageBlock::Tool(result) = &mut messages[1] else {
        unreachable!()
    };
    result.tool_call_id = raw;
    store.append_canonical_batch(&messages).unwrap();
    let (snapshot, request) = selected_snapshot(&store, 1);
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    let expected = crate::durable::model::occurrence::canonical_associations(
        store.conversation_id(),
        &snapshot.request_id,
        &request,
    )
    .unwrap();
    assert_eq!(snapshot.tool_associations.as_slice(), expected.as_slice());
    let bytes = serde_json::to_vec(&snapshot).unwrap().len();
    assert!(
        bytes < 8192,
        "normalized wire labels do not retain the large raw ID"
    );
    let connection = store.lock().unwrap();
    assert_eq!(
        load_request_snapshot_bounded(
            &connection,
            store.conversation_id(),
            &snapshot.request_id,
            bytes
        )
        .unwrap(),
        snapshot
    );
    assert!(
        load_request_snapshot_bounded(
            &connection,
            store.conversation_id(),
            &snapshot.request_id,
            bytes - 1
        )
        .is_err()
    );
}

#[test]
fn tool_association_storage_budget_includes_request_bound_flat_array() {
    let store = store();
    store.initialize(&[]).unwrap();
    let messages: Vec<_> = (0..128)
        .flat_map(|turn| selected_tool_batch(&format!("budget-{turn}")))
        .collect();
    store.append_canonical_batch(&messages).unwrap();
    let (mut snapshot, _) = selected_snapshot(&store, 1);
    snapshot.identity.attempt_id = AttemptId::new("a".repeat(256 * 1024));
    snapshot.request_id = snapshot.identity.request_id();
    snapshot.provisional_message_id = snapshot.identity.provisional_message_id();
    snapshot
        .tool_associations
        .rebind_request(&snapshot.request_id);
    let Err(error) = store.commit_model_turn_start(&[], &snapshot, Utc::now()) else {
        panic!("the original 64 MiB metadata limit includes both request IDs per association");
    };
    assert!(error.to_string().contains("byte budget"), "{error}");
    let connection = store.lock().unwrap();
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM document_revisions", [], |row| row
                .get::<_, usize>(
                0
            ))
            .unwrap(),
        0,
    );
}

#[test]
fn rejected_bounded_association_read_never_materializes_the_flat_array() {
    let store = store();
    store.initialize(&[]).unwrap();
    let messages: Vec<_> = (0..32)
        .flat_map(|turn| selected_tool_batch(&format!("read-budget-{turn}")))
        .collect();
    store.append_canonical_batch(&messages).unwrap();
    let (snapshot, _) = selected_snapshot(&store, 1);
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    crate::durable::model::occurrence::MATERIALIZATIONS.with(|work| work.set(0));
    assert!(
        load_request_snapshot_bounded(
            &store.lock().unwrap(),
            store.conversation_id(),
            &snapshot.request_id,
            4096
        )
        .is_err()
    );
    assert_eq!(
        crate::durable::model::occurrence::MATERIALIZATIONS.with(std::cell::Cell::get),
        0,
        "the reader must enforce its byte budget before cloning every request-bound association"
    );
}

#[test]
#[allow(clippy::too_many_lines)] // Large valid fixture exercises every full historical association consumer.
fn large_assistant_preserves_associations_across_reload_retry_continuation_and_archive() {
    use rustx_types::message::types::ReasoningBlock;
    use rustx_types::model::replay::ReplayOrigin;
    use rustx_types::runtime::continuation::{
        OpenAiResponsesContinuation, ProviderContinuationState,
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("large-origins.sqlite");
    let conversation = ConversationId::new("conv_7ac87de2-c758-7b2a-8ba9-000000000003");
    let store = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
    store.initialize(&[]).unwrap();
    let mut content: Vec<_> = (0..1024)
        .map(|origin| {
            AssistantContentBlock::Reasoning(ReasoningBlock {
                origin: Some(ReplayOrigin {
                    binding: format!("origin-{origin}"),
                    protocol: ModelProtocol::OpenAiResponses,
                    model: "model".into(),
                }),
                text: Some("readable".into()),
                provider_state: Some(ProviderContinuationState::OpenAiResponses(
                    OpenAiResponsesContinuation::Stateless {
                        items: Vec::new().into(),
                    },
                )),
            })
        })
        .collect();
    let mut results = Vec::new();
    for call_index in 0..600 {
        let mut pair = selected_tool_batch(&format!("private-origins-{call_index}"));
        let MessageBlock::Assistant(assistant) = &pair[0] else {
            unreachable!()
        };
        let mut block = assistant.content[0].clone();
        let AssistantContentBlock::ToolCall(call) = &mut block else {
            unreachable!()
        };
        call.id = ToolCallId::new(format!("private-wire-{call_index}"));
        let wire_id = call.id.clone();
        content.push(block);
        let MessageBlock::Tool(result) = &mut pair[1] else {
            unreachable!()
        };
        result.tool_call_id = wire_id;
        result.occurrence.assistant_message_id = MessageId::new("private-origins-call");
        result.occurrence.block_index = ContentBlockIndex::new(1024 + call_index);
        results.push(pair[1].clone());
    }
    let mut messages = vec![MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("private-origins-call"),
        content,
    })];
    messages.extend(results);
    store.append_canonical_batch(&messages).unwrap();
    let (snapshot, request) = selected_snapshot(&store, 1);
    crate::model::adapter::validation::validate_request(
        &request,
        ModelProtocol::OpenAiChatCompletions,
    )
    .unwrap();
    store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    drop(store);
    let store = SqliteConversationStore::open(conversation, &path).unwrap();
    let reloaded = store.load_request_snapshot(&snapshot.request_id).unwrap();
    assert_eq!(reloaded, snapshot);
    assert_eq!(
        store
            .reconstruct_model_request(&snapshot.request_id)
            .unwrap(),
        request
    );
    let before = store.presentation_frontier().unwrap();
    let retried = store
        .commit_model_turn_start(&[], &snapshot, Utc::now())
        .unwrap();
    assert_eq!(
        retried.disposition,
        crate::durable::ModelTurnStartCommitDisposition::IdempotentReplay
    );
    assert_eq!(store.presentation_frontier().unwrap(), before);

    let output = MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: snapshot.provisional_message_id.clone(),
        content: vec![AssistantContentBlock::Reasoning(ReasoningBlock {
            origin: snapshot.invocation.replay_origin(),
            text: Some("accepted".into()),
            provider_state: Some(ProviderContinuationState::OpenAiResponses(
                OpenAiResponsesContinuation::Stateless {
                    items: Vec::new().into(),
                },
            )),
        })],
    });
    let source =
        rustx_types::runtime::continuation::AcceptedOutputContinuationSource::from_accepted_output(
            snapshot.request_id.clone(),
            store.conversation_id(),
            request.messages.semantic_fingerprint(),
            &output,
        )
        .unwrap();
    store.append_canonical(&output).unwrap();
    let (mut next, mut next_request) = selected_snapshot(&store, 2);
    next_request.continuation = Some(source.native_state.clone());
    next_request.continuation_source = Some(source);
    next.continuation = next_request.continuation.clone();
    next.tool_associations = crate::durable::model::occurrence::freeze_associations(
        &store.projected_history().unwrap(),
        &next.request_id,
        &next_request,
        None,
    )
    .unwrap();
    next.freeze_selected_input(
        store.conversation_id(),
        &next_request,
        &store.projected_history().unwrap().input_manifest,
    )
    .unwrap();
    store
        .commit_model_turn_start(&[], &next, Utc::now())
        .unwrap();
    assert_eq!(store.load_request_snapshot(&next.request_id).unwrap(), next);
    assert_eq!(
        store.reconstruct_model_request(&next.request_id).unwrap(),
        next_request
    );

    store.archive_barrier().unwrap();
    let through = store.archive_frontiers().unwrap().0.requests;
    let (ordinal, json) = store
        .archive_record(archive::Authority::Requests, 0, through)
        .unwrap()
        .unwrap();
    assert_eq!(json, serde_json::to_string(&snapshot).unwrap());
    let (_, json) = store
        .archive_record(archive::Authority::Requests, ordinal, through)
        .unwrap()
        .unwrap();
    assert_eq!(json, serde_json::to_string(&next).unwrap());
    store.archive_release().unwrap();
}

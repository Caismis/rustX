use super::super::PublicationHeader;
#[cfg(any(test, feature = "test-hooks"))]
use crate::CanonicalStore;
use crate::observation::{bounded::bounded_bytes, preflight::required_budget};
use crate::sqlite::SqliteConversationStore;
use crate::sqlite::observation::index::{index_message, index_message_capture};
use rusqlite::params;
use rustx_types::message::content::TextBlock;
use rustx_types::message::types::{AssistantContentBlock, AssistantMessageBlock, MessageBlock};
use rustx_types::runtime::identity::{ConversationId, MessageId, ToolCallId, ToolId};
use rustx_types::tools::types::ToolCall;

fn captured(message: &MessageBlock) -> (SqliteConversationStore, PublicationHeader) {
    let store = SqliteConversationStore::in_memory(ConversationId::new(
        "conv_36524fd8-f674-7fc2-8125-06d01fee0e18",
    ))
    .unwrap();
    store.initialize(&[]).unwrap();
    let draft = {
        let connection = store.lock().unwrap();
        connection
            .execute(
                "INSERT INTO entries(wire_conversation_id,id,context,kind,at,record) SELECT key,1,1,'message',0,json_object('id',?1,'message_ordinal',1,'surface_revision',1,'message',json(?2)) FROM conversations WHERE rowid=1",
                params![
                    message.id().as_str(),
                    serde_json::to_string(message).unwrap()
                ],
            )
            .unwrap();
        index_message_capture(&connection, message, Some(1), true, None, false, false)
            .unwrap()
            .unwrap()
    };
    (store, draft)
}
fn bytes(store: &SqliteConversationStore) -> Vec<u8> {
    store
        .lock()
        .unwrap()
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap()
}
#[test]
fn publication_header_reuse_bounds_a_wide_entry_cursor() {
    let (store, draft, message) = captured_at_budget(16_383);
    assert_eq!(bounded_bytes(&draft.header, 16_384).unwrap(), bytes(&store));
    let connection = store.lock().unwrap();
    let transaction = connection.unchecked_transaction().unwrap();
    let cursor = crate::TranscriptCursor::new(9_007_199_254_740_991);
    transaction.execute(
        "UPDATE entries SET id=?1,transcript_kind='message',transcript_rank=1 WHERE message_ordinal=1",
        [cursor.get()],
    ).unwrap();
    transaction.execute(
        "UPDATE entries SET header_json=CAST(json_set(header_json,'$.transcript_cursor',?1) AS BLOB) WHERE message_ordinal=1",
        [cursor.get()],
    ).unwrap();
    let patched = super::super::message(&transaction, message.id())
        .unwrap()
        .unwrap();
    assert_eq!(patched.transcript_cursor, Some(cursor));
    assert!(patched.display.is_some());
    assert!(serde_json::to_vec(&patched).unwrap().len() <= 16_384);
    assert!(required_budget(&patched, 128 * 1024).unwrap() > 16_384);
    assert!(bounded_bytes(&patched, 16_384).is_none());
    draft.rebind(&transaction, &message, 1).unwrap();
    let rebound: Vec<u8> = transaction
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let header = super::super::message(&transaction, message.id())
        .unwrap()
        .unwrap();
    assert_eq!(header.transcript_cursor, Some(cursor));
    assert!(header.display.is_none());
    assert_eq!(bounded_bytes(&header, 16_384).unwrap(), rebound);
    index_message(&transaction, &message, Some(1)).unwrap();
    let original: Vec<u8> = transaction
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rebound, original);
    transaction.rollback().unwrap();
}

#[test]
fn publication_header_recapture_admits_the_permanent_transcript_cursor_before_reuse() {
    let (store, draft, message) = captured_at_budget(16_383);
    assert_eq!(bounded_bytes(&draft.header, 16_384).unwrap(), bytes(&store));
    let connection = store.lock().unwrap();
    let transaction = connection.unchecked_transaction().unwrap();
    let cursor = crate::TranscriptCursor::new(9_007_199_254_740_991);
    transaction.execute(
        "UPDATE entries SET id=?1,transcript_kind='message',transcript_rank=1 WHERE message_ordinal=1",
        [cursor.get()],
    ).unwrap();
    let prepared = index_message_capture(
        &transaction,
        &message,
        Some(1),
        true,
        Some(cursor),
        false,
        false,
    )
    .unwrap()
    .unwrap();
    let admitted = super::super::message(&transaction, message.id())
        .unwrap()
        .unwrap();
    assert_eq!(admitted.transcript_cursor, Some(cursor));
    assert!(admitted.display.is_none());
    assert!(bounded_bytes(&admitted, 16_384).is_some());
    prepared.rebind(&transaction, &message, 1).unwrap();
    let rebound: Vec<u8> = transaction
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let header = super::super::message(&transaction, message.id())
        .unwrap()
        .unwrap();
    assert_eq!(header.transcript_cursor, Some(cursor));
    assert!(header.display.is_none());
    assert_eq!(bounded_bytes(&header, 16_384).unwrap(), rebound);
    index_message(&transaction, &message, Some(1)).unwrap();
    let original: Vec<u8> = transaction
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rebound, original);
    transaction.rollback().unwrap();
}

fn raw_message(name_length: usize) -> MessageBlock {
    let mut content = vec![
        AssistantContentBlock::Text(TextBlock {
            text: "x".repeat(1024)
        });
        8
    ];
    content.push(AssistantContentBlock::ToolCall(ToolCall {
        id: ToolCallId::new("budget-call"),
        tool_id: ToolId::new("budget-tool"),
        name: "n".repeat(name_length),
        arguments: serde_json::json!("x".repeat(12_000)),
        arguments_error: None,
    }));
    MessageBlock::Assistant(AssistantMessageBlock {
        aborted: false,
        id: MessageId::new("budget-raw"),
        content,
    })
}

fn captured_at_budget(budget: usize) -> (SqliteConversationStore, PublicationHeader, MessageBlock) {
    // The original arguments and text blocks always exceed whole-message
    // admission. The per-block Capture shape is fixed; only the retained Tool
    // name varies, so its conservative structural charge changes linearly.
    let (_, initial) = captured(&raw_message(2_000));
    let initial_budget = required_budget(&initial.header, 128 * 1024).unwrap();
    let name_length = 2_000_usize
        .checked_add(budget)
        .unwrap()
        .checked_sub(initial_budget)
        .unwrap();
    let message = raw_message(name_length);
    let (store, draft) = captured(&message);
    assert_eq!(required_budget(&draft.header, 128 * 1024), Some(budget));
    assert!(draft.header.display.is_some());
    (store, draft, message)
}

#[test]
fn canonical_append_preserves_the_original_header_admission_before_cursor_patch() {
    let (oracle, _, message) = captured_at_budget(16_383);
    let expected: Vec<u8> = oracle
        .lock()
        .unwrap()
        .query_row(
            "SELECT CAST(json_set(header_json,'$.transcript_cursor',1) AS BLOB) FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let expected_header: crate::observation::MessageHeader =
        serde_json::from_slice(&expected).unwrap();
    assert!(expected_header.display.is_some());
    assert!(expected.len() <= 16_384);
    let store = SqliteConversationStore::in_memory(oracle.conversation_id.clone()).unwrap();
    store.initialize(&[]).unwrap();
    store.append_canonical(&message).unwrap();
    let actual = bytes(&store);
    let actual_header: crate::observation::MessageHeader = serde_json::from_slice(&actual).unwrap();
    assert_eq!(actual_header, expected_header);
    assert!(actual.len() <= 16_384);
}

#[test]
fn publication_header_pretrim_draft_restores_display_after_shorter_original_raw_binding() {
    let (store, draft, message) = captured_at_budget(16_386);
    assert!(bounded_bytes(&draft.header, 16_384).is_none());
    assert!(
        super::super::message(&store.lock().unwrap(), message.id())
            .unwrap()
            .unwrap()
            .display
            .is_none()
    );
    let raw = serde_json::to_vec(&"x".repeat(12_000)).unwrap();
    let connection = store.lock().unwrap();
    crate::sqlite::content::store_raw_arguments(
        &connection,
        &crate::CanonicalRawToolArguments {
            message_id: message.id().clone(),
            block_index: rustx_types::message::types::ContentBlockIndex::new(8),
            bytes: raw,
        },
    )
    .unwrap();
    draft.rebind(&connection, &message, 1).unwrap();
    let restored = super::super::message(&connection, message.id())
        .unwrap()
        .unwrap();
    assert!(
        restored.display.is_some(),
        "pre-trim display survives the shorter exact descriptor"
    );
    assert!(required_budget(&restored, 128 * 1024).unwrap() <= 16_384);
    let rebound: Vec<u8> = connection
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    index_message(&connection, &message, Some(1)).unwrap();
    let original: Vec<u8> = connection
        .query_row(
            "SELECT header_json FROM entries WHERE message_ordinal=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rebound, original);
}

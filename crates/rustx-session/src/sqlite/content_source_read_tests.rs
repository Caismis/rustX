use super::*;

use crate::Session;
use rustx_identity::{AttemptId, MessageId, ToolId};
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{
    ContentBlockIndex, InboundKind, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_transcript::tools::todo::{TodoChild, TodoEffect, TodoSnapshot, TodoStatus, TodoTask};
use rustx_transcript::tools::types::{
    CODE_MODE_TOOL_ID, ToolCancellationPhase, ToolExecutionStatus,
};

fn fixture(id: &str) -> (Session, Source) {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    let message_id = MessageId::new(id);
    store
        .initialize(&[MessageBlock::User(UserMessageBlock {
            id: message_id.clone(),
            content: vec![UserContentBlock::Text(TextBlock {
                text: "exact 水 bytes".into(),
            })],
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        })])
        .unwrap();
    let source = Source::CanonicalMessageBlock {
        locator: CanonicalContentLocator::ByMessageId { message_id },
        block_index: ContentBlockIndex::new(0),
        component: CanonicalContentComponent::Payload,
    };
    (store, source)
}

#[test]
fn canonical_content_descriptor_and_read_resolve_the_source_once() {
    for id in ["bounded".to_owned(), "long-original-id".repeat(40)] {
        let (store, source) = fixture(&id);
        take_source_work();
        let reference = store
            .content_descriptor(&source, Rep::Utf8Text)
            .unwrap()
            .unwrap();
        assert_eq!(take_source_work(), (1, 0));
        if id.len() > 256 {
            assert!(matches!(
                reference.source,
                Source::CanonicalMessageBlock {
                    locator: CanonicalContentLocator::ByLedgerPosition { position: 1 },
                    ..
                }
            ));
        }
        assert_eq!(
            store
                .content_descriptor_at(&source, Rep::Utf8Text, 1)
                .unwrap(),
            Some(reference.clone())
        );
        assert_eq!(take_source_work(), (1, 0));
        let chunk = store.content_read(&reference, 0, 1024).unwrap();
        assert_eq!(take_source_work(), (1, 1));
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(&chunk.data_base64)
                .unwrap(),
            "exact 水 bytes".as_bytes()
        );
        let mut connection = store.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        let (bytes, end) = read_bytes_from(
            &transaction,
            store.conversation_id(),
            &reference,
            0,
            1024,
            ReadSource::Current,
        )
        .unwrap();
        assert_eq!(take_source_work(), (1, 0));
        assert_eq!(bytes, "exact 水 bytes".as_bytes());
        assert_eq!(end, chunk.end_offset);
    }
}

#[test]
fn canonical_tail_reads_stay_bounded_after_reopen() {
    for copies in [32_768, 524_288] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("range.sqlite");
        let id = ConversationId::generate();
        let text = "水\0\"\\".repeat(copies);
        let store = Session::open(id.clone(), &path).unwrap();
        store
            .initialize(&[crate::sqlite::test_support::user_message("large", &text)])
            .unwrap();
        drop(store);
        let store = Session::open_existing(id, &path).unwrap();
        let source = Source::CanonicalMessageBlock {
            locator: CanonicalContentLocator::ByLedgerPosition { position: 1 },
            block_index: ContentBlockIndex::new(0),
            component: CanonicalContentComponent::Payload,
        };
        let mut reference = store
            .content_descriptor(&source, Rep::Utf8Text)
            .unwrap()
            .unwrap();
        assert_eq!(reference.readable_end, text.len() as u64);
        for offset in [65_535, text.len() - 17, text.len()] {
            let page = store.content_read(&reference, offset as u64, 17).unwrap();
            assert_eq!(
                base64::engine::general_purpose::STANDARD
                    .decode(page.data_base64)
                    .unwrap(),
                &text.as_bytes()[offset..usize::try_from(page.end_offset).unwrap()]
            );
            assert!(last_read_work().1 <= 2 * 65_536);
        }
        assert_eq!(read_all(&store, &reference), text.as_bytes());
        let changed = rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE content_pages SET digest=zeroblob(32) WHERE seq=2",
                [],
            )
            .unwrap();
        assert_eq!(changed, 1);
        store.content_read(&reference, 0, 1).unwrap();
        assert!(store.content_read(&reference, 65_535, 2).is_err());
        reference.content_revision += 1;
        assert!(store.content_read(&reference, 0, 17).is_err());
    }
}

#[test]
fn content_pages_preserve_empty_values_and_reject_misaddressed_ranges() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    let connection = store.lock().unwrap();
    pages::store(&connection, "empty", &[]).unwrap();
    let empty = pages::lookup(&connection, "empty").unwrap().unwrap();
    assert_eq!(empty.len(), 0);
    assert_eq!(empty.range(&connection, 0, 0).unwrap(), Vec::<u8>::new());
    assert!(pages::store(&connection, "empty", b"conflict").is_err());

    let page = u64::from(CONTENT_READ_MAX_BYTES);
    let bytes = vec![0xff; 3 * CONTENT_READ_MAX_BYTES as usize];
    pages::store(&connection, "primary", &bytes).unwrap();
    let read = |key, offset| {
        pages::lookup(&connection, key)
            .unwrap()
            .unwrap()
            .range(&connection, offset, offset + 1)
    };
    connection
        .execute(
            "UPDATE content_pages SET key='other' WHERE key='primary' AND seq=1",
            [],
        )
        .unwrap();
    assert!(read("other", 0).is_err());
    connection
        .execute_batch(
            "UPDATE content_pages SET key='primary' WHERE key='other';
         DELETE FROM content_pages WHERE key='primary' AND seq=2;",
        )
        .unwrap();
    assert!(read("primary", page).is_err());
    assert_eq!(read("primary", page * 2).unwrap(), [0xff]);
    connection
        .execute(
            "UPDATE content_pages SET seq=2 WHERE key='primary' AND seq=3",
            [],
        )
        .unwrap();
    assert!(read("primary", page).is_err());
}

#[test]
fn large_raw_tool_arguments_preserve_whitespace_across_pages() {
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    let (message, _) = crate::sqlite::test_support::derived_enrichment_proposal();
    let message_id = message.id().clone();
    store.initialize(&[message]).unwrap();
    let block_index = rustx_transcript::message::types::ContentBlockIndex::new(0);
    let raw = format!("{{{}\"original\":true}}", " ".repeat(131_072));
    store_raw_arguments(
        &store.lock().unwrap(),
        &crate::CanonicalRawToolArguments {
            message_id: message_id.clone(),
            block_index,
            bytes: raw.as_bytes().to_vec(),
        },
    )
    .unwrap();
    let reference = store
        .content_descriptor(
            &Source::CanonicalMessageBlock {
                locator: CanonicalContentLocator::ByMessageId { message_id },
                block_index,
                component: CanonicalContentComponent::Payload,
            },
            Rep::RawJsonUtf8,
        )
        .unwrap()
        .unwrap();
    assert_eq!(read_all(&store, &reference), raw.as_bytes());
    assert_eq!(last_read_work(), (1, raw.len() - 131_072));
}

fn todo_messages(id: &str, status: ToolExecutionStatus, body: &str) -> [MessageBlock; 2] {
    use rustx_transcript::message::types::{ToolCallOccurrenceRef, ToolMessageBlock};
    let (mut owner, _) = crate::sqlite::test_support::derived_enrichment_proposal();
    let MessageBlock::Assistant(assistant) = &mut owner else {
        unreachable!()
    };
    let AssistantContentBlock::ToolCall(call) = &mut assistant.content[0] else {
        unreachable!()
    };
    call.tool_id = ToolId::new(CODE_MODE_TOOL_ID);
    call.name = "codemode".into();
    let mut result = crate::sqlite::test_support::success_result("");
    result.status = status;
    result.content.clear();
    for (child_sequence, content) in [(2, body), (5, "final task")] {
        result.todo_effects.push(TodoEffect {
            child: Some(TodoChild {
                attempt_id: AttemptId::new("attempt-todo"),
                child_sequence,
            }),
            snapshot: TodoSnapshot::new(vec![TodoTask {
                content: content.into(),
                status: TodoStatus::Pending,
            }])
            .unwrap()
            .into(),
        });
    }
    let tool = MessageBlock::Tool(ToolMessageBlock {
        id: MessageId::new(id),
        occurrence: ToolCallOccurrenceRef::new(assistant.id.clone(), ContentBlockIndex::new(0)),
        tool_call_id: call.id.clone(),
        tool_id: call.tool_id.clone(),
        result: result.into(),
    });
    [owner, tool]
}

fn read_all(store: &Session, reference: &ContentRef) -> Vec<u8> {
    let mut bytes = Vec::new();
    loop {
        let chunk = store
            .content_read(reference, bytes.len() as u64, CONTENT_READ_MAX_BYTES)
            .unwrap();
        bytes.extend(
            base64::engine::general_purpose::STANDARD
                .decode(chunk.data_base64)
                .unwrap(),
        );
        assert_eq!(bytes.len() as u64, chunk.end_offset);
        if chunk.next_offset.is_none() {
            assert_eq!(chunk.end_offset, reference.readable_end);
            return bytes;
        }
        assert_eq!(chunk.next_offset, Some(chunk.end_offset));
    }
}

#[test]
fn ordered_todo_effects_are_readable_after_unsuccessful_outer_settlement_and_reopen() {
    use rustx_transcript::runtime::types::CancellationReason;
    let body = "水\"\\".repeat(16_384);
    for (id, status) in [
        (
            "threw".to_owned(),
            ToolExecutionStatus::Failed {
                error: "script threw".into(),
            },
        ),
        (
            "cancelled".repeat(40),
            ToolExecutionStatus::Cancelled {
                phase: ToolCancellationPhase::DuringExecution,
                reason: CancellationReason::UserRequested,
            },
        ),
        ("timed-out".to_owned(), ToolExecutionStatus::TimedOut),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let conversation = ConversationId::generate();
        let store = Session::open(conversation.clone(), &path).unwrap();
        let messages = todo_messages(&id, status, &body);
        store.initialize(&messages).unwrap();
        let header = store.message_header(messages[1].id()).unwrap().unwrap();
        assert!(header.deferred);
        assert_eq!(header.block_count, 0);
        let binding = header
            .content
            .iter()
            .find(|b| b.path == ["display", "result", "todo_effects"])
            .unwrap();
        assert!(binding.deferred);
        let reference = binding.content_ref.as_ref();
        assert_eq!(reference.representation, Rep::CanonicalJsonV1);
        assert!(reference.readable_end > u64::from(CONTENT_READ_MAX_BYTES));
        let locator = if id.len() > 256 {
            assert!(header.display.is_none());
            CanonicalContentLocator::ByLedgerPosition { position: 2 }
        } else {
            let Some(MessageBlock::Tool(display)) = &header.display else {
                panic!("missing bounded result")
            };
            assert_eq!(display.result.todo_effects, []);
            CanonicalContentLocator::ByMessageId {
                message_id: messages[1].id().clone(),
            }
        };
        assert_eq!(reference.source, Source::todo_effects(locator));
        let metadata = header
            .content
            .iter()
            .find(|b| b.path == ["display"])
            .unwrap();
        assert!(metadata.content_ref.readable_end < u64::from(CONTENT_READ_MAX_BYTES));
        let document: serde_json::Value =
            serde_json::from_slice(&read_all(&store, &metadata.content_ref)).unwrap();
        let result = &document["result"];
        assert!(result.get("content").is_none() && result.get("todo_effects").is_none());
        assert_eq!(
            result["todo_effects_ref"],
            serde_json::to_value(reference).unwrap()
        );
        drop(store);
        let reopened = Session::open_existing(conversation, &path).unwrap();
        let published = reopened.latest_todo_publication().unwrap().unwrap();
        assert_eq!(published, messages[1]);
        let MessageBlock::Tool(tool) = &published else {
            unreachable!()
        };
        let effects = &tool.result.todo_effects;
        assert_eq!(
            read_all(&reopened, reference),
            canonical_json(effects).unwrap()
        );
        assert_eq!(
            rustx_transcript::tools::todo::published_snapshot(&published)
                .unwrap()
                .unwrap(),
            *effects[1].snapshot
        );
    }
}

#[test]
fn idle_history_requires_composed_todo_controls_for_native_publications() {
    let messages = todo_messages("result", ToolExecutionStatus::Success, "first task");
    let store = Session::in_memory(ConversationId::generate()).unwrap();
    store.initialize(&messages).unwrap();
    assert!(!store.has_idle_history().unwrap());
}

#[test]
fn todo_capture_defers_the_whole_list_even_when_the_message_fits() {
    for body in ["first task".to_owned(), "x".repeat(2048)] {
        let messages = todo_messages("result", ToolExecutionStatus::Success, &body);
        let store = Session::in_memory(ConversationId::generate()).unwrap();
        store.initialize(&messages).unwrap();
        let header = store.message_header(messages[1].id()).unwrap().unwrap();
        let Some(MessageBlock::Tool(display)) = &header.display else {
            panic!("missing result")
        };
        let MessageBlock::Tool(tool) = &messages[1] else {
            unreachable!()
        };
        let page = store
            .transcript_tool_headers(
                &store.observation_read_cut().unwrap(),
                &CanonicalContentLocator::ByLedgerPosition { position: 1 },
                0,
                1,
            )
            .unwrap();
        let foreground = crate::observation::tool::foreground(&page, &page.headers[0]).unwrap();
        let bindings = crate::observation::tool::content(&page.headers[0], &foreground);
        assert_eq!(
            foreground.committed_result.as_ref().unwrap().todo_effects,
            display.result.todo_effects
        );
        let metadata = header
            .content
            .iter()
            .find(|b| b.path == ["display"])
            .unwrap();
        let document: serde_json::Value =
            serde_json::from_slice(&read_all(&store, &metadata.content_ref)).unwrap();
        if body.len() > 1024 {
            assert!(foreground.committed_result_deferred && display.result.todo_effects.is_empty());
            let binding = bindings
                .iter()
                .find(|b| b.path == ["committed_result", "todo_effects"])
                .unwrap();
            assert_eq!(
                document["result"]["todo_effects_ref"],
                serde_json::to_value(&binding.content_ref).unwrap()
            );
            let mut invalid = binding.content_ref.as_ref().clone();
            let Source::CanonicalMessageBlock { block_index, .. } = &mut invalid.source else {
                unreachable!()
            };
            *block_index = ContentBlockIndex::new(1);
            assert!(store.content_read(&invalid, 0, 1).is_err());
        } else {
            assert_eq!(display.result.todo_effects, tool.result.todo_effects);
            assert!(!foreground.committed_result_deferred);
            assert_eq!(
                document["result"]["todo_effects"],
                serde_json::to_value(&tool.result.todo_effects).unwrap()
            );
            assert!(document["result"].get("todo_effects_ref").is_none());
        }
    }
}

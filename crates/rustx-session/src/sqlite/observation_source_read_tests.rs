use super::*;
use crate::Session;
use rustx_identity::MessageId;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{UserContentBlock, UserMessageBlock, UserSource};

#[test]
fn canonical_block_pages_read_the_message_body_after_cold_reopen() {
    for copies in [512, 2048] {
        compare_block_pages(copies);
    }
}

fn compare_block_pages(copies: usize) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("canonical-blocks.sqlite");
    let conversation = ConversationId::generate();
    let id = MessageId::new("canonical-block-owner");
    let message = MessageBlock::User(UserMessageBlock {
        id: id.clone(),
        content: ["first".to_owned(), "水".repeat(copies)]
            .into_iter()
            .map(|text| UserContentBlock::Text(TextBlock { text }))
            .collect(),
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: None,
    });
    let writer = Session::open(conversation.clone(), &path).unwrap();
    writer.initialize(&[message]).unwrap();
    let cut = writer.observation_read_cut().unwrap();
    drop(writer);
    let reader = Session::open_existing(conversation.clone(), &path).unwrap();
    let connection = reader.lock().unwrap();
    let first = blocks(&connection, &conversation, &cut, &id, 0, 1).unwrap();
    assert_eq!(first.next_offset, Some(1));
    assert_eq!(first.headers[0].value.as_ref().unwrap()["text"], "first");
    let second = blocks(&connection, &conversation, &cut, &id, 1, 1).unwrap();
    assert_eq!(second.total, 2);
    assert!(second.next_offset.is_none());
    assert!(second.headers[0].deferred);
    assert!(second.headers[0].value.is_none());
    assert_eq!(
        second.headers[0].content[0].content_ref.readable_end,
        3 * copies as u64
    );
    let before = crate::sqlite::content::last_read_work().0;
    let together = blocks(&connection, &conversation, &cut, &id, 0, 2).unwrap();
    assert_eq!(
        together.headers,
        [first.headers[0].clone(), second.headers[0].clone()]
    );
    let reads = crate::sqlite::content::last_read_work().0 - before;
    assert!(reads <= 1, "descriptor reads for {copies} copies: {reads}");
    assert!(matches!(
        blocks(&connection, &conversation, &cut, &id, 3, 1),
        Err(StoreError::InvalidReference(_))
    ));
}

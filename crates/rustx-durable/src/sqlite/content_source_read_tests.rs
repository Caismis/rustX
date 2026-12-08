use super::*;
#[cfg(test)]
use crate::{CanonicalStore, ObservationStore};
use crate::{ConversationStore, SqliteConversationStore};
use rustx_types::message::content::TextBlock;
use rustx_types::message::types::{
    ContentBlockIndex, InboundKind, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_types::runtime::identity::MessageId;

fn fixture(id: &str) -> (SqliteConversationStore, Source) {
    let store = SqliteConversationStore::in_memory(ConversationId::generate()).unwrap();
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
        let (bytes, end) =
            read_bytes(&transaction, store.conversation_id(), &reference, 0, 1024).unwrap();
        assert_eq!(take_source_work(), (1, 0));
        assert_eq!(bytes, "exact 水 bytes".as_bytes());
        assert_eq!(end, chunk.end_offset);
    }
}

#[test]
fn checkpoint_reopens_with_a_renderable_body() {
    for size in [13_000, 15_500] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        let conversation = ConversationId::generate();
        let db = SqliteConversationStore::open(conversation.clone(), &path).unwrap();
        db.initialize(&[]).unwrap();
        let attempt = response_start(&db, "study");
        let message = boundary_message("study", size);
        commit_boundary_message(&db, &attempt, &message);
        response_complete(&db, &attempt);
        drop(db);
        let db = SqliteConversationStore::open(conversation, &path).unwrap();
        let bytes: Vec<u8> = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT header_json FROM entries WHERE message_ordinal = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let item: crate::observation::MessageHeader = serde_json::from_slice(&bytes).unwrap();
        let paged = item.collections.iter().any(|f| {
            f.domain == "messages.ledger:1.blocks"
                && f.total == 2
                && f.loaded == 0
                && f.next_offset == Some(0)
        });
        let payload = item.content.iter().any(|binding| {
            matches!(
                binding.content_ref.source,
                crate::observation::content::ContentSource::CanonicalMessageBlock {
                    component: crate::observation::content::CanonicalContentComponent::Payload,
                    ..
                }
            )
        });
        assert_eq!(item.block_count, 2);
        assert!(
            item.display.is_some() || paged || payload,
            "unreachable body on reopen at {size}"
        );
        println!("renderable on reopen at {size}");
    }
}

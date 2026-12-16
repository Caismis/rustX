pub fn child_conversation_id(key: &str) -> rustx::runtime::identity::ConversationId {
    rustx::durable::sqlite::test_support::child_conversation_id(key)
}

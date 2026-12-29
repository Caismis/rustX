#[tokio::test]
async fn bootstrap_claims_after_job_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let id = ConversationId::new("conv_3e98d554-da03-7c85-899c-22164a246018");
    let store = crate::durable::SqliteConversationStore::in_memory(id.clone()).unwrap();
    let agent = AgentId::new("agent-a");
    let (_, config, _) = subagent_runtime_config_with_registry(
        &dir,
        id.as_str(),
        Arc::new(store),
        &id,
        &agent,
        &agent,
    )
    .await;
    let tools = config.tool_runtime.clone();
    let capability = config.capability.clone();
    tools.background().bind_job_owner(agent, Vec::new).unwrap();
    let error = ConversationRuntime::new(config).unwrap_err();
    assert!(
        matches!(&error, ConversationRuntimeError::Storage(message) if message.contains("Job ownership")),
        "{error:?}"
    );
    let tool_bound = tools.is_conversation_runtime_bound();
    let capability_bound = capability.is_conversation_runtime_bound();
    eprintln!("BOOTSTRAP job conflict tools={tool_bound} capability={capability_bound}");
    assert_eq!((tool_bound, capability_bound), (false, false));
}

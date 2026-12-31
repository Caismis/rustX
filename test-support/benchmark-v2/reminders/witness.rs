#[tokio::test]
async fn permission_mode_in_committed_history() {
    let mut observed = Vec::new();
    for consumed in [true, false] {
        let model = fake_model(stop_turn());
        let runtime = common::tool_runtime("conv_393d0148-e012-70f2-88f3-59c22ab51ae1");
        let store = runtime.durable_store();
        let capability = common::capability_lease(ToolRegistry::new(), &runtime).await;
        let mut policy = support::default_execution_policy();
        policy.last_permission_reminder_mode = consumed.then_some(policy.approval_mode);
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let result = AgentExecution::new(
            request(runtime.conversation_id().clone(), &model),
            capability.into_lease(),
            &cancellation,
            policy,
            context_runtime(&model, ContextAssembly::new()),
            &runtime,
            support::full_access_lifecycle(),
        )
        .unwrap()
        .run()
        .await;
        assert!(matches!(result.outcome, AttemptOutcome::Completed { .. }));
        let audit = common::durable_agent_result(result, store.as_ref());
        assert_eq!(audit.snapshot_history().len(), 1);
        let marker = "Execution permission mode: full_access.";
        let system = audit.snapshot_history()[0]
            .effective_system_prompt
            .contains(marker);
        let history = committed_context(&audit)
            .iter()
            .filter(|(source, _, text)| *source == UserSource::Runtime && text.contains(marker))
            .count();
        eprintln!("REMINDER consumed={consumed} system={system} history={history}");
        observed.push((system, history));
    }
    assert_eq!(observed, [(false, 0), (false, 1)]);
}

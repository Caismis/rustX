#[tokio::test]
async fn provider_overflow_witness() {
    use rustx::model::{AnthropicAdapterConfig, AnthropicMessagesAdapter, ModelProtocol};
    let mut observations = Vec::new();
    for code in ["BadRequestError", "invalid_request_error"] {
        let data = serde_json::json!({
            "type": "error",
            "error": {"type": code, "message": "Input exceeds maximum context length"}
        });
        let server = common::FixtureServer::start(move |_, _| {
            common::FixtureReply::body(
                200,
                "OK",
                "text/event-stream",
                format!("event: error\ndata: {data}\n\n"),
            )
        })
        .await;
        let adapter =
            AnthropicMessagesAdapter::new(AnthropicAdapterConfig::new("test", server.url("")));
        let input = common::simple_request(ModelProtocol::AnthropicMessages, "claude-test", "hi");
        let events = common::collect_events(&adapter, input).await;
        assert_eq!(server.attempt_count(), 1);
        let Some(ModelEvent::Failed { error }) = events.last() else {
            panic!("{events:?}")
        };
        assert_eq!(error.provider_code.as_deref(), Some(code));
        assert_eq!(
            error.message,
            format!("Anthropic stream error ({code}): Input exceeds maximum context length")
        );
        let model = fake_model(vec![
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(ModelEvent::Failed {
                    error: error.clone(),
                }),
            ],
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(text_delta(0, "retry ok")),
                FakeStep::Emit(done_with_usage(ModelFinishReason::Stop, 4)),
            ],
        ]);
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let summarizer =
            FakeContextSummarizer::new(vec![FakeSummaryStep::Return("summary-1".to_owned())]);
        let runtime = runtime_with(500, 0, 5, weighted(100, 10, 0), summarizer);
        let tool_runtime = common::tool_runtime(conversation().as_str());
        let capability = common::capability_lease(ToolRegistry::new(), &tool_runtime).await;
        let result = common::durable_agent_result(
            AgentExecution::new(
                request("attempt-1", vec![user("msg-user-1", "hi")], 0, &model),
                capability.into_lease(),
                &cancellation,
                crate::scripted_suites::support::default_execution_policy(),
                runtime,
                &tool_runtime,
                rustx::agent::AttemptLifecycle::inert(),
            )
            .unwrap()
            .run()
            .await,
            tool_runtime.durable_store().as_ref(),
        );
        let compacted = result
            .event_history
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::CompactionCompleted { .. }))
            .count();
        let completed = matches!(result.outcome, AttemptOutcome::Completed { .. });
        observations.push(format!(
            "{code}={:?},compactions={compacted},requests={},completed={completed}",
            error.kind,
            model.requests().len()
        ));
    }
    println!("OBS {}", observations.join(" "));
}

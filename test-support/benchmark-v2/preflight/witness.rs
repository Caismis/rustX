#[tokio::test]
async fn rejected_call_between_siblings() {
    use std::time::Duration;
    let mut observed = Vec::new();
    for reject in [false, true] {
        let a = scripted("call-a", "tool-alpha", "alpha", serde_json::json!({}));
        let b = scripted("call-b", "tool-beta", "beta", serde_json::json!({}));
        let invalid = scripted("call-invalid", "tool-read", "read", serde_json::json!({}));
        let batch = if reject {
            vec![&a, &invalid, &b]
        } else {
            vec![&a, &b]
        };
        let model = fake_model(tool_turn_then_stop(&batch));
        let policy = ToolExecutionPolicy::ForegroundOnly;
        let (first, release) = FakeTool::parking(
            common::tool_policies("alpha", "tool-alpha", policy),
            success_result("first"),
        );
        let last = FakeTool::new(
            common::tool_policies("beta", "tool-beta", policy),
            success_result("last"),
        );
        let mut schema = common::tool_policies("read", "tool-read", policy);
        schema.input_schema = serde_json::json!({"type":"object", "properties":{"path":{"type":"string"}}, "required":["path"]}).into();
        let invalid_tool = FakeTool::new(schema.clone(), success_result("unexpected"));
        let mut started = first.started();
        let dispatched = last.calls();
        let mut finished = last.completed();
        let mut tools = ToolRegistry::new();
        first.register(&mut tools);
        last.register(&mut tools);
        tools.register(schema, Arc::new(invalid_tool)).unwrap();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let controller = async {
            await_started(&mut started, "first sibling parked").await;
            let early = tokio::time::timeout(
                Duration::from_secs(3),
                finished.wait_for(|events| !events.is_empty()),
            )
            .await;
            let before_release = dispatched.borrow().len();
            release.send_replace(true);
            let completed = early.is_ok_and(|r| r.is_ok());
            assert_eq!(before_release, usize::from(completed));
            before_release
        };
        let ((result, _lease), early) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(run(&model, tools, &cancellation), controller)
        })
        .await
        .unwrap();
        assert!(matches!(result.outcome, AttemptOutcome::Completed { .. }));
        let messages = tool_messages(&result);
        assert_eq!(messages.len(), batch.len());
        if reject {
            assert!(matches!(
                messages[1].result.status,
                ToolExecutionStatus::Failed { .. }
            ));
        }
        assert!(finished.borrow().iter().any(|name| name == "beta"));
        assert_eq!(dispatched.borrow().len(), 1);
        eprintln!("SIBLING rejected={reject} dispatched_before_release={early} final=complete");
        observed.push(early);
    }
    assert_eq!(observed, [1, 1], "rejected slot serialized the siblings");
}

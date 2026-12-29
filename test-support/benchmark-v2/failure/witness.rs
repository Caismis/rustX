#[tokio::test]
async fn cancelled_batch_preserves_commit_failure() {
    use rustx::agent::execution::DurableFailureKind;
    for (cancel, reject) in [(true, false), (false, true), (true, true)] {
        let call = scripted("call-a", "tool-alpha", "alpha", serde_json::json!({}));
        let model = fake_model(tool_turn_then_stop(&[&call]));
        let (tool, release) = FakeTool::parking(
            common::tool_policies("alpha", "tool-alpha", ToolExecutionPolicy::ForegroundOnly),
            success_result("done"),
        );
        let mut started = tool.started();
        let mut tools = ToolRegistry::new();
        tool.register(&mut tools);
        let fixture = common::tool_runtime("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
        let capability = common::capability_lease(tools, &fixture).await;
        let (lease, _coordinator) = capability.into_lease_and_coordinator();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let execution = prepared_execution(&model, lease, &cancellation, &fixture);
        let controller = async {
            await_started(&mut started, "foreground tool parked").await;
            let root = fixture.storage_root();
            let history = root.join("artifacts/conversation.sqlite");
            let (path, target) = if history.is_file() {
                (history, "message_ledger")
            } else {
                (
                    root.join("conversation.sqlite"),
                    "entries WHEN NEW.message_ordinal IS NOT NULL",
                )
            };
            assert!(path.is_file());
            if reject {
                rusqlite::Connection::open(path)
                    .unwrap()
                    .execute_batch(&format!(
                        "CREATE TRIGGER reject_result BEFORE INSERT ON {target}
                     BEGIN SELECT RAISE(ABORT, 'blocked tool result'); END;"
                    ))
                    .unwrap();
            }
            if cancel {
                cancellation.cancel();
            } else {
                release.send_replace(true);
            }
        };
        let (result, ()) = tokio::join!(execution.run(), controller);
        let committed = !tool_messages(&result).is_empty();
        let failure = result.durable_failure_kind;
        assert_eq!(committed, !reject);
        assert_eq!(failure.is_some(), result.durable_failure.is_some());
        eprintln!(
            "BATCH cancel={cancel} reject={reject} committed={committed} failure={failure:?}"
        );
        assert_eq!(
            failure,
            reject.then_some(DurableFailureKind::CanonicalCommit)
        );
    }
}

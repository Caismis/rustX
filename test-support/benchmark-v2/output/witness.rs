#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_child_output() {
    for late_cancel in [false, true] {
        let plane = workflow_test_plane(1);
        let mut child = stage_workflow_child(&plane);
        let runtime = workflow_runtime(&plane);
        let program = snapshot_test_program("answer", "live output");
        let context = workflow_test_context(&plane);
        let (_, cancellation) = workflow_cancellation();
        let run = runtime.run_test_foreground(
            program,
            ToolCallId::new("live-output"),
            context,
            json!({}),
            cancellation,
        );
        tokio::pin!(run);
        tokio::select! {
            () = child.expect_delegate() => {},
            result = &mut run => panic!("Workflow finished before delegation: {result:?}"),
        }
        let id = plane.registry.all_snapshots().pop().unwrap().subagent_id;
        child
            .send_result(
                crate::runtime::subagent::ipc::ChildResultStatus::Succeeded,
                Some(r#"{"summary":"returned"}"#),
            )
            .await;
        plane.registry.wait_until_settled(&id).await.unwrap();
        let events = plane.store.read_events(None, 128).unwrap().events;
        assert!(events.iter().any(|item| matches!(
            &item.event,
            RuntimeEvent::WorkflowAgentOutputCommitted { subagent_id, .. } if subagent_id == &id
        )));
        if late_cancel {
            plane
                .registry
                .cancel(&id, CancellationReason::UserRequested)
                .unwrap();
        }
        match run.await {
            Ok(value) => {
                assert_eq!(value, json!({"answer":{"summary":"returned"}}));
                eprintln!("OUTPUT late_cancel={late_cancel} committed=true returned=true");
            }
            Err(error) => {
                assert!(matches!(
                    error.execution_status(),
                    crate::tools::types::ToolExecutionStatus::OutcomeUnknown { .. }
                ));
                panic!(
                    "OUTPUT late_cancel={late_cancel} committed=true returned=false unknown=true"
                );
            }
        }
    }
}

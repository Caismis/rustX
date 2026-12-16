use super::*;

fn delivery_program(result: &Value) -> Arc<WorkflowProgram> {
    let definition = serde_json::from_value(json!({
        "description":"Present the same file on two visits",
        "block":{
            "input":schema(json!({"passed":{"type":"boolean"}}), &["passed"]),
            "nodes":{
                "workflow_start":{"type":"start"},
                "repeat":{"type":"loop","loop_count":2,"loop_variables":[],
                    "body":{"nodes":{
                        "start":{"type":"start"},
                        "show":{"type":"tool","selector":{"origin":"builtin","name":"present"},
                            "arguments":{"type":"literal","value":{"files":[{"path":"report.txt"}]}},
                            "result":result,
                            "retry":{"max_retries":2,"interval_seconds":0.1},
                            "on_error":{"type":"default_value","value":{"text":"fallback"}}}
                    },"edges":[{"from":"start","to":"show"}]}},
                "done":{"type":"return","outputs":[{"variable":"passed","value_selector":["args","passed"]}]}
            },
            "edges":[{"from":"workflow_start","to":"repeat"},{"from":"repeat","to":"done"}]
        }
    })).unwrap();
    Arc::new(compile_test(definition).unwrap())
}

fn gate(
    runtime: &WorkflowRuntime,
    node: &str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (entered, arrived) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    *runtime.node_frontier.lock().unwrap() = Some(execution::NodeFrontierHook {
        node: node.into(),
        entered,
        release: wait,
    });
    (arrived, release)
}

#[tokio::test]
async fn workflow_delivery_commits_distinct_visits_before_outer_settlement() {
    for cancel in [false, true] {
        let plane = workflow_test_plane(1);
        let (context, _execution) = bound_plane(&plane, full_access_lifecycle());
        std::fs::write(plane.dir.path().join("workspace/report.txt"), "report").unwrap();
        let runtime = workflow_runtime(&plane);
        let (arrived, release) = gate(&runtime, "done");
        let (signal, cancellation) = workflow_cancellation();
        let mut outer = tokio::spawn(run_outer(
            runtime,
            delivery_program(&json!({"type":"text"})),
            context,
            cancellation,
        ));
        tokio::select! {
            result = &mut outer => panic!("Workflow ended before Return: {result:?}"),
            reached = arrived => reached.unwrap(),
        }
        let events = plane.store.read_events(None, 128).unwrap().events;
        let mut visits = Vec::new();
        for envelope in &events {
            if let RuntimeEvent::WorkflowDeliveryCommitted {
                invocation,
                after_nodes,
                files,
            } = &envelope.event
            {
                assert_eq!(
                    envelope.event_id,
                    rustx_types::events::types::workflow_delivery_event_id(invocation)
                );
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].name, "report.txt");
                assert_eq!(&files[0].snapshot.as_ref().unwrap().invocation, invocation);
                visits.push((*after_nodes, invocation));
            }
        }
        assert_eq!(visits.len(), 2);
        assert_eq!((visits[0].0, visits[1].0), (4, 6));
        assert_ne!(visits[0].1, visits[1].1);
        if cancel {
            signal.cancel();
        }
        release.send(()).unwrap();
        let (result, _) = outer.await.unwrap();
        assert_eq!(result.deliveries, []);
        if cancel {
            assert!(matches!(
                result.status,
                ToolExecutionStatus::Cancelled { .. }
            ));
        } else {
            assert_eq!(result.status, ToolExecutionStatus::Success);
            assert!(result.content.iter().any(|part| matches!(part, ToolResultContent::Json { value } if *value == json!({"passed":false}))));
        }
        assert_eq!(
            plane
                .store
                .read_events(None, 128)
                .unwrap()
                .events
                .iter()
                .filter(|event| matches!(
                    event.event,
                    RuntimeEvent::WorkflowDeliveryCommitted { .. }
                ))
                .count(),
            2
        );
    }
}

#[tokio::test]
async fn workflow_delivery_invalid_projection_uses_default_without_publishing_files() {
    let plane = workflow_test_plane(1);
    let (context, _execution) = bound_plane(&plane, full_access_lifecycle());
    std::fs::write(plane.dir.path().join("workspace/report.txt"), "report").unwrap();
    let program = delivery_program(&json!({
        "type":"json", "schema":schema(json!({"text":{"type":"string"}}), &["text"])
    }));
    let (_, cancellation) = workflow_cancellation();
    let (result, _) = run_outer(workflow_runtime(&plane), program, context, cancellation).await;
    assert_eq!(result.status, ToolExecutionStatus::Success);
    assert_eq!(result.deliveries, []);
    let events = plane.store.read_events(None, 128).unwrap().events;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.event, RuntimeEvent::WorkflowDeliveryCommitted { .. }))
    );
}

#[tokio::test]
async fn workflow_delivery_uncertain_commit_bypasses_retries_and_defaults() {
    let plane = workflow_test_plane(1);
    let (context, _execution) = bound_plane(&plane, full_access_lifecycle());
    std::fs::write(plane.dir.path().join("workspace/report.txt"), "report").unwrap();
    let runtime = workflow_runtime(&plane);
    let observations = runtime.observations.subscribe();
    let (arrived, release) = gate(&runtime, "show");
    let (_, cancellation) = workflow_cancellation();
    let outer = tokio::spawn(run_outer(
        runtime,
        delivery_program(&json!({"type":"text"})),
        context,
        cancellation,
    ));
    arrived.await.unwrap();
    plane.store.arm_fail_event_times(100);
    release.send(()).unwrap();
    let (result, _) = outer.await.unwrap();
    assert!(
        matches!(result.status, ToolExecutionStatus::OutcomeUnknown { .. }),
        "{:?}",
        result.status
    );
    assert_eq!(result.deliveries, []);
    assert_eq!(
        observations
            .borrow()
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::NativeToolInvocation {
                    fact: NativeInvocationFact::Started,
                    ..
                }
            ))
            .count(),
        1
    );
}

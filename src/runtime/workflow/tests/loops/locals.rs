//! Integration coverage for retained producer lifetimes and effect admission.
use super::*;

#[derive(Default)]
struct LargeResult {
    starts: AtomicUsize,
    extra_bytes: usize,
}

impl ToolExecutor for LargeResult {
    fn progress_capability(&self) -> crate::tools::deadline::ToolProgressCapability {
        crate::tools::deadline::ToolProgressCapability::None
    }

    fn start<'a>(
        &'a self,
        _: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                self.starts.fetch_add(1, Ordering::SeqCst);
                let overhead = br#"{"passed":true,"label":""}"#.len();
                let mut result = terminal(ToolExecutionStatus::Success);
                result.content = vec![ToolResultContent::Json {
                    value: json!({"passed":true, "label":"x".repeat(MAX_VALUE_BYTES - overhead + self.extra_bytes)}),
                }];
                result
            }),
            context.cancellation,
        )
    }
}

fn large_chain(keep_all: bool) -> WorkflowDefinition {
    let mut nodes = BTreeMap::new();
    let mut edges = Vec::new();
    let mut outputs = BTreeMap::new();
    for index in 0..6 {
        let id = format!("check_{index}");
        // Each effect reads only a Boolean, but the owning producer remains
        // live while any consumer could still select one of its fields.
        let passed = if index == 0 {
            json!({"type":"literal","value":true})
        } else {
            let previous = format!("check_{}", index - 1);
            edges.push(edge(&previous, &id));
            path(&[&previous, "passed"])
        };
        nodes.insert(
            id.clone(),
            serde_json::from_value(check_node(&json!({"type":"object","fields":{
                "passed":passed,"label":{"type":"literal","value":"go"}
            }})))
            .unwrap(),
        );
        if keep_all || index == 5 {
            outputs.insert(id.clone(), reference(&format!("{id}.passed")));
        }
    }
    nodes.insert("done".into(), return_node(outputs));
    edges.push(edge("check_5", "done"));
    base_definition("check_0", nodes, edges)
}

#[tokio::test]
async fn serial_mebibyte_results_release_after_their_last_reader() {
    let plane = workflow_test_plane(1);
    let executor = Arc::new(LargeResult::default());
    let value = run(
        &plane,
        workflow_runtime(&plane),
        executor.clone(),
        large_chain(false),
        json!({"task":"go"}),
    )
    .await
    .unwrap();
    assert_eq!(value, json!({"check_5":true}));
    assert_eq!(executor.starts.load(Ordering::SeqCst), 6);
}

#[tokio::test]
async fn simultaneous_producers_block_the_first_unfunded_effect() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let observations = runtime.observations.subscribe();
    let executor = Arc::new(LargeResult::default());
    let result = run(
        &plane,
        runtime,
        executor.clone(),
        large_chain(true),
        json!({"task":"go"}),
    )
    .await;
    // Three retained results fit. A fourth result plus its arguments cannot.
    assert_eq!(
        result,
        Err(WorkflowRunError::LimitExceeded(WorkflowLimit::RetainedData))
    );
    assert_eq!(executor.starts.load(Ordering::SeqCst), 3);
    assert!(!observations.borrow().iter().any(|event| matches!(event, RuntimeEvent::WorkflowNodeStarted { instance } if instance.node == "check_3")));
}

#[tokio::test]
async fn skipped_readers_do_not_keep_producers_alive() {
    let mut definition = large_chain(false);
    let block = &mut definition.block;
    block.nodes.insert("choose".into(), serde_json::from_value(json!({"type":"branch","cases":[{"id":"selected","condition":{"type":"boolean","value":{"type":"literal","value":true}}}]})).unwrap());
    // The unselected path is the only remaining reader of check_0.
    block
        .nodes
        .insert("check_1".into(), block.nodes["check_0"].clone());
    block.nodes.insert(
        "unused".into(),
        return_node(BTreeMap::from([
            ("first".into(), reference("check_0.passed")),
            ("last".into(), reference("check_0.passed")),
        ])),
    );
    block.edges.retain(|edge| edge.from != "check_0");
    block.edges.extend([
        edge("check_0", "choose"),
        branch_edge("choose", "check_1", WorkflowPort::case("selected")),
        branch_edge("choose", "unused", WorkflowPort::False),
    ]);
    // check_1, the last result and its successor fit with their arguments
    // only when the skipped reader has retired.
    block.nodes.insert(
        "done".into(),
        return_node(BTreeMap::from([
            ("first".into(), reference("check_1.passed")),
            ("last".into(), reference("check_5.passed")),
        ])),
    );
    let plane = workflow_test_plane(1);
    let executor = Arc::new(LargeResult::default());
    let output = run(
        &plane,
        workflow_runtime(&plane),
        executor.clone(),
        definition,
        json!({"task":"go"}),
    )
    .await
    .unwrap();
    assert_eq!(output, json!({"first":true,"last":true}));
    assert_eq!(executor.starts.load(Ordering::SeqCst), 6);
}

#[test]
fn oversized_tool_default_is_rejected_before_execution() {
    let mut definition = large_chain(false);
    let WorkflowNodeDefinition::Tool { on_error, .. } =
        definition.block.nodes.get_mut("check_0").unwrap()
    else {
        unreachable!()
    };
    *on_error = WorkflowValueErrorStrategy::DefaultValue {
        value: json!({"passed": false, "label": "x".repeat(MAX_VALUE_BYTES)}),
    };
    let error = compile_test(definition).unwrap_err();
    assert!(error.to_string().contains("default value"), "{error}");
}

#[tokio::test]
async fn oversized_settled_result_uses_the_default_without_repeating_the_effect() {
    let mut definition = base_definition(
        "check",
        BTreeMap::from([
            (
                "check".into(),
                serde_json::from_value(check_node(
                    &json!({"type":"literal","value":{"passed":true,"label":"go"}}),
                ))
                .unwrap(),
            ),
            (
                "done".into(),
                return_node(BTreeMap::from([(
                    "passed".into(),
                    reference("check.passed"),
                )])),
            ),
        ]),
        vec![edge("check", "done")],
    );
    let WorkflowNodeDefinition::Tool {
        retry, on_error, ..
    } = definition.block.nodes.get_mut("check").unwrap()
    else {
        unreachable!()
    };
    *retry = Some(WorkflowRetry {
        max_retries: 2,
        interval_seconds: rustx_types::Seconds::from_millis(100),
    });
    *on_error = WorkflowValueErrorStrategy::DefaultValue {
        value: json!({"passed":false,"label":"oversized"}),
    };
    let plane = workflow_test_plane(1);
    let executor = Arc::new(LargeResult {
        extra_bytes: 1,
        ..LargeResult::default()
    });
    let output = run(
        &plane,
        workflow_runtime(&plane),
        executor.clone(),
        definition,
        json!({"task":"go"}),
    )
    .await
    .unwrap();
    assert_eq!(output, json!({"passed":false}));
    assert_eq!(executor.starts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn known_iteration_export_overflow_stops_before_the_next_effect() {
    let mut definition = echo_iteration(&json!({"is_parallel":true,"parallel_nums":2}));
    definition.block.input = schema(
        json!({"items":{"type":"array","items":{"type":"string"}},"text":{"type":"string"}}),
        &["items", "text"],
    );
    let WorkflowNodeDefinition::Iteration { output, .. } =
        definition.block.nodes.get_mut("each").unwrap()
    else {
        unreachable!()
    };
    *output = reference("args.text");
    let plane = workflow_test_plane(1);
    let executor = checker(1);
    let output = run(
        &plane,
        workflow_runtime(&plane),
        executor.clone(),
        definition,
        json!({"items":["one","two"],"text":"x".repeat(MAX_VALUE_BYTES / 2)}),
    )
    .await;
    assert_eq!(
        output,
        Err(WorkflowRunError::LimitExceeded(WorkflowLimit::RetainedData))
    );
    assert_eq!(executor.starts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn parallel_rounds_fund_the_same_ordinals_in_both_completion_orders() {
    for first in [0, 1] {
        let plane = workflow_test_plane(1);
        let runtime = workflow_runtime(&plane);
        let mut observations = runtime.observations.subscribe();
        let (entered, mut entries) = tokio::sync::mpsc::unbounded_channel();
        let gates = Arc::new(RoundGates {
            fail: false,
            entered,
            gates: std::array::from_fn(|_| tokio::sync::Semaphore::new(0)),
            finished: AtomicUsize::new(0),
        });
        let task = run(
            &plane,
            runtime,
            gates.clone(),
            echo_iteration(&json!({"is_parallel":true,"parallel_nums":4})),
            json!({"items":["a","unknown","b","unknown"]}),
        );
        tokio::pin!(task);
        let mut initial = Vec::new();
        for _ in 0..3 {
            tokio::select! { entry = entries.recv() => initial.push(entry.unwrap()), result = &mut task => panic!("initial wave failed {result:?}") }
        }
        initial.sort_unstable();
        assert_eq!(initial, [0, 0, 1]);
        gates.gates[first].add_permits(1);
        tokio::select! {
            event = observations.wait_for(|events| events.iter().any(|event| matches!(event, RuntimeEvent::WorkflowLoopIterationSettled { .. }))) => { event.unwrap(); }
            result = &mut task => panic!("early terminal {result:?}"),
        }
        assert!(entries.try_recv().is_err());
        gates.gates[0].add_permits(2 - usize::from(first == 0));
        gates.gates[1].add_permits(usize::from(first == 0));
        tokio::select! { entry = entries.recv() => assert_eq!(entry, Some(1)), result = &mut task => panic!("fourth ordinal missing {result:?}") }
        assert_eq!(gates.finished.load(Ordering::SeqCst), 3);
        gates.gates[1].add_permits(1);
        assert_eq!(
            task.await.unwrap(),
            json!({"output":["gate","gate","gate","gate"]})
        );
    }
}

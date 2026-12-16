//! Multi-edge graphs use native nodes; no authored container owns parallelism.
use super::*;
fn empty_return() -> WorkflowNodeDefinition {
    WorkflowNodeDefinition::Return {
        outputs: Vec::new(),
    }
}
fn decision() -> WorkflowNodeDefinition {
    WorkflowNodeDefinition::Branch {
        cases: vec![crate::runtime::workflow::WorkflowBranchCase {
            id: "true".into(),
            condition: WorkflowPredicate::Boolean {
                value: WorkflowValue::Literal { value: json!(true) },
            },
        }],
    }
}
fn sibling_graph() -> WorkflowDefinition {
    WorkflowDefinition {
        description: "Concurrent paths and one join".into(),
        timeout_seconds: rustx_types::Seconds::from_millis(60_000),
        permissions: None,
        block: WorkflowBlock {
            input: schema(json!({}), &[]),
            nodes: BTreeMap::from([
                ("start".into(), WorkflowNodeDefinition::Start {}),
                ("left".into(), decision()),
                ("right".into(), decision()),
                ("done".into(), empty_return()),
                ("skipped".into(), empty_return()),
            ]),
            edges: vec![
                edge("start", "left"),
                edge("start", "right"),
                branch_edge("left", "done", WorkflowPort::True),
                branch_edge("left", "skipped", WorkflowPort::False),
                branch_edge("right", "done", WorkflowPort::True),
                branch_edge("right", "skipped", WorkflowPort::False),
            ],
        },
    }
}
#[test]
fn owner_can_raise_graph_capacity_without_raising_run_costs() {
    let mut graph = sibling_graph();
    graph.block.nodes.retain(|id, _| id == "start");
    graph.block.edges.clear();
    for i in 0..256 {
        let id = format!("end_{i}");
        graph.block.edges.push(edge("start", &id));
        graph.block.nodes.insert(id, empty_return());
    }
    assert!(matches!(
        compile_test(graph.clone()).unwrap_err().cause(),
        WorkflowCompileError::Capacity(_)
    ));
    let mut policy = WorkflowPolicy::default();
    policy.compile.nodes = 257;
    policy.run.steps = 7;
    assert!(authoring::analyze(&graph, None, &BTreeSet::new()).is_err());
    authoring::analyze_with_policy(&graph, None, &BTreeSet::new(), policy.compile).unwrap();
    let program = WorkflowProgram::compile_with_policy(
        WorkflowId::parse("test_workflow").unwrap(),
        graph,
        policy,
    )
    .unwrap();
    assert_eq!(program.inspect().policy_source, "frozen_deployment_policy");
    assert_eq!(program.inspect().caps["nodes"], 257);
    assert_eq!(program.inspect().conservative_steps, 7);
}

#[test]
fn proof_capacity_is_independent_of_graph_size_and_source_cannot_set_policy() {
    let mut policy = WorkflowPolicy::default();
    policy.compile.activation_nodes = 2;
    let id = WorkflowId::parse("test_workflow").unwrap();
    let error =
        WorkflowProgram::compile_with_policy(id.clone(), sibling_graph(), policy).unwrap_err();
    assert!(matches!(error.cause(), WorkflowCompileError::Capacity(_)));
    let mut source = serde_json::to_value(sibling_graph()).unwrap();
    source["policy"] = json!(WorkflowPolicy::default());
    assert!(serde_json::from_value::<WorkflowDefinition>(source).is_err());
    let mut policy = WorkflowPolicy::default();
    policy.run.parallel = 0;
    assert!(WorkflowProgram::compile_with_policy(id, sibling_graph(), policy).is_err());
}

#[test]
fn frozen_policy_changes_identity_but_never_the_source_document() {
    let id = WorkflowId::parse("test_workflow").unwrap();
    let compile = |policy| {
        WorkflowProgram::compile_document_with_policy(
            id.clone(),
            "same-revision",
            sibling_graph().into(),
            policy,
        )
        .unwrap()
    };
    let mut policy = WorkflowPolicy::default();
    let first = compile(policy);
    policy.run.agent_runs += 1;
    let second = compile(policy);
    assert_ne!(first.tool_identity(), second.tool_identity());
    assert_eq!(first.policy(), WorkflowPolicy::default());
    assert_eq!(second.policy(), policy);
    let catalog = WorkflowCatalog::new([second.clone()]).unwrap();
    assert_eq!(catalog.deployment_policy(), policy);
    assert!(matches!(
        WorkflowCatalog::with_policy([second.clone()], first.policy()),
        Err(WorkflowCatalogError::InconsistentPolicy)
    ));
    let encode = crate::runtime::workflow::snapshot::encode_snapshot_document;
    let (source, _, digest) = encode(first.run_snapshot()).unwrap();
    let (same, _, changed) = encode(second.run_snapshot()).unwrap();
    assert_eq!(source, same);
    assert_ne!(digest, changed);
    let mut restored: WorkflowRunDefinitionSnapshot =
        serde_json::from_slice(&serde_json::to_vec(second.run_snapshot().as_ref()).unwrap())
            .unwrap();
    assert_eq!(restored.policy, policy);
    restored.policy.run.parallel += 1;
    assert!(encode(&restored).is_err());
}

#[test]
fn real_start_and_every_port_allow_distinct_targets_but_never_duplicate_edges() {
    let mut definition = sibling_graph();
    definition.block.nodes.insert("also".into(), empty_return());
    definition
        .block
        .edges
        .push(branch_edge("left", "also", WorkflowPort::True));
    assert!(compile_test(definition.clone()).is_ok());
    definition
        .block
        .edges
        .push(branch_edge("left", "also", WorkflowPort::True));
    assert!(compile_test(definition).is_err());
    let mut definition = sibling_graph();
    definition.block.nodes.remove("start");
    assert!(matches!(
        compile_test(definition).unwrap_err().cause(),
        WorkflowCompileError::InvalidEntry(_)
    ));
}
#[test]
fn join_sees_both_parallel_producers_but_not_an_optional_conditional_producer() {
    let model = WorkflowNodeDefinition::Model {
        model: WorkflowModelPolicy::Session,
        messages: prompt("Return text", vec![text("Go.")]),
        output: WorkflowModelOutput::Text {},
        retry: None,
        on_error: WorkflowModelErrorStrategy::default(),
    };
    let mut definition = sibling_graph();
    definition.block.nodes = BTreeMap::from([
        ("start".into(), WorkflowNodeDefinition::Start {}),
        ("left".into(), model.clone()),
        ("right".into(), model),
        (
            "done".into(),
            return_node(BTreeMap::from([
                ("left".into(), reference("left.text")),
                ("right".into(), reference("right.text")),
            ])),
        ),
    ]);
    definition.block.edges = vec![
        edge("start", "left"),
        edge("start", "right"),
        edge("left", "done"),
        edge("right", "done"),
    ];
    assert!(compile_test(definition.clone()).is_ok());
    definition.block.nodes.insert("choose".into(), decision());
    definition.block.edges = vec![
        edge("start", "choose"),
        branch_edge("choose", "left", WorkflowPort::True),
        branch_edge("choose", "right", WorkflowPort::False),
        edge("left", "done"),
        edge("right", "done"),
    ];
    assert!(matches!(
        compile_test(definition).unwrap_err().cause(),
        WorkflowCompileError::InvalidReference(_)
    ));
}
#[test]
fn removed_parallel_type_and_entry_field_are_rejected_at_the_file_boundary() {
    let graph = sibling_graph();
    let mut value = serde_json::to_value(&graph).unwrap();
    value["block"]["entry"] = json!("left");
    assert!(serde_json::from_value::<WorkflowDefinition>(value).is_err());
    let mut value = serde_json::to_value(graph).unwrap();
    value["block"]["nodes"]["left"] = json!({"type":"parallel","branches":{}});
    assert!(serde_json::from_value::<WorkflowDefinition>(value).is_err());
}
#[cfg(unix)]
#[tokio::test]
async fn joins_wait_for_selected_paths_run_once_and_skip_inactive_returns() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let context = workflow_test_context(&plane);
    let (_, cancellation) = workflow_cancellation();
    let mut policy = WorkflowPolicy::default();
    // Five authored nodes, but only four will ever be admitted on this path.
    policy.run.steps = 4;
    let program = WorkflowProgram::compile_with_policy(
        WorkflowId::parse("test_workflow").unwrap(),
        sibling_graph(),
        policy,
    )
    .unwrap();
    let result = runtime
        .run_test_foreground(
            Arc::new(program),
            ToolCallId::new("graph-join"),
            context,
            json!({}),
            cancellation,
        )
        .await
        .unwrap();
    assert_eq!(result, json!({}));
    let snapshot = runtime.read_model.snapshot();
    assert_eq!(snapshot.runs[0].steps_consumed, 4);
    assert_eq!(snapshot.runs[0].steps_max, 4);
    let rows = &snapshot.runs[0].instances;
    assert_eq!(
        rows.iter()
            .filter(|row| row.node.as_deref() == Some("done"))
            .count(),
        1
    );
    assert!(
        !rows
            .iter()
            .any(|row| row.node.as_deref() == Some("skipped"))
    );
    assert!(
        rows.iter()
            .any(|row| row.kind == read_model::WorkflowNodeKind::Start)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn ordered_cases_take_only_the_first_match_and_otherwise_else() {
    for (first, second, expected) in [
        (true, true, "if"),
        (false, true, "elif"),
        (false, false, "else"),
    ] {
        let mut definition = sibling_graph();
        definition.block.nodes = BTreeMap::from([
            ("start".into(), WorkflowNodeDefinition::Start {}),
            (
                "choose".into(),
                WorkflowNodeDefinition::Branch {
                    cases: vec![
                        WorkflowBranchCase {
                            id: "true".into(),
                            condition: WorkflowPredicate::Boolean {
                                value: WorkflowValue::Literal {
                                    value: json!(first),
                                },
                            },
                        },
                        WorkflowBranchCase {
                            id: "second".into(),
                            condition: WorkflowPredicate::Boolean {
                                value: WorkflowValue::Literal {
                                    value: json!(second),
                                },
                            },
                        },
                    ],
                },
            ),
        ]);
        definition.block.edges = vec![edge("start", "choose")];
        for (id, port) in [
            ("if", WorkflowPort::True),
            ("elif", WorkflowPort::case("second")),
            ("else", WorkflowPort::False),
        ] {
            definition.block.nodes.insert(id.into(), empty_return());
            definition.block.edges.push(branch_edge("choose", id, port));
        }
        let plane = workflow_test_plane(1);
        let runtime = workflow_runtime(&plane);
        let (_, cancellation) = workflow_cancellation();
        runtime
            .run_test_foreground(
                Arc::new(compile_test(definition.clone()).unwrap()),
                ToolCallId::new("ordered-cases"),
                workflow_test_context(&plane),
                json!({}),
                cancellation,
            )
            .await
            .unwrap();
        let nodes = runtime.read_model.snapshot().runs[0]
            .instances
            .iter()
            .filter_map(|row| row.node.clone())
            .collect::<Vec<_>>();
        assert_eq!(nodes, ["start", "choose", expected]);
        let WorkflowNodeDefinition::Branch { cases } =
            definition.block.nodes.get_mut("choose").unwrap()
        else {
            unreachable!()
        };
        cases[1].id = "true".into();
        assert!(
            compile_test(definition).is_err(),
            "case identities must remain unique"
        );
    }
}

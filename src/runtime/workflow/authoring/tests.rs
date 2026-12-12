use super::*;
use WorkflowReferenceAvailability::{Available, Pending, Unavailable};
use WorkflowReferenceCompatibility::{Compatible, Incompatible, Unknown};
use serde_json::json;

// Metadata-free fixtures exercise the same production analysis entry point.
fn analyze(
    definition: &WorkflowDefinition,
    query: Option<&WorkflowAnalysisQuery>,
) -> Result<WorkflowCandidateAnalysis, &'static str> {
    super::analyze(definition, query, &BTreeSet::new())
}
fn analyze_with_schema_budget(
    definition: &WorkflowDefinition,
    query: Option<&WorkflowAnalysisQuery>,
    budget: SchemaBudget,
) -> Result<WorkflowCandidateAnalysis, &'static str> {
    super::analyze_with_schema_budget(
        definition,
        query,
        &BTreeSet::new(),
        super::WorkflowCompilePolicy::default(),
        budget,
    )
}

fn object(properties: Value, required: &[&str]) -> Value {
    field(
        json!({"type":"object", "required":required, "additionalProperties":false}),
        "properties",
        properties,
    )
}
fn definition(block: Value) -> WorkflowDefinition {
    serde_json::from_value(field(
        json!({"description":"Candidate analysis"}),
        "block",
        block,
    ))
    .unwrap()
}
fn field(mut value: Value, key: &str, content: Value) -> Value {
    value[key] = content;
    value
}
fn reference(path: &[&str]) -> Value {
    json!({"type":"reference", "path":path})
}
fn model() -> Value {
    json!({"type":"model", "messages":[{"role":"system","content":[]}], "output":{"type":"text"}})
}
fn done() -> Value {
    json!({"type":"return","outputs":[]})
}
fn query(node: &str, field: WorkflowConsumerField, path: &[&str]) -> WorkflowAnalysisQuery {
    WorkflowAnalysisQuery {
        consumer: WorkflowConsumerAddress {
            address: WorkflowNodeAddress {
                block: vec![],
                node: node.into(),
            },
            field,
            path: vec![],
        },
        search: String::new(),
        reference: Some(path.iter().map(|s| (*s).into()).collect()),
        limit: 128,
    }
}
fn selected(
    definition: &WorkflowDefinition,
    query: &WorkflowAnalysisQuery,
) -> WorkflowReferenceChoice {
    analyze(definition, Some(query)).unwrap().selected.unwrap()
}

fn selected_and_catalog(analysis: &WorkflowCandidateAnalysis) -> [&WorkflowReferenceChoice; 2] {
    let selected = analysis.selected.as_ref().unwrap();
    [
        selected,
        catalog(analysis, &selected.path).unwrap_or(selected),
    ]
}
/// The catalog lists an object output's fields, never the whole object.
fn catalog<'a>(
    analysis: &'a WorkflowCandidateAnalysis,
    path: &[String],
) -> Option<&'a WorkflowReferenceChoice> {
    let found = analysis
        .references
        .iter()
        .find(|choice| choice.path == path);
    assert!(found.is_some() || path.len() == 1);
    found
}
fn selected_and_unknown_root(
    analysis: &WorkflowCandidateAnalysis,
) -> [&WorkflowReferenceChoice; 2] {
    let selected = analysis.selected.as_ref().unwrap();
    assert!(selected.path.len() > 1);
    assert!(
        analysis
            .references
            .iter()
            .all(|choice| choice.path != selected.path)
    );
    [
        selected,
        catalog(analysis, &selected.path[..1]).unwrap_or(selected),
    ]
}
fn text_candidate() -> WorkflowDefinition {
    definition(
        json!({"input":object(json!({}), &[]), "nodes": {"workflow_start":{"type":"start"},"text":model(), "done":done()},"edges": [{"from":"workflow_start","to":"text"},{"from":"text", "to":"done"}],}),
    )
}

#[test]
fn content_consumer_distinguishes_declared_reports_objects_and_byte_offsets() {
    let candidate = definition(json!({
        "input":object(json!({"report":{"type":"object","x-rustx-content-ref":true},
            "ordinary":{"type":"object"},"cursor":{"type":"integer"}}), &["report","ordinary","cursor"]),
        "nodes":{"start":{"type":"start"},"page":{"type":"read_content",
            "source":reference(&["args","report"]),"offset":reference(&["args","cursor"]),"limit":1},"done":done()},
        "edges":[{"from":"start","to":"page"},{"from":"page","to":"done"}]
    }));
    for (field, key, expected) in [
        (WorkflowConsumerField::TransformInput, "report", Compatible),
        (
            WorkflowConsumerField::TransformInput,
            "ordinary",
            Incompatible,
        ),
        (WorkflowConsumerField::ContentOffset, "cursor", Compatible),
        (WorkflowConsumerField::ContentOffset, "report", Incompatible),
    ] {
        let choice = selected(&candidate, &query("page", field, &["args", key]));
        assert_eq!(choice.availability, Available);
        assert_eq!(choice.compatibility, expected);
    }
}

#[test]
fn declarations_and_lexical_proofs_do_not_require_a_valid_program() {
    let mut candidate = text_candidate();
    assert!(
        super::super::WorkflowProgram::compile(
            super::super::WorkflowId::parse("candidate").unwrap(),
            candidate.clone()
        )
        .is_err(),
        "unfinished messages"
    );
    let mut query = query(
        "done",
        WorkflowConsumerField::ReturnOutput,
        &["text", "text"],
    );
    let analysis = analyze(&candidate, Some(&query)).unwrap();
    assert_eq!(analysis.outputs.len(), 1);
    assert_eq!(
        analysis.outputs[0].schema,
        Some(super::super::WorkflowModelOutput::Text {}.schema())
    );
    assert_eq!(analysis.selected.as_ref().unwrap().availability, Available);
    assert_eq!(analysis.selected.as_ref().unwrap().compatibility, Unknown);
    query.reference = Some(vec!["text".into(), "text".into(), "text".into()]);
    assert_eq!(
        selected(&candidate, &query).availability,
        Unavailable,
        "text.text is a string, with no invented .text"
    );
    candidate.block.edges.clear();
    query.reference = Some(vec!["text".into(), "text".into()]);
    assert_eq!(selected(&candidate, &query).availability, Pending);
    assert!(analyze(&candidate, Some(&query)).unwrap().incomplete);
    assert_eq!(analyze(&candidate, None).unwrap().outputs.len(), 1);
}

#[test]
fn a_real_node_named_result_retains_its_producer_identity() {
    let mut candidate = text_candidate();
    let mut node = candidate.block.nodes.remove("text").unwrap();
    let WorkflowNodeDefinition::Model { messages, .. } = &mut node else {
        panic!("Model")
    };
    *messages = serde_json::from_value(json!([{"role":"system","content":[{"type":"literal","value":"Return text"}]},{"role":"user","content":[{"type":"literal","value":"Go."}]}])).unwrap();
    candidate.block.nodes.insert("result".into(), node);
    for edge in &mut candidate.block.edges {
        if edge.from == "text" {
            edge.from = "result".into();
        }
        if edge.to == "text" {
            edge.to = "result".into();
        }
    }
    candidate.block.nodes.insert(
        "done".into(),
        serde_json::from_value(json!({"type":"return","outputs":[{"variable":"summary","value_selector":["result","text"]}]})).unwrap(),
    );
    super::super::WorkflowProgram::compile(
        super::super::WorkflowId::parse("result-producer").unwrap(),
        candidate.clone(),
    )
    .unwrap();
    let query = query(
        "done",
        WorkflowConsumerField::ReturnOutput,
        &["result", "text"],
    );
    let choice = selected(&candidate, &query);
    assert_eq!(choice.availability, Available);
    assert_eq!(
        choice.producer,
        Some(WorkflowNodeAddress {
            block: vec![],
            node: "result".into()
        })
    );
}

#[test]
fn actual_editor_unselected_identities_are_analyzable_but_never_compiled() {
    let cases = [
        (
            json!({"type":"agent","profile":"","task":[reference(&["args"])],"output":{"type":"json_schema","schema":object(json!({}),&[])}}),
            WorkflowConsumerField::Task,
        ),
        (
            json!({"type":"model","model":{"mode":"explicit","model":"","request_params":{}},"messages":[{"role":"system","content":[]},{"role":"user","content":[reference(&["args"])]}],"output":{"type":"text"}}),
            WorkflowConsumerField::Message { index: 1 },
        ),
        (
            json!({"type":"tool","selector":{"origin":"source","source_id":"","name":"read"},"arguments":reference(&["args"]),"result":{"type":"text"}}),
            WorkflowConsumerField::Arguments,
        ),
        (
            json!({"type":"tool","selector":{"origin":"builtin","name":""},"arguments":reference(&["args"]),"result":{"type":"text"}}),
            WorkflowConsumerField::Arguments,
        ),
    ];
    for (node, field) in cases {
        let mut value = serde_json::to_value(text_candidate()).unwrap();
        value["block"]["nodes"]["text"] = node.clone();
        // Exactly the browser candidate spelling, without substitution or
        // removal of unselected fields before native deserialization.
        let candidate: WorkflowDefinition = serde_json::from_value(value).unwrap();
        assert_eq!(
            serde_json::to_value(&candidate).unwrap()["block"]["nodes"]["text"],
            node
        );
        let analysis = analyze(&candidate, Some(&query("text", field, &["args"]))).unwrap();
        assert!(analysis.outputs[0].schema.is_some());
        assert_eq!(analysis.selected.unwrap().availability, Available);
        assert!(
            super::super::WorkflowProgram::compile(
                super::super::WorkflowId::parse("unselected").unwrap(),
                candidate
            )
            .is_err()
        );
    }
}

#[test]
fn required_paths_whole_objects_arrays_and_type_compatibility_use_native_proofs() {
    let mut candidate = text_candidate();
    candidate.block.input = object(
        json!({
            "required":{"type":"object", "properties":{"items":{"type":"array", "items":{"type":"string"}}}, "required":["items"], "additionalProperties":false},
            "optional":{"type":"string"}, "flag":{"type":"boolean"}
        }),
        &["required", "flag"],
    );
    let mut query = query("done", WorkflowConsumerField::ReturnOutput, &["args"]);
    assert_eq!(selected(&candidate, &query).availability, Available);
    for path in [vec!["args", "required"], vec!["args", "required", "items"]] {
        query.reference = Some(path.iter().map(|s| (*s).into()).collect());
        assert_eq!(selected(&candidate, &query).availability, Available);
    }
    for path in [
        vec!["args", "optional"],
        vec!["args", "required", "items", "0"],
        vec!["no_producer"],
    ] {
        query.reference = Some(path.iter().map(|s| (*s).into()).collect());
        assert_eq!(selected(&candidate, &query).availability, Unavailable);
    }
}

fn finite_join_candidate(
    contract: &Value,
    producer: &str,
    joined: bool,
    tool_consumer: bool,
) -> (WorkflowDefinition, WorkflowConsumerField) {
    let tool = |schema: &Value, arguments: Value| {
        json!({"type":"tool", "selector":{"origin":"builtin","name":"read"},
            "arguments":arguments, "result":{"type":"json","schema":schema}})
    };
    let mut nodes = json!({
        "source":tool(contract, json!({"type":"literal","value":{}}))
    });
    let mut edges = vec![];
    if joined {
        nodes["gate"] = json!({"type":"branch","cases": [{"id":"true", "condition":{"type":"boolean",
            "value":{"type":"literal","value":true}}}]});
        for side in ["left", "right"] {
            nodes[side] = field(
                model(),
                "messages",
                json!([{"role":"system","content":[{"type":"literal","value":"Return text"}]},{"role":"user","content":[{"type":"literal","value":"Go."}]}]),
            );
            edges.push(json!({"from":"gate","to":side,
                "port":if side == "left" { "true" } else { "false" }}));
            edges.push(json!({"from":side,"to":"sink"}));
        }
        edges.push(json!({"from":"source","to":"gate"}));
    } else {
        edges.push(json!({"from":"source","to":"sink"}));
    }
    let consumer_field = if tool_consumer {
        nodes["sink"] = tool(&json!({"type":"object"}), reference(&[producer]));
        nodes["done"] = done();
        edges.push(json!({"from":"sink","to":"done"}));
        WorkflowConsumerField::Arguments
    } else {
        nodes["sink"] = done();
        WorkflowConsumerField::ReturnOutput
    };
    let candidate = definition(
        json!({"input":contract, "nodes": ({ let mut nodes = serde_json::to_value(nodes).unwrap(); nodes.as_object_mut().unwrap().insert("workflow_start".into(), serde_json::json!({"type":"start"})); nodes }),"edges": ({ let mut edges = serde_json::to_value(edges).unwrap(); edges.as_array_mut().unwrap().insert(0, serde_json::json!({"from":"workflow_start","to":"source"})); edges }),}),
    );
    (candidate, consumer_field)
}

#[test]
fn joins_preserve_producer_identity_independently_of_finite_contract_assignability() {
    for values in [
        json!([{"x":"ok"}, {"x":"also ok"}]),
        json!([{"x":"ok"}, {}]),
        json!([{"x":"ok"}, {"x":1}]),
    ] {
        let contract = json!({"type":"object", "properties":{"x":{"type":"string"}},
            "required":["x"], "enum":values});
        for producer in ["source", "args"] {
            for joined in [false, true] {
                for tool_consumer in [false, true] {
                    let (candidate, consumer_field) =
                        finite_join_candidate(&contract, producer, joined, tool_consumer);
                    super::super::WorkflowProgram::compile(
                        super::super::WorkflowId::parse("finite-join").unwrap(),
                        candidate.clone(),
                    )
                    .unwrap();
                    let report = analyze(
                        &candidate,
                        Some(&query("sink", consumer_field, &[producer])),
                    )
                    .unwrap();
                    assert!(!report.incomplete && !report.truncated);
                    for choice in selected_and_catalog(&report) {
                        assert_eq!(choice.availability, Available);
                        assert_eq!(choice.schema.as_ref(), Some(&contract));
                        assert_eq!(choice.compatibility, Unknown);
                        assert!(choice.diagnostic.is_none());
                    }
                }
            }
        }
    }
}

#[test]
fn joins_intersect_predecessor_values_and_never_export_branch_business_data() {
    let candidate = definition(
        json!({"input":object(json!({"flag":{"type":"boolean"}}), &["flag"]), "nodes": {"workflow_start":{"type":"start"},
            "gate":{"type":"branch","cases": [{"id":"true", "condition":{"type":"boolean", "value":reference(&["args","flag"])}}]},
            "left":model(), "right":model(), "done":done()},"edges": [{"from":"workflow_start","to":"gate"},{"from":"gate","to":"left","port":"true"},{"from":"gate","to":"right","port":"false"},{"from":"left","to":"done"},{"from":"right","to":"done"}],}),
    );
    for producer in ["left", "right", "gate", "done"] {
        assert_eq!(
            selected(
                &candidate,
                &query("done", WorkflowConsumerField::ReturnOutput, &[producer])
            )
            .availability,
            Unavailable
        );
    }
    assert_eq!(
        selected(
            &candidate,
            &query(
                "done",
                WorkflowConsumerField::ReturnOutput,
                &["args", "flag"]
            )
        )
        .availability,
        Available
    );
    assert_eq!(analyze(&candidate, None).unwrap().outputs.len(), 2);
}

#[test]
fn bodies_see_around_them_their_container_and_their_own_nodes() {
    let contract = object(
        json!({"ok":{"type":"boolean"},"list":{"type":"array","items":{"type":"string"}}}),
        &["ok", "list"],
    );
    let body = json!({"nodes": {"start":{"type":"start"},"private":model(),
        "save":{"type":"assigner","items":[{"variable":["repeat","ok"],"operation":"overwrite","value":reference(&["private","text"])}]}},
        "edges": [{"from":"start","to":"private"},{"from":"private","to":"save"}]});
    let candidate = definition(
        json!({"input":contract, "nodes": {"workflow_start":{"type":"start"},
            "repeat":{"type":"loop","loop_count":2,
                "loop_variables":[{"label":"ok","var_type":"boolean","value":reference(&["args","ok"])}],
                "break_condition":{"type":"boolean","value":reference(&["repeat","ok"])},"body":body},
            "each":{"type":"iteration","iterator":reference(&["args","list"]),"output":reference(&["each","item"]),
                "body":{"nodes":{"start":{"type":"start"}}}},
            "done":done()},
            "edges": [{"from":"workflow_start","to":"repeat"},{"from":"repeat","to":"each"},{"from":"each","to":"done"}]}),
    );
    let inside = |field, path: &[&str]| {
        let mut query = query("save", field, path);
        query.consumer.address.block = vec![WorkflowBlockStep {
            node: "repeat".into(),
        }];
        selected(&candidate, &query)
    };
    let assigned = WorkflowConsumerField::AssignerValue { index: 0 };
    for path in [&["args", "ok"][..], &["repeat", "ok"], &["private", "text"]] {
        assert_eq!(
            inside(assigned.clone(), path).availability,
            Available,
            "{path:?}"
        );
    }
    assert_eq!(
        inside(assigned.clone(), &["repeat", "ok"]).producer,
        Some(WorkflowNodeAddress {
            block: Vec::new(),
            node: "repeat".into()
        }),
        "a container's variables are its own"
    );
    assert_eq!(
        inside(assigned.clone(), &["private", "text"]).producer,
        Some(WorkflowNodeAddress {
            block: vec![WorkflowBlockStep {
                node: "repeat".into()
            }],
            node: "private".into()
        }),
    );
    assert_eq!(
        inside(assigned, &["each"]).availability,
        Unavailable,
        "later root nodes are not around the body"
    );
    let mut until = query(
        "repeat",
        WorkflowConsumerField::BreakCondition,
        &["private", "text"],
    );
    until.consumer.path = vec![WorkflowExpressionStep::Value];
    assert_eq!(
        selected(&candidate, &until).availability,
        Available,
        "a round's nodes"
    );
    until.reference = Some(vec!["repeat".into(), "ok".into()]);
    assert_eq!(selected(&candidate, &until).availability, Available);
    let mut item = query(
        "each",
        WorkflowConsumerField::IterationOutput,
        &["each", "item"],
    );
    item.consumer.path = Vec::new();
    let item = selected(&candidate, &item);
    assert_eq!(item.availability, Available);
    assert_eq!(item.schema, Some(json!({"type":"string"})));
    // As the compiler, an Iteration that outputs its own item is typed by it.
    let outputs = analyze(&candidate, None).unwrap().outputs;
    let each = outputs
        .iter()
        .find(|output| output.producer.node == "each")
        .unwrap();
    assert_eq!(
        each.schema.as_ref().unwrap()["properties"]["output"],
        json!({"type":"array","items":{"type":"string"}})
    );
    for (path, availability) in [
        (&["repeat", "ok"][..], Available),
        (&["each", "output"], Available),
        (&["private"], Unavailable),
    ] {
        assert_eq!(
            selected(
                &candidate,
                &query("done", WorkflowConsumerField::ReturnOutput, path)
            )
            .availability,
            availability,
            "{path:?}"
        );
    }
}

#[test]
fn external_tool_expected_types_stay_unknown_and_bad_output_contracts_stay_pending() {
    let mut candidate = text_candidate();
    candidate.block.nodes.insert("text".into(), serde_json::from_value(json!({"type":"tool","selector":{"origin":"source","source_id":"unknown","name":"unknown"},
        "arguments":reference(&["args"]),"result":{"type":"json","schema":{"type":"object","unknown":true}}})).unwrap());
    let args = selected(
        &candidate,
        &query("text", WorkflowConsumerField::Arguments, &["args"]),
    );
    assert_eq!(args.availability, Available);
    assert_eq!(args.compatibility, Unknown);
    let output_query = query("done", WorkflowConsumerField::ReturnOutput, &["text"]);
    let report = analyze(&candidate, Some(&output_query)).unwrap();
    for reference in [
        report.selected.as_ref().unwrap(),
        report
            .references
            .iter()
            .find(|choice| choice.path == ["text"])
            .unwrap(),
    ] {
        assert_eq!(reference.availability, Pending);
        assert_eq!(reference.compatibility, Unknown);
        assert_eq!(reference.schema, None);
    }
    assert!(
        analyze(&candidate, None).unwrap().outputs[0]
            .schema
            .is_none()
    );
}

#[test]
fn unknown_output_contracts_preserve_producer_scope_facts() {
    for (schema, upstream) in [
        (json!({"type":"object","unknown":true}), Pending),
        (json!({"type":"string"}), Available),
    ] {
        let tool = || {
            json!({"type":"tool","selector":{"origin":"builtin","name":"read"},
                "arguments":reference(&["args"]),
                "result":{"type":"json","schema":schema}})
        };
        let first = field(
            model(),
            "messages",
            json!([{"role":"system","content":[]},{"role":"user","content":[reference(&["broken"])]}]),
        );
        let linear = definition(json!({
            "input":object(json!({}), &[]), "nodes": {"workflow_start":{"type":"start"},"first":first, "broken":tool(),
                "done":done()},"edges": [{"from":"workflow_start","to":"first"},{"from":"first","to":"broken"},{"from":"broken","to":"done"}],}));
        let joined = definition(json!({
            "input":object(json!({}), &[]), "nodes": {"workflow_start":{"type":"start"},"common":tool(),
                "gate":{"type":"branch","cases": [{"id":"true", "condition":{"type":"boolean","value":{"type":"literal","value":true}}}]},
                "broken":tool(), "skip":model(), "join":tool(),
                "done":done()},"edges": [{"from":"workflow_start","to":"common"},{"from":"common","to":"gate"},
                {"from":"gate","to":"broken","port":"true"},{"from":"gate","to":"skip","port":"false"},
                {"from":"broken","to":"join"},{"from":"skip","to":"join"},
                {"from":"join","to":"done"}],}));
        let cases = [
            (
                &linear,
                query("broken", WorkflowConsumerField::Arguments, &["broken"]),
                Unavailable,
            ),
            (
                &linear,
                query(
                    "first",
                    WorkflowConsumerField::Message { index: 1 },
                    &["broken"],
                ),
                Unavailable,
            ),
            (
                &linear,
                query("done", WorkflowConsumerField::ReturnOutput, &["broken"]),
                upstream,
            ),
            (
                &joined,
                query("join", WorkflowConsumerField::Arguments, &["broken"]),
                Unavailable,
            ),
            (
                &joined,
                query("join", WorkflowConsumerField::Arguments, &["common"]),
                upstream,
            ),
        ];
        for (candidate, query, availability) in cases {
            let report = analyze(candidate, Some(&query)).unwrap();
            let selected = report.selected.as_ref().unwrap();
            let listed = report
                .references
                .iter()
                .find(|choice| choice.path == selected.path)
                .unwrap();
            for choice in [selected, listed] {
                assert_eq!(
                    choice.availability, availability,
                    "{:?} at {:?} with {schema}",
                    choice.path, query.consumer
                );
                if upstream == Pending {
                    assert_eq!(choice.schema, None);
                    assert_eq!(choice.compatibility, Unknown);
                }
            }
        }
    }
}

#[test]
fn tool_argument_roots_enforce_necessary_object_type_without_claiming_full_compatibility() {
    for (schema, compatibility) in [
        (json!({"type":"string"}), Incompatible),
        (
            json!({"type":"array","items":{"type":"string"}}),
            Incompatible,
        ),
        (json!({"type":"boolean"}), Incompatible),
        (json!({"type":"null"}), Incompatible),
        (object(json!({}), &[]), Unknown),
    ] {
        let mut candidate = definition(json!({
            "input":object(json!({}), &[]), "nodes": {"workflow_start":{"type":"start"},
                "source":{"type":"tool","selector":{"origin":"builtin","name":"read"},"arguments":reference(&["args"]),"result":{"type":"json","schema":schema}},
                "sink":{"type":"tool","selector":{"origin":"builtin","name":"read"},"arguments":reference(&["source"]),"result":{"type":"text"}},
                "done":done()},"edges": [{"from":"workflow_start","to":"source"},{"from":"source","to":"sink"},{"from":"sink","to":"done"}],}));
        let root = query("sink", WorkflowConsumerField::Arguments, &["source"]);
        let report = analyze(&candidate, Some(&root)).unwrap();
        for choice in selected_and_catalog(&report) {
            assert_eq!(choice.availability, Available);
            assert_eq!(choice.compatibility, compatibility, "root {schema}");
            assert_eq!(choice.schema.as_ref(), Some(&schema));
        }
        let compiled = super::super::WorkflowProgram::compile(
            super::super::WorkflowId::parse("arguments").unwrap(),
            candidate.clone(),
        );
        if compatibility == Incompatible {
            assert!(
                compiled
                    .unwrap_err()
                    .to_string()
                    .contains("Tool arguments must construct an object")
            );
        } else {
            compiled.unwrap();
        }
        let WorkflowNodeDefinition::Tool { arguments, .. } =
            candidate.block.nodes.get_mut("sink").unwrap()
        else {
            panic!("Tool")
        };
        *arguments = serde_json::from_value(
            json!({"type":"object","fields":{"value":reference(&["source"])}}),
        )
        .unwrap();
        let mut nested = root;
        nested.consumer.path.push(WorkflowExpressionStep::Field {
            key: "value".into(),
        });
        let report = analyze(&candidate, Some(&nested)).unwrap();
        for choice in selected_and_catalog(&report) {
            assert_eq!(choice.availability, Available);
            assert_eq!(choice.compatibility, Unknown, "nested {schema}");
        }
        super::super::WorkflowProgram::compile(
            super::super::WorkflowId::parse("arguments").unwrap(),
            candidate,
        )
        .unwrap();
    }
}

#[test]
fn unfinished_input_contracts_preserve_control_flow_presence_and_absence() {
    let empty = object(json!({}), &[]);
    let tool = || json!({"type":"tool","selector":{"origin":"builtin","name":"read"},"arguments":reference(&["args"]),"result":{"type":"json","schema":empty}});
    let linear = definition(
        json!({"input":empty,"nodes": {"workflow_start":{"type":"start"},
        "first":tool(),"later":tool(),"done":done()},"edges": [{"from":"workflow_start","to":"first"},{"from":"first","to":"later"},{"from":"later","to":"done"}],}),
    );
    let joined = definition(
        json!({"input":empty,"nodes": {"workflow_start":{"type":"start"},
        "common":tool(),"gate":{"type":"branch","cases": [{"id":"true", "condition":{"type":"boolean","value":{"type":"literal","value":true}}}]},
        "left":tool(),"right":tool(),"join":tool(),"done":done()},"edges": [{"from":"workflow_start","to":"common"},{"from":"common","to":"gate"},{"from":"gate","to":"left","port":"true"},{"from":"gate","to":"right","port":"false"},
            {"from":"left","to":"join"},{"from":"right","to":"join"},{"from":"join","to":"done"}],}),
    );
    for (input, known) in [
        (empty.clone(), true),
        (json!({}), false),
        (json!({"type":"object","unknown":true}), false),
        (json!({"type":"array","items":{"type":"string"}}), false),
        (Value::Null, false),
    ] {
        let mut linear = linear.clone();
        linear.block.input = input.clone();
        let mut joined = joined.clone();
        joined.block.input = input;
        for (candidate, node, producer, expected) in [
            (&linear, "later", "later", Unavailable),
            (&linear, "first", "later", Unavailable),
            (&joined, "join", "left", Unavailable),
            (&joined, "join", "common", Available),
        ] {
            let report = analyze(
                candidate,
                Some(&query(node, WorkflowConsumerField::Arguments, &[producer])),
            )
            .unwrap();
            for choice in selected_and_catalog(&report) {
                assert_eq!(choice.availability, expected);
                assert_eq!(choice.schema.as_ref(), Some(&empty));
                assert_eq!(choice.compatibility, Unknown);
            }
            assert_eq!(report.incomplete, !known);
        }
        let report = analyze(
            &joined,
            Some(&query("join", WorkflowConsumerField::Arguments, &["args"])),
        )
        .unwrap();
        for choice in selected_and_catalog(&report) {
            assert_eq!(choice.availability, if known { Available } else { Pending });
            assert_eq!(choice.schema.is_some(), known);
        }
        joined.block.edges.clear();
        assert_eq!(
            selected(
                &joined,
                &query("join", WorkflowConsumerField::Arguments, &["common"])
            )
            .availability,
            Pending
        );
    }
}

fn equality_candidate(
    schema: &Value,
    other: Value,
    operator: &str,
    loop_until: bool,
    right: bool,
) -> (WorkflowDefinition, WorkflowAnalysisQuery) {
    let selected = reference(&["args", "candidate"]);
    let (left, right_value) = if right {
        (other, selected)
    } else {
        (selected, other)
    };
    let predicate = json!({"type":operator,"left":left,"right":right_value});
    let schema = object(json!({"candidate":schema}), &["candidate"]);
    // A break condition reads its body's scope, which sees the workflow input.
    let (node, edges) = if loop_until {
        (
            json!({"type":"loop","loop_count":1,"break_condition":predicate,"body":{"nodes":{"start":{"type":"start"}}}}),
            json!([{"from":"workflow_start","to":"gate"},{"from":"gate","to":"done"}]),
        )
    } else {
        (
            json!({"type":"branch","cases": [{"id":"true", "condition":predicate}]}),
            json!([{"from":"workflow_start","to":"gate"},{"from":"gate","to":"done","port":"true"},{"from":"gate","to":"done","port":"false"}]),
        )
    };
    let candidate = definition(
        json!({"input":schema,"nodes": {"workflow_start":{"type":"start"},"gate":node,"done":done()},"edges": edges}),
    );
    let mut query = query(
        "gate",
        if loop_until {
            WorkflowConsumerField::BreakCondition
        } else {
            WorkflowConsumerField::Condition {
                case_id: "true".into(),
            }
        },
        &["args", "candidate"],
    );
    query.consumer.path.push(if right {
        WorkflowExpressionStep::Right
    } else {
        WorkflowExpressionStep::Left
    });
    (candidate, query)
}

#[test]
fn branch_variable_choices_ignore_old_counterparts_to_choose_type_appropriate_operators() {
    for (kind, expected) in [
        ("string", Unknown),
        ("boolean", Unknown),
        ("null", Unknown),
        ("number", Unknown),
        ("integer", Unknown),
        ("array", Unknown),
        ("object", Unknown),
    ] {
        let (candidate, mut query) = equality_candidate(
            &json!({"type":kind}),
            json!({"type":"literal","value":42}),
            "equal",
            false,
            false,
        );
        query.consumer.field = WorkflowConsumerField::ConditionVariable {
            case_id: "true".into(),
        };
        for choice in selected_and_catalog(&analyze(&candidate, Some(&query)).unwrap()) {
            assert_eq!(choice.availability, Available);
            assert_eq!(choice.compatibility, expected, "{kind}");
        }
        query.consumer.field = WorkflowConsumerField::ConditionVariable {
            case_id: "missing".into(),
        };
        assert!(
            analyze(&candidate, Some(&query))
                .unwrap()
                .diagnostic
                .is_some()
        );
    }
}

#[test]
fn numeric_condition_operands_filter_reference_choices_by_type() {
    for operator in ["greater", "greater_equal", "less", "less_equal"] {
        for loop_until in [false, true] {
            for kind in ["integer", "number", "string", "boolean"] {
                let (candidate, query) = equality_candidate(
                    &json!({"type":kind}),
                    json!({"type":"literal","value":0}),
                    operator,
                    loop_until,
                    true,
                );
                for choice in selected_and_catalog(&analyze(&candidate, Some(&query)).unwrap()) {
                    assert_eq!(
                        choice.compatibility,
                        if matches!(kind, "integer" | "number") {
                            Compatible
                        } else {
                            Incompatible
                        },
                        "{operator} {kind}"
                    );
                }
            }
        }
    }
}

#[test]
fn equality_preserves_supported_types_and_known_illegal_types_with_unknown_counterparts() {
    let samples = [
        (json!({"type":"integer"}), json!(1), true),
        (json!({"type":"number"}), json!(1.5), true),
        (
            json!({"type":"string","enum":["a","b"]}),
            json!("different"),
            true,
        ),
        (json!({"type":"boolean"}), json!(true), true),
        (json!({"type":"null"}), Value::Null, true),
        (object(json!({}), &[]), json!({}), false),
        (
            json!({"type":"array","items":{"type":"string"}}),
            json!([]),
            false,
        ),
    ];
    for operator in ["equal", "not_equal"] {
        for loop_until in [false, true] {
            for right in [false, true] {
                for (schema, literal, supported) in &samples {
                    for known_other in [false, true] {
                        let other = if known_other {
                            json!({"type":"literal","value":literal})
                        } else {
                            reference(&["unfinished"])
                        };
                        let (candidate, query) =
                            equality_candidate(schema, other, operator, loop_until, right);
                        let report = analyze(&candidate, Some(&query)).unwrap();
                        for choice in selected_and_catalog(&report) {
                            assert_eq!(choice.availability, Available);
                            assert_eq!(
                                choice.compatibility,
                                if !supported {
                                    Incompatible
                                } else if known_other {
                                    Compatible
                                } else {
                                    Unknown
                                },
                                "{operator}, loop={loop_until}, right={right}, {schema}, other={known_other}"
                            );
                            if !supported {
                                assert!(choice.diagnostic.is_some());
                            }
                        }
                        let compiled = super::super::WorkflowProgram::compile(
                            super::super::WorkflowId::parse("equality").unwrap(),
                            candidate,
                        );
                        assert_eq!(compiled.is_ok(), *supported && known_other);
                        if !supported && known_other {
                            assert!(
                                compiled
                                    .unwrap_err()
                                    .to_string()
                                    .contains("equality requires matching scalar types")
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn equality_retains_invalid_counterpart_facts_and_does_not_invent_unknown_operand_types() {
    for operator in ["equal", "not_equal"] {
        for loop_until in [false, true] {
            for right in [false, true] {
                for other in [
                    json!({"type":"literal","value":1}),
                    json!({"type":"object","fields":{"unfinished":reference(&["unfinished"])}}),
                    json!({"type":"array","items":[reference(&["unfinished"])]}),
                ] {
                    let (candidate, query) = equality_candidate(
                        &json!({"type":"string"}),
                        other.clone(),
                        operator,
                        loop_until,
                        right,
                    );
                    for unknown_selected in [false, true] {
                        let mut candidate = candidate.clone();
                        if unknown_selected {
                            make_equality_selected_type_unknown(&mut candidate, loop_until);
                        }
                        let report = analyze(&candidate, Some(&query)).unwrap();
                        let choices = if unknown_selected {
                            selected_and_unknown_root(&report)
                        } else {
                            selected_and_catalog(&report)
                        };
                        for choice in choices {
                            let numeric_unknown = unknown_selected
                                && other.get("value").is_some_and(Value::is_number);
                            assert_eq!(
                                choice.compatibility,
                                if numeric_unknown {
                                    Unknown
                                } else {
                                    Incompatible
                                }
                            );
                            if !numeric_unknown {
                                assert!(
                                    choice
                                        .diagnostic
                                        .as_ref()
                                        .unwrap()
                                        .contains("native type constraints")
                                );
                            }
                        }
                    }
                }
                let (candidate, query) = equality_candidate(
                    &json!({"type":"string"}),
                    json!({"type":"literal","value":false}),
                    operator,
                    loop_until,
                    right,
                );
                for choice in selected_and_catalog(&analyze(&candidate, Some(&query)).unwrap()) {
                    assert_eq!(choice.compatibility, Incompatible);
                }
                for other in [
                    json!({"type":"literal","value":"known"}),
                    reference(&["unfinished"]),
                ] {
                    let (mut candidate, query) = equality_candidate(
                        &json!({"type":"string"}),
                        other,
                        operator,
                        loop_until,
                        right,
                    );
                    make_equality_selected_type_unknown(&mut candidate, loop_until);
                    for choice in
                        selected_and_unknown_root(&analyze(&candidate, Some(&query)).unwrap())
                    {
                        assert_eq!(choice.availability, Pending);
                        assert_eq!(choice.schema, None);
                        assert_eq!(choice.compatibility, Unknown);
                    }
                }
            }
        }
    }
}

fn make_equality_selected_type_unknown(candidate: &mut WorkflowDefinition, _loop_until: bool) {
    candidate.block.input = json!({});
}

fn assert_array_choice(
    candidate: &WorkflowDefinition,
    query: &WorkflowAnalysisQuery,
    compatibility: WorkflowReferenceCompatibility,
    valid_after: bool,
) {
    let report = analyze(candidate, Some(query)).unwrap();
    for choice in selected_and_catalog(&report) {
        assert_eq!(choice.availability, Available);
        assert_eq!(choice.compatibility, compatibility, "{:?}", query.reference);
        if compatibility == Incompatible {
            assert!(
                choice
                    .diagnostic
                    .as_ref()
                    .is_some_and(|reason| reason.contains("constructed array"))
            );
        }
    }
    let mut changed = candidate.clone();
    replace_array_reference(&mut changed, query);
    let checked = super::super::WorkflowProgram::compile(
        super::super::WorkflowId::parse("array").unwrap(),
        changed,
    );
    assert_eq!(checked.is_ok(), valid_after, "{:?}", checked.as_ref().err());
}

#[test]
fn array_choices_share_native_common_element_proofs_for_every_receiver() {
    for receiver in ["tool"] {
        let root = "args";
        let (candidate, mut query) =
            array_reference_candidate(&[reference(&[root, "a"]), reference(&[root, "a"])]);
        assert!(
            super::super::WorkflowProgram::compile(
                super::super::WorkflowId::parse("array").unwrap(),
                candidate.clone()
            )
            .is_ok()
        );
        for index in [0, 1] {
            query.consumer.path[1] = WorkflowExpressionStep::Item { index };
            for field in ["a", "b", "open"] {
                query.reference = Some(vec![root.into(), field.into()]);
                assert_array_choice(
                    &candidate,
                    &query,
                    if field == "b" {
                        Incompatible
                    } else if receiver == "tool" {
                        Unknown
                    } else {
                        Compatible
                    },
                    field != "b",
                );
            }
        }
    }
}

#[test]
fn nullable_list_consumers_and_compilation_share_the_same_contract() {
    let candidate = definition(json!({"input":object(json!({
        "items":{"type":"array","items":{"type":"string"}},
        "text":{"type":"string"},"nothing":{"type":"null"},
        "number":{"type":"number"},"flag":{"type":"boolean"}
    }), &["items","text","nothing","number","flag"]),
        "nodes":{
            "start":{"type":"start"},
            "select":{"type":"list","input":reference(&["args","items"])},
            "receive":{"type":"list","input":{"type":"array","items":[reference(&["select","first_record"]),reference(&["select","last_record"])]}},
            "choose":{"type":"branch","cases":[{"id":"yes","condition":{"type":"contains","left":reference(&["receive","result"]),"right":reference(&["select","first_record"])}}]},
            "done":{"type":"return","outputs":[{"variable":"records","value_selector":["receive","result"]}]}
        },
        "edges":[{"from":"start","to":"select"},{"from":"select","to":"receive"},{"from":"receive","to":"choose"},{"from":"choose","to":"done","port":"yes"},{"from":"choose","to":"done","port":"false"}]
    }));
    for (path, compatible) in [
        (["select", "first_record"], true),
        (["select", "last_record"], true),
        (["args", "text"], true),
        (["args", "nothing"], true),
        (["args", "number"], false),
        (["args", "flag"], false),
    ] {
        let mut query = query(
            "choose",
            WorkflowConsumerField::Condition {
                case_id: "yes".into(),
            },
            &path,
        );
        query.consumer.path = vec![WorkflowExpressionStep::Right];
        let report = analyze(&candidate, Some(&query)).unwrap();
        assert!(!report.incomplete && !report.truncated);
        for choice in selected_and_catalog(&report) {
            assert_eq!(choice.availability, Available, "{path:?}");
            assert_eq!(
                choice.compatibility,
                if compatible { Compatible } else { Incompatible },
                "{path:?}"
            );
        }
        let mut changed = candidate.clone();
        let WorkflowNodeDefinition::Branch { cases } =
            changed.block.nodes.get_mut("choose").unwrap()
        else {
            unreachable!()
        };
        let WorkflowPredicate::Contains { right, .. } = &mut cases[0].condition else {
            unreachable!()
        };
        *right = serde_json::from_value(reference(&path)).unwrap();
        let compiled = super::super::WorkflowProgram::compile(
            super::super::WorkflowId::parse("nullable-array").unwrap(),
            changed,
        );
        assert_eq!(compiled.is_ok(), compatible, "{path:?}: {compiled:?}");
    }
}

#[test]
fn nullable_schema_proofs_preserve_constraints_and_authoring_budgets() {
    let nullable = |schema| json!({"anyOf":[schema,{"type":"null"}]});
    let string = json!({"type":"string"});
    let narrow = nullable(json!({"type":"string","maxLength":3}));
    let wide = nullable(string.clone());
    let declarations = SchemaMap::default();
    for (actual, expected, compatible) in [
        (wide.clone(), wide.clone(), true),
        (narrow.clone(), wide.clone(), true),
        (wide.clone(), narrow, false),
        (string.clone(), wide.clone(), true),
        (json!({"type":"null"}), wide.clone(), true),
        (wide.clone(), string, false),
        (nullable(json!({"type":"boolean"})), wide.clone(), false),
        (
            nullable(json!({"type":"integer"})),
            nullable(json!({"type":"number"})),
            true,
        ),
        (
            object(json!({"value":wide.clone()}), &["value"]),
            object(json!({"value":wide.clone()}), &["value"]),
            true,
        ),
        (
            json!({"type":"array","items":wide.clone()}),
            json!({"type":"array","items":{"type":"string"}}),
            false,
        ),
    ] {
        assert_eq!(
            super::super::schemas_compatible(&actual, &expected),
            compatible,
            "{actual} -> {expected}"
        );
        let mut inference = SchemaInference::new(&declarations, "receive", SchemaBudget::default());
        assert_eq!(
            inference.compatible(&actual, &expected).unwrap(),
            compatible,
            "bounded: {actual} -> {expected}"
        );
    }
    let mut inference = SchemaInference::new(
        &declarations,
        "receive",
        SchemaBudget::limited(1024 * 1024, 1024 * 1024, 1),
    );
    assert!(matches!(
        inference.compatible(&wide, &wide),
        Err(InferenceError::Budget)
    ));
}

#[test]
fn large_repeated_array_schemas_are_borrowed_before_any_proof_or_copy() {
    let (mut candidate, mut query) = array_reference_candidate(&vec![reference(&["args"]); 1500]);
    let keys: Vec<_> = (0..100).map(|index| format!("p{index:03}")).collect();
    candidate.block.input = object(
        Value::Object(
            keys.iter()
                .map(|key| {
                    (
                        key.clone(),
                        json!({"type":"string","description":"x".repeat(4096)}),
                    )
                })
                .collect(),
        ),
        &keys.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    assert!(serde_json::to_vec(&candidate).unwrap().len() < super::super::MAX_WORKFLOW_BYTES);
    let WorkflowNodeDefinition::Tool { arguments, .. } = &candidate.block.nodes["receive"] else {
        panic!("Tool")
    };
    let WorkflowValue::Object { fields } = arguments else {
        panic!("object")
    };
    let WorkflowValue::Array { items } = &fields["values"] else {
        panic!("array")
    };
    let declarations = SchemaMap::from_schema(&candidate.block.input);
    let mut inference = SchemaInference::new(&declarations, "receive", SchemaBudget::default());
    let siblings = inference.siblings(items, 1499).unwrap();
    assert_eq!(siblings.len(), 1);
    assert!(
        matches!(&siblings[0], Schema::Borrowed(schema, _) if std::ptr::eq(std::ptr::from_ref(*schema), std::ptr::from_ref(&declarations.0["args"])))
    );
    // Only handles and one measurement entry, independent of description bytes
    // times the number of references. No schema tree has been materialized.
    assert!(inference.budget.allocation_used < 512 * 1024);
    assert!(!inference.budget.exhausted);
    query.consumer.path[1] = WorkflowExpressionStep::Item { index: 1499 };
    query.reference = Some(vec!["args".into(), "p000".into()]);
    query.search = "args.p000".into();
    for limit in [1, 128] {
        query.limit = limit;
        let report = analyze(&candidate, Some(&query)).unwrap();
        assert!(!report.truncated);
        assert!(!report.incomplete);
        for choice in selected_and_catalog(&report) {
            assert_eq!(choice.availability, Available);
            assert_eq!(choice.compatibility, Incompatible);
        }
    }
    query.search = "args.p".into();
    for limit in [1, 128] {
        query.limit = limit;
        let report = analyze(&candidate, Some(&query)).unwrap();
        assert!(report.truncated && report.incomplete);
        assert_eq!(
            report.selected.as_ref().unwrap().compatibility,
            Incompatible
        );
        if limit == 128 {
            assert!(
                report
                    .diagnostic
                    .as_ref()
                    .unwrap()
                    .contains("budget exhausted")
            );
            assert!(
                report
                    .references
                    .iter()
                    .any(|choice| choice.compatibility == Unknown)
            );
        }
    }
}

#[test]
fn schema_materialization_budget_precedes_large_nested_sibling_copies() {
    let (mut candidate, mut query) = array_reference_candidate(&vec![
        json!({"type":"object","fields":{"wrapped":reference(&["args"])}});
        20
    ]);
    candidate.block.input = object(
        json!({"text":{"type":"string","description":"x".repeat(4096)}}),
        &["text"],
    );
    let WorkflowNodeDefinition::Tool { arguments, .. } = &candidate.block.nodes["receive"] else {
        panic!("Tool")
    };
    let WorkflowValue::Object { fields } = arguments else {
        panic!("object")
    };
    let WorkflowValue::Array { items } = &fields["values"] else {
        panic!("array")
    };
    let declarations = SchemaMap::from_schema(&candidate.block.input);
    let mut inference = SchemaInference::new(
        &declarations,
        "receive",
        SchemaBudget::limited(16 * 1024, 1024 * 1024, 4096),
    );
    assert!(matches!(
        inference.siblings(items, 19),
        Err(InferenceError::Budget)
    ));
    assert!(inference.budget.allocation_used <= 16 * 1024);
    query.consumer.path[1] = WorkflowExpressionStep::Item { index: 19 };
    query.consumer.path.push(WorkflowExpressionStep::Field {
        key: "wrapped".into(),
    });
    query.reference = Some(vec!["args".into(), "text".into()]);
    query.search = "args.text".into();
    for limit in [1, 128] {
        query.limit = limit;
        let report = analyze_with_schema_budget(
            &candidate,
            Some(&query),
            SchemaBudget::limited(16 * 1024, 1024 * 1024, 4096),
        )
        .unwrap();
        assert!(report.truncated && report.incomplete);
        assert!(
            report
                .diagnostic
                .as_ref()
                .unwrap()
                .contains("budget exhausted")
        );
        for choice in selected_and_catalog(&report) {
            assert_eq!(choice.availability, Available);
            assert_eq!(choice.compatibility, Unknown);
        }
    }
}

#[test]
fn distinct_large_schema_work_and_nested_array_expansion_share_one_request_budget() {
    let items: Vec<_> = (0..24)
        .map(|index| reference(&["args", &format!("p{index:03}")]))
        .collect();
    let (mut candidate, mut query) = array_reference_candidate(&items);
    let properties: serde_json::Map<_, _> = (0..24)
        .map(|index| {
            (
                format!("p{index:03}"),
                json!({"type":"object","description":"x".repeat(4096)}),
            )
        })
        .collect();
    let required: Vec<_> = properties.keys().map(String::as_str).collect();
    candidate.block.input = object(json!(properties), &required);
    query.reference = Some(vec!["args".into(), "p000".into()]);
    query.consumer.path[1] = WorkflowExpressionStep::Item { index: 23 };
    query.search = "args.p000".into();
    for limits in [
        (1024 * 1024, 32 * 1024, 4096),
        (1024 * 1024, 1024 * 1024, 2),
    ] {
        let report = analyze_with_schema_budget(
            &candidate,
            Some(&query),
            SchemaBudget::limited(limits.0, limits.1, limits.2),
        )
        .unwrap();
        assert!(report.truncated && report.incomplete);
        for choice in selected_and_catalog(&report) {
            assert_eq!(
                choice.availability,
                if limits.2 == 2 { Pending } else { Available }
            );
            assert_eq!(choice.compatibility, Unknown);
        }
    }
    // Existing multi-layer replacement semantics still hold without a budget
    // failure; a tiny budget cannot turn their unfinished proof into compatible.
    let a = reference(&["args", "a"]);
    let nested = json!({"type":"array","items":[{"type":"object","fields":{"slot":a}}, {"type":"object","fields":{"slot":a}}]});
    let (candidate, mut query) = array_reference_candidate(&[nested.clone(), nested]);
    query.consumer.path.extend([
        WorkflowExpressionStep::Item { index: 1 },
        WorkflowExpressionStep::Field { key: "slot".into() },
    ]);
    query.reference = Some(vec!["args".into(), "b".into()]);
    assert_eq!(selected(&candidate, &query).compatibility, Incompatible);
    let report = analyze_with_schema_budget(
        &candidate,
        Some(&query),
        SchemaBudget::limited(4096, 4096, 4),
    )
    .unwrap();
    assert!(report.truncated && report.incomplete);
    assert_eq!(report.selected.unwrap().compatibility, Unknown);
}

#[test]
fn recursive_schema_proofs_and_reference_paths_share_the_inference_budget() {
    let mut schema = json!({"type":"string"});
    for _ in 0..24 {
        schema = object(json!({"child":schema}), &["child"]);
    }
    let candidate = definition(
        json!({"input":schema,"nodes": {"workflow_start":{"type":"start"},"done":done()},"edges": [{"from":"workflow_start","to":"done"}],}),
    );
    let query = query("done", WorkflowConsumerField::ReturnOutput, &["args"]);
    assert_eq!(selected(&candidate, &query).compatibility, Unknown);
    let report = analyze_with_schema_budget(
        &candidate,
        Some(&query),
        SchemaBudget::limited(1024 * 1024, 1024 * 1024, 100),
    )
    .unwrap();
    assert!(report.truncated && report.incomplete);
    assert_eq!(report.selected.unwrap().compatibility, Unknown);

    // Charge the required-member scan before walking it, and reuse the exact
    // resolved path thereafter without rebuilding an owned required-field set.
    let declarations = SchemaMap::from_schema(&object(
        Value::Object(
            (0..256)
                .map(|i| (format!("p{i:03}"), json!({"type":"string"})))
                .collect(),
        ),
        &(0..256)
            .map(|i| format!("p{i:03}"))
            .collect::<Vec<_>>()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    ));
    let path = vec!["args".into(), "p255".into()];
    let mut inference = SchemaInference::new(
        &declarations,
        "done",
        SchemaBudget::limited(4096, 4096, 4096),
    );
    assert!(matches!(
        inference.resolve(&path),
        Err(InferenceError::Budget)
    ));
    assert_eq!(inference.budget.allocation_used, 1024);
    let mut inference = SchemaInference::new(&declarations, "done", SchemaBudget::default());
    let first = inference.resolve(&path).unwrap();
    for _ in 0..1500 {
        assert!(std::ptr::eq(first, inference.resolve(&path).unwrap()));
    }
    assert!(inference.budget.allocation_used <= 1024);
    assert!(!inference.budget.exhausted);
    let missing = vec!["args".into(), "not_declared".into()];
    assert!(matches!(
        inference.resolve(&missing),
        Err(InferenceError::Invalid(_))
    ));
    inference.budget = SchemaBudget::limited(0, 0, 0);
    assert!(std::ptr::eq(first, inference.resolve(&path).unwrap()));
    assert!(matches!(
        inference.resolve(&missing),
        Err(InferenceError::Unavailable)
    ));
}

#[test]
fn finite_schema_proofs_reserve_validator_storage_and_each_value_validation() {
    let values: Vec<_> = (0..64).map(|index| format!("value_{index:03}")).collect();
    let schema = json!({"type":"string","enum":values});
    let declarations = SchemaMap::default();
    let mut inference = SchemaInference::new(
        &declarations,
        "done",
        SchemaBudget::limited(1024, 1024 * 1024, 4096),
    );
    assert!(matches!(
        inference.compatible(&schema, &schema),
        Err(InferenceError::Budget)
    ));
    assert_eq!(inference.budget.allocation_used, 0);
    let mut inference = SchemaInference::new(
        &declarations,
        "done",
        SchemaBudget::limited(1024 * 1024, 64 * 1024, 4096),
    );
    assert!(matches!(
        inference.compatible(&schema, &schema),
        Err(InferenceError::Budget)
    ));
    assert!(inference.budget.allocation_used < 1024 * 1024);
    assert!(super::super::schemas_compatible(&schema, &schema));
    let expected = json!({"type":"array","items":schema});
    let actual = json!({"type":"array","const":vec!["value_000"; 256]});
    let mut inference = SchemaInference::new(
        &declarations,
        "done",
        SchemaBudget::limited(1024 * 1024, 1024 * 1024, 4096),
    );
    assert!(matches!(
        inference.compatible(&actual, &expected),
        Err(InferenceError::Budget)
    ));
    assert!(
        inference.budget.allocation_used > 0,
        "validator compilation was admitted before nested value work was refused"
    );
}

#[test]
fn equality_reads_a_known_type_without_materializing_or_measuring_the_schema() {
    let mut keys: Vec<_> = (0..12000).map(|index| format!("p{index:05}")).collect();
    keys.insert(0, "zzflag".into());
    let source = object(
        Value::Object(
            keys.iter()
                .map(|key| (key.clone(), json!({"type":"boolean"})))
                .collect(),
        ),
        &keys.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    let declarations = SchemaMap::from_schema(&source);
    let mut inference = SchemaInference::new(&declarations, "gate", SchemaBudget::default());
    assert!(
        matches!(
            inference.borrowed(&declarations.0["args"]),
            Err(InferenceError::Budget)
        ),
        "the complete schema exceeds the measurement step budget"
    );
    let candidate = definition(
        json!({"input":source,"nodes": {"workflow_start":{"type":"start"},"gate":{"type":"branch","cases": [{"id":"true", "condition":{"type":"equal","left":reference(&["args","p11999"]),"right":reference(&["args"])}}]},"done":done()},"edges": [{"from":"workflow_start","to":"gate"},{"from":"gate","to":"done","port":"true"},{"from":"gate","to":"done","port":"false"}],}),
    );
    let mut query = query(
        "gate",
        WorkflowConsumerField::Condition {
            case_id: "true".into(),
        },
        &["args", "p11999"],
    );
    query.consumer.path = vec![WorkflowExpressionStep::Left];
    query.search = "args.p11999".into();
    let report = analyze(&candidate, Some(&query)).unwrap();
    for choice in selected_and_catalog(&report) {
        assert_eq!(choice.availability, Available);
        assert_eq!(choice.compatibility, Incompatible);
    }
}

#[test]
fn analysis_bounds_search_and_truncation_are_explicit() {
    let mut candidate = text_candidate();
    candidate.block.input = object(
        Value::Object(
            (0..300)
                .map(|i| {
                    (
                        format!("field_{i}"),
                        json!({"type":"string","description":"x".repeat(512)}),
                    )
                })
                .collect(),
        ),
        &[],
    );
    let mut query = query("done", WorkflowConsumerField::ReturnOutput, &["args"]);
    query.limit = 3;
    let result = analyze(&candidate, Some(&query)).unwrap();
    assert!(result.truncated);
    assert_eq!(result.references.len(), 3);
    assert!(serde_json::to_vec(&result).unwrap().len() < MAX_ANALYSIS_BYTES);
    query.search = "field_299".into();
    assert_eq!(
        analyze(&candidate, Some(&query)).unwrap().references.len(),
        1
    );
    query.limit = MAX_ANALYSIS_CHOICES + 1;
    assert!(analyze(&candidate, Some(&query)).is_err());
}

fn array_reference_candidate(items: &[Value]) -> (WorkflowDefinition, WorkflowAnalysisQuery) {
    let left = object(json!({"left":{"type":"string"}}), &["left"]);
    let right = object(json!({"right":{"type":"string"}}), &["right"]);
    let source = object(
        json!({"a":left,"b":right,"open":{"type":"object"},"text":{"type":"string"}}),
        &["a", "b", "open", "text"],
    );
    let value = json!({"type":"object","fields":{"values":{"type":"array","items":items}}});
    let node = json!({"type":"tool","selector":{"origin":"builtin","name":"read"},"arguments":value,"result":{"type":"text"}});
    let candidate = definition(
        json!({"input":source,"nodes": {"workflow_start":{"type":"start"},"receive":node,"done":done()},
            "edges": [{"from":"workflow_start","to":"receive"},{"from":"receive","to":"done"}]}),
    );
    let mut query = query("receive", WorkflowConsumerField::Arguments, &["args", "a"]);
    query.consumer.path = vec![
        WorkflowExpressionStep::Field {
            key: "values".into(),
        },
        WorkflowExpressionStep::Item { index: 1 },
    ];
    (candidate, query)
}

fn replace_array_reference(candidate: &mut WorkflowDefinition, query: &WorkflowAnalysisQuery) {
    let node = candidate.block.nodes.get_mut("receive").unwrap();
    let WorkflowNodeDefinition::Tool { arguments, .. } = node else {
        panic!("array receiver")
    };
    let mut value = arguments;
    for step in &query.consumer.path {
        value = match (value, step) {
            (WorkflowValue::Object { fields }, WorkflowExpressionStep::Field { key }) => {
                fields.get_mut(key).unwrap()
            }
            (WorkflowValue::Array { items }, WorkflowExpressionStep::Item { index }) => {
                items.get_mut(*index as usize).unwrap()
            }
            _ => panic!("value path"),
        };
    }
    *value = WorkflowValue::Reference {
        path: query.reference.clone().unwrap(),
    };
}

#[test]
fn round_completion_analysis_and_compilation_share_the_same_proof() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/workflow/round-completion.json"
    ))
    .unwrap();
    for case in cases {
        let mut candidate: WorkflowDefinition =
            serde_json::from_value(case["definition"].clone()).unwrap();
        let query: WorkflowAnalysisQuery = serde_json::from_value(case["query"].clone()).unwrap();
        let expected = if case["available"] == true {
            Available
        } else {
            Unavailable
        };
        let analysis = analyze(&candidate, Some(&query)).unwrap();
        for choice in selected_and_catalog(&analysis) {
            assert_eq!(choice.availability, expected, "{}", case["name"]);
        }
        assert_eq!(
            super::super::WorkflowProgram::compile(
                super::super::WorkflowId::parse("scope").unwrap(),
                candidate.clone()
            )
            .is_ok(),
            expected == Available,
            "{}",
            case["name"]
        );
        let node = candidate
            .block
            .nodes
            .get_mut(&query.consumer.address.node)
            .unwrap();
        let (WorkflowNodeDefinition::Iteration { body, .. }
        | WorkflowNodeDefinition::Loop { body, .. }) = node
        else {
            unreachable!()
        };
        body.nodes.remove("start");
        assert_eq!(
            selected(&candidate, &query).availability,
            Pending,
            "unfinished body has no proof"
        );
    }
}

#[test]
fn fail_branch_choices_use_the_consumer_outcome_for_tool_model_and_agent() {
    let success_schema = object(json!({"passed":{"type":"boolean"}}), &["passed"]);
    let producers = [
        (
            "tool",
            "passed",
            "boolean",
            json!({"type":"tool","selector":{"origin":"builtin","name":"check"},"arguments":{"type":"literal","value":{}},"result":{"type":"json","schema":success_schema},"on_error":{"type":"fail_branch"}}),
        ),
        (
            "model",
            "text",
            "string",
            json!({"type":"model","model":{"mode":"session"},"messages":[{"role":"system","content":[{"type":"literal","value":"Follow instructions"}]},{"role":"user","content":[{"type":"literal","value":"Go"}]}],"output":{"type":"text"},"on_error":{"type":"fail_branch"}}),
        ),
        (
            "agent",
            "passed",
            "boolean",
            json!({"type":"agent","profile":"reviewer","task":[{"type":"literal","value":"Go"}],"output":{"type":"json_schema","schema":success_schema},"on_error":{"type":"fail_branch"}}),
        ),
    ];
    let branch = |boolean: bool| {
        let value = if boolean { json!(false) } else { json!("") };
        json!({"type":"branch","cases":[{"id":"yes","condition":{"type":"equal",
            "left":{"type":"literal","value":value},"right":{"type":"literal","value":value}}}]})
    };
    for (kind, success, success_type, producer) in producers {
        let candidate = definition(json!({"input":object(json!({}), &[]),"nodes":{
            "start":{"type":"start"},"call":producer,
            "on_success":branch(success_type == "boolean"),"on_failure":branch(false),"joined":branch(false),"done":done()},
            "edges":[{"from":"start","to":"call"},{"from":"call","to":"on_success"},{"from":"call","to":"on_failure","port":"fail"},
                {"from":"on_success","to":"joined","port":"yes"},{"from":"on_success","to":"joined","port":"false"},
                {"from":"on_failure","to":"joined","port":"yes"},{"from":"on_failure","to":"joined","port":"false"},
                {"from":"joined","to":"done","port":"yes"},{"from":"joined","to":"done","port":"false"}]}));
        for node in ["on_success", "on_failure", "joined"] {
            for (field, field_type) in [
                (success, success_type),
                ("error_type", "string"),
                ("error_message", "string"),
            ] {
                let available = node == "on_success" && field == success
                    || node == "on_failure" && field != success;
                let mut query = query(
                    node,
                    WorkflowConsumerField::Condition {
                        case_id: "yes".into(),
                    },
                    &["call", field],
                );
                query.consumer.path = vec![WorkflowExpressionStep::Left];
                let analysis = analyze(&candidate, Some(&query)).unwrap();
                let chosen = analysis.selected.as_ref().unwrap();
                assert_eq!(
                    chosen.availability,
                    if available { Available } else { Unavailable },
                    "{kind}/{node}/{field}"
                );
                let listed = analysis
                    .references
                    .iter()
                    .find(|choice| choice.path == chosen.path);
                if available {
                    assert_eq!(
                        listed.unwrap().availability,
                        Available,
                        "{kind}/{node}/{field}"
                    );
                    assert_eq!(chosen.schema.as_ref().unwrap()["type"], field_type);
                    assert_eq!(chosen.compatibility, Compatible, "{kind}/{node}/{field}");
                } else {
                    assert!(
                        !listed.is_some_and(|choice| choice.availability == Available),
                        "{kind}/{node}/{field}"
                    );
                }
                let mut with_reference = candidate.clone();
                let WorkflowNodeDefinition::Branch { cases } =
                    with_reference.block.nodes.get_mut(node).unwrap()
                else {
                    unreachable!()
                };
                cases[0].condition = serde_json::from_value(json!({"type":"equal","left":reference(&["call",field]),"right":{"type":"literal","value":if field_type == "boolean" { json!(false) } else { json!("") }}})).unwrap();
                assert_eq!(
                    super::super::WorkflowProgram::compile(
                        super::super::WorkflowId::parse("branches").unwrap(),
                        with_reference
                    )
                    .is_ok(),
                    available,
                    "compiler: {kind}/{node}/{field}"
                );
            }
        }
    }
}

#[test]
fn scoped_schema_renames_preserve_native_workflow_validity() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/workflow/schema-rename-scopes.json"
    ))
    .unwrap();
    for case in cases {
        for side in ["before", "after"] {
            let definition: WorkflowDefinition =
                serde_json::from_value(case[side].clone()).unwrap();
            super::super::WorkflowProgram::compile(
                super::super::WorkflowId::parse("scope_rename").unwrap(),
                definition,
            )
            .unwrap_or_else(|error| panic!("{}/{side}: {error}", case["kind"]));
        }
    }
}

#[test]
fn scoped_clipboard_groups_preserve_native_workflow_validity() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/workflow/clipboard-producer-scopes.json"
    ))
    .unwrap();
    for case in cases {
        for side in ["source", "pasted"] {
            let definition: WorkflowDefinition =
                serde_json::from_value(case[side].clone()).unwrap();
            super::super::WorkflowProgram::compile(
                super::super::WorkflowId::parse("scope_paste").unwrap(),
                definition,
            )
            .unwrap_or_else(|error| panic!("{}/{side}: {error}", case["kind"]));
        }
    }
}

#[test]
fn list_serial_choices_match_compiler_numeric_and_text_contracts() {
    for kind in ["string", "number", "integer", "boolean", "object", "array"] {
        let schema = match kind {
            "object" => object(json!({}), &[]),
            "array" => json!({"type":"array","items":{"type":"string"}}),
            _ => json!({"type":kind}),
        };
        let candidate = definition(json!({
            "input":object(json!({
                "items":{"type":"array","items":{"type":"number"}},
                "serial":schema
            }), &["items", "serial"]),
            "nodes":{
                "start":{"type":"start"},
                "select":{"type":"list","input":reference(&["args","items"]),
                    "extract":reference(&["args","serial"])},
                "done":{"type":"return","outputs":[{"variable":"items","value_selector":["select","result"]}]}
            },
            "edges":[{"from":"start","to":"select"},{"from":"select","to":"done"}]
        }));
        let compatible = matches!(kind, "string" | "number" | "integer");
        let analysis = analyze(
            &candidate,
            Some(&query(
                "select",
                WorkflowConsumerField::ListExtract,
                &["args", "serial"],
            )),
        )
        .unwrap();
        for choice in selected_and_catalog(&analysis) {
            assert_eq!(choice.availability, Available, "serial: {kind}");
            assert_eq!(
                choice.compatibility,
                if compatible { Compatible } else { Incompatible },
                "serial: {kind}"
            );
        }
        assert_eq!(
            super::super::WorkflowProgram::compile(
                super::super::WorkflowId::parse("list_serial").unwrap(),
                candidate,
            )
            .is_ok(),
            compatible,
            "compiler serial: {kind}"
        );
    }
}

#[test]
fn list_filter_choices_match_compiler_numeric_text_coercion() {
    for target in ["number", "integer", "string", "boolean"] {
        for kind in ["string", "number", "integer", "boolean"] {
            let candidate = definition(json!({
                "input":object(json!({
                    "items":{"type":"array","items":object(json!({"score":{"type":target}}), &["score"])},
                    "threshold":{"type":kind}
                }), &["items", "threshold"]),
                "nodes":{
                    "start":{"type":"start"},
                    "select":{"type":"list","input":reference(&["args","items"]),
                        "filter":{"path":["score"],"operator":"equal","value":reference(&["args","threshold"])}},
                    "done":{"type":"return","outputs":[{"variable":"items","value_selector":["select","result"]}]}
                },
                "edges":[{"from":"start","to":"select"},{"from":"select","to":"done"}]
            }));
            let compatible = if matches!(target, "number" | "integer") {
                matches!(kind, "string" | "number" | "integer")
            } else {
                target == kind
            };
            let analysis = analyze(
                &candidate,
                Some(&query(
                    "select",
                    WorkflowConsumerField::ListFilterValue,
                    &["args", "threshold"],
                )),
            )
            .unwrap();
            for choice in selected_and_catalog(&analysis) {
                assert_eq!(choice.availability, Available, "filter: {target}/{kind}");
                assert_eq!(
                    choice.compatibility,
                    if compatible { Compatible } else { Incompatible },
                    "filter: {target}/{kind}"
                );
            }
            assert_eq!(
                super::super::WorkflowProgram::compile(
                    super::super::WorkflowId::parse("list_filter").unwrap(),
                    candidate,
                )
                .is_ok(),
                compatible,
                "compiler filter: {target}/{kind}"
            );
        }
    }
}

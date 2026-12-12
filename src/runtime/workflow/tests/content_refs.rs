//! Content is explicitly declared. Even a perfectly shaped object is ordinary
//! JSON until the graph supplies a content contract.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::Sha256;
use std::io::Write as _;

fn page_definition(report: &Value, limit: usize) -> WorkflowDefinition {
    serde_json::from_value(json!({"description":"Page a report", "block":{
        "input":schema(json!({"report":report,"offset":{"type":"integer"}}), &["report","offset"]),
        "nodes":{"start":{"type":"start"},
            "page":{"type":"read_content","source":reference("args.report"),
                    "offset":reference("args.offset"),"limit":limit},
            "done":returns("page", &["base64","next_offset","bytes","eof"])},
        "edges":[{"from":"start","to":"page"},{"from":"page","to":"done"}]
    }}))
    .unwrap()
}

fn publish(store: &crate::tools::ArtifactStore, bytes: &[u8]) -> Value {
    let id = store.create_artifact().unwrap();
    let mut writer = store.open_writer(&id).unwrap();
    writer.write_all(bytes).unwrap();
    writer.finish().unwrap();
    json!({"type":"artifact","artifact_id":id,"bytes":bytes.len(),"sha256":format!("{:x}", Sha256::digest(bytes))})
}

#[test]
fn read_content_requires_a_typed_source_and_a_bounded_page() {
    let typed = content::schema();
    for limit in [0, content::PAGE_BYTES + 1] {
        assert!(compile_test(page_definition(&typed, limit)).is_err());
    }
    for schema in [
        json!({"type":"object"}),
        json!({"type":"string"}),
        json!({"type":"object","x-rustx-content-ref":false}),
        json!({"type":"object","x-rustx-content-ref":true,"properties":{}}),
    ] {
        assert!(compile_test(page_definition(&schema, 1)).is_err());
    }
    let nested = schema(
        json!({"reports":{"type":"array","items":typed}}),
        &["reports"],
    );
    for malformed in [
        json!({"type":"inline","text":"hello","bytes":5}),
        json!({"type":"artifact","artifact_id":"artifact_1","bytes":1,"sha256":"bad"}),
        json!({"type":"artifact","artifact_id":"artifact_1","bytes":1_u64<<53,"sha256":"a".repeat(64)}),
        json!({"type":"artifact","artifact_id":"../artifact_1","bytes":1,"sha256":"a".repeat(64)}),
    ] {
        let value = json!({"reports":[malformed]});
        assert!(execution::validate_commit(&nested, &value).is_err());
        execution::validate_commit(&json!({"type":"object"}), &value).unwrap();
    }
    let oversized = json!(["x".repeat(MAX_VALUE_BYTES - 3)]);
    assert_eq!(
        serde_json::to_vec(&oversized).unwrap().len(),
        MAX_VALUE_BYTES + 1
    );
    assert!(expressions::bounded_value_bytes(&oversized).is_err());
    assert!(oversized.is_array());
}

#[tokio::test]
async fn explicitly_tagged_literal_and_reference_use_the_same_cursor_contract() {
    let mut definition = page_definition(&content::schema(), 2);
    definition.block.input = empty_object_schema();
    let literal_page = |offset: i64| WorkflowNodeDefinition::ReadContent {
        source: WorkflowValue::Literal {
            value: json!({"type":"inline","text":"abc"}),
        },
        offset: WorkflowValue::Literal {
            value: json!(offset),
        },
        limit: 2,
    };
    definition
        .block
        .nodes
        .insert("page".into(), literal_page(-1));
    assert!(compile_test(definition.clone()).is_err());
    definition
        .block
        .nodes
        .insert("page".into(), literal_page(1));
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let (_, cancellation) = workflow_cancellation();
    let expected = json!({"base64":"YmM=","bytes":3,"next_offset":3,"eof":true});
    for (program, input) in [
        (definition, json!({})),
        (
            page_definition(&content::schema(), 2),
            json!({"report":{"type":"inline","text":"abc"},"offset":1}),
        ),
    ] {
        let page = runtime
            .run_test_foreground(
                Arc::new(compile_test(program).unwrap()),
                ToolCallId::new("literal-page"),
                workflow_test_context(&plane),
                input,
                cancellation.clone(),
            )
            .await
            .unwrap();
        assert_eq!(page, expected);
    }
}

#[tokio::test]
async fn manual_report_pages_reassemble_binary_bytes_and_stop_at_exact_eof() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let context = workflow_test_context(&plane);
    let (_, cancellation) = workflow_cancellation();
    let bytes = (0_u8..=255)
        .cycle()
        .take(MAX_VALUE_BYTES + 1)
        .collect::<Vec<_>>();
    let report = publish(context.native.runtime.artifacts(), &bytes);
    let program =
        Arc::new(compile_test(page_definition(&content::schema(), content::PAGE_BYTES)).unwrap());
    let mut assembled = Vec::new();
    for _ in 0..=bytes.len().div_ceil(content::PAGE_BYTES) {
        let offset = assembled.len();
        let page = runtime
            .run_test_foreground(
                program.clone(),
                ToolCallId::new("read-page"),
                context.clone(),
                json!({"report":report,"offset":offset}),
                cancellation.clone(),
            )
            .await
            .unwrap();
        let part = STANDARD.decode(page["base64"].as_str().unwrap()).unwrap();
        assert_eq!(part.len(), (bytes.len() - offset).min(content::PAGE_BYTES));
        assembled.extend(part);
        assert_eq!(page["next_offset"], assembled.len());
        assert_eq!(page["bytes"], bytes.len());
        assert_eq!(page["eof"], assembled.len() == bytes.len());
    }
    assert_eq!(assembled, bytes);
    assert!(
        runtime
            .run_test_foreground(
                program,
                ToolCallId::new("past-eof"),
                context,
                json!({"report":report,"offset":bytes.len()+1}),
                cancellation
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn inline_and_sealed_ranges_preserve_partial_utf8_and_recheck_ownership_and_integrity() {
    let plane = workflow_test_plane(1);
    let context = workflow_test_context(&plane);
    let store = context.native.runtime.artifacts();
    let (_, cancellation) = workflow_cancellation();
    let text = "🌍";
    let report = publish(store, text.as_bytes());
    for source in [json!({"type":"inline","text":text}), report.clone()] {
        let page = context
            .read_content(content::parse(&source).unwrap(), 1, 2, &cancellation)
            .await
            .unwrap();
        assert_eq!(
            page,
            json!({"base64":STANDARD.encode(&text.as_bytes()[1..3]),"next_offset":3,"bytes":4,"eof":false})
        );
    }
    let foreign =
        crate::tools::ArtifactStore::new(ConversationId::generate(), store.root()).unwrap();
    let mut wrong_hash = report.clone();
    wrong_hash["sha256"] = json!("0".repeat(64));
    let mut wrong_length = report.clone();
    wrong_length["bytes"] = json!(5);
    let mut missing = report.clone();
    missing["artifact_id"] = json!("artifact_9999");
    let runtime = workflow_runtime(&plane);
    let program = Arc::new(compile_test(page_definition(&content::schema(), 2)).unwrap());
    for invalid in [
        wrong_hash,
        wrong_length,
        missing,
        publish(&foreign, text.as_bytes()),
    ] {
        let error = runtime
            .run_test_foreground(
                program.clone(),
                ToolCallId::new("invalid-report"),
                context.clone(),
                json!({"report":invalid,"offset":0}),
                cancellation.clone(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("ContentRef"), "{error}");
        assert!(
            runtime
                .read_model
                .snapshot()
                .runs
                .iter()
                .all(|run| run.steps_consumed == 0)
        );
    }
    let id = report["artifact_id"].as_str().unwrap();
    std::fs::write(store.root().join(format!("{id}.bin")), b"oops").unwrap();
    assert!(
        context
            .read_content(content::parse(&report).unwrap(), 0, 1, &cancellation)
            .await
            .is_err()
    );
}

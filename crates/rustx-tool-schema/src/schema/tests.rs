use std::sync::Arc;

use serde_json::json;

use super::*;
use rustx_identity::ToolId;
use rustx_transcript::tools::types::{ToolExecutionPolicy, ToolOrigin, ToolReplayPolicy};

fn definition(policy: ToolExecutionPolicy, schema: Value) -> ToolDefinition {
    ToolDefinition {
        output_schema: None,
        id: ToolId::new("example"),
        name: "example".into(),
        description: "Business operation".into(),
        input_schema: Arc::new(schema),
        execution_policy: policy,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    }
}

#[test]
fn flat_calls_use_only_the_declared_business_fields() {
    let tool = definition(
        ToolExecutionPolicy::ForegroundOnly,
        json!({
            "type":"object", "additionalProperties":false,
            "properties":{"query":{"type":"string"}, "limit":{"type":"integer"}},
            "required":["query"],
        }),
    );
    let model = compile_model_definition(&tool).unwrap();
    assert_eq!(model.description, tool.description);
    assert_eq!(model.input_schema["required"], json!(["query"]));
    assert!(model.input_schema["properties"].get("arguments").is_none());
    let validator = compile_business_validator(&tool.input_schema).unwrap();
    let projected = build_validator(&model.input_schema).unwrap();
    for (call, valid) in [
        (json!({"query":"test","limit":2}), true),
        (json!({"query":"test","elevation_reason":"inspect"}), false),
        (json!({"arguments":{"query":"test"}}), false),
    ] {
        assert_eq!(projected.is_valid(&call), valid);
        assert_eq!(validator.is_valid(&call), valid);
    }
}

#[test]
fn required_business_fields_survive_at_the_root_and_in_nested_objects() {
    let schema = json!({"type":"object", "additionalProperties":false,
        "properties":{"elevation_reason":{"type":"integer"}, "arguments":{"type":"object", "properties":{
            "elevation_reason":{"type":"boolean"}
        }, "required":["elevation_reason"]}}, "required":["arguments","elevation_reason"]});
    let tool = definition(ToolExecutionPolicy::ForegroundOnly, schema.clone());
    let model = compile_model_definition(&tool).unwrap();
    let projected = build_validator(&model.input_schema).unwrap();
    for (call, valid) in [
        (
            json!({"elevation_reason":7,"arguments":{"elevation_reason":false}}),
            true,
        ),
        (
            json!({"elevation_reason":"ask","arguments":{"elevation_reason":false}}),
            false,
        ),
        (json!({"arguments":{"elevation_reason":false}}), false),
        (json!({"elevation_reason":7,"arguments":{}}), false),
    ] {
        assert_eq!(projected.is_valid(&call), valid);
        assert_eq!(validate_business_arguments(&schema, &call).is_ok(), valid);
    }
}

#[test]
fn unknown_business_properties_name_allowed_fields_and_preserve_values() {
    let schema = json!({
        "type":"object",
        "properties": {
            "options": {
                "type":"object", "additionalProperties":false,
                "properties":{"limit":{"type":"integer"}}
            }
        },
    });
    let error = validate_business_arguments(&schema, &json!({"options":{"limit":12,"typo":true}}))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Remove unknown field \"typo\" at \"/options\"."),
        "{error}"
    );
    assert!(
        error.contains("Allowed argument fields: \"limit\"."),
        "{error}"
    );
    let (_, example) = error.split_once(" Example: ").expect("a corrected call");
    let corrected: Value = serde_json::from_str(example).unwrap();
    assert_eq!(corrected, json!({"options":{"limit":12}}));
    validate_business_arguments(&schema, &corrected).unwrap();
}

#[test]
fn invocation_examples_and_validation_diagnostics_are_bounded() {
    let schema = json!({
        "type":"object", "additionalProperties":false,
        "properties": {
            "command":{"type":"string"},
            "first":{"type":"object","properties":{"keep":{"type":"integer"}},"additionalProperties":false},
            "second":{"type":"object","properties":{"keep":{"type":"integer"}},"additionalProperties":false}
        },
        "required":["command"]
    });
    let command = format!("echo {}", "é".repeat(10_000));
    let business = json!({"command":command,"typo":command});
    let validator = compile_business_validator(&schema).unwrap();
    let error = validate_with(&validator, &schema, &business)
        .unwrap_err()
        .to_string();
    let example = |error: &str| {
        assert!(error.len() < 4096, "{} bytes", error.len());
        assert_eq!(error.matches(" Example: ").count(), 1);
        let (_, example) = error.split_once(" Example: ").unwrap();
        serde_json::from_str::<Value>(example).expect("complete JSON example")
    };
    let flat = example(&error);
    assert!(error.contains("Remove unknown field \"typo\" at the root."));
    assert!(flat.get("typo").is_none());
    let truncated = flat["command"].as_str().unwrap();
    assert!(truncated.starts_with("echo é") && truncated.ends_with("..."));
    assert!(truncated.len() <= 203);
    let arguments = json!({"command":command,"first":{"typo":command},"second":{"extra":true}});
    let error = validate_business_arguments(&schema, &arguments)
        .unwrap_err()
        .to_string();
    assert!(error.contains("\"typo\" at \"/first\""), "{error}");
    assert!(error.contains("\"extra\" at \"/second\""), "{error}");
    let corrected = example(&error);
    assert_eq!(
        corrected,
        json!({"command":truncated,"first":{},"second":{}})
    );
    validate_business_arguments(&schema, &corrected).unwrap();

    let schema = json!({"type":"object", "additionalProperties":{"type":"integer"}});
    let many_errors = json!(serde_json::Map::from_iter(
        (0..100).map(|index| (format!("field-{index}"), arguments.clone()))
    ));
    let error = validate_business_arguments(&schema, &many_errors)
        .unwrap_err()
        .to_string();
    assert!(error.contains("More violations omitted."));
    let _ = example(&error);
}

#[test]
fn static_tool_references_use_root_defs_for_provider_requests() {
    let canonical = json!({
        "$id": "https://example.test/tool",
        "type": "object",
        "properties": {
            "child": {"$ref": "#"},
            "value": {"$ref": "#/$defs/value"},
            "literal": {"const": {"$ref": "https://example.test/tool"}},
        },
        "$defs": {"value": {"type": "integer"}},
        "additionalProperties": false,
    });
    let model =
        compile_model_definition(&definition(ToolExecutionPolicy::ForegroundOnly, canonical))
            .unwrap();
    let root = &model.input_schema;
    let reference = root["$ref"].as_str().unwrap();
    assert!(reference.starts_with("#/$defs/"));
    let recursive = root.pointer(&reference[1..]).unwrap();
    assert_eq!(recursive["properties"]["child"]["$ref"], reference);
    let validator = build_validator(root).unwrap();
    assert!(validator.is_valid(&json!({"value":42,"child":{"value":3}})));
    assert!(!validator.is_valid(&json!({"child":{"elevation_reason":"nested"}})));
    assert!(validator.is_valid(&json!({"literal":{"$ref":"https://example.test/tool"}})));
    assert!(!validator.is_valid(&json!({"literal":{"$ref":"changed"}})));
    assert!(model.input_schema.get("definitions").is_none());
}

#[test]
fn single_use_open_objects_stay_inline_and_preserve_arbitrary_json() {
    let canonical = json!({
        "type":"object", "additionalProperties":false,
        "properties": {
            "action":{"type":"string", "enum":["create","list"]},
            "metadata":{"type":"object", "additionalProperties":true},
        }, "required":["action"],
    });
    let compiled = compile_model_definition(&definition(
        ToolExecutionPolicy::ForegroundOnly,
        canonical.clone(),
    ))
    .unwrap();
    assert_eq!(
        compiled.input_schema["properties"]["metadata"],
        canonical["properties"]["metadata"]
    );
    assert!(compiled.input_schema.get("$defs").is_none());
    let validator = build_validator(&compiled.input_schema).unwrap();
    for metadata in [
        json!({}),
        json!({"nested":{"list":[1,null,true,"x",{}]}}),
        json!({"$ref":"literal instance data"}),
    ] {
        assert!(validator.is_valid(&json!({"action":"create", "metadata":metadata})));
    }
    assert!(!validator.is_valid(&json!({"action":"create", "metadata":"not an object"})));
}

#[test]
fn shared_schemas_remain_shared_instead_of_expanding_a_dag() {
    let canonical = json!({
        "type":"object", "properties":{
            "left":{"$ref":"#/$defs/shared"},
            "right":{"$ref":"#/$defs/shared"},
        },
        "$defs":{"shared":{"type":"object", "properties":{"value":{"type":"string"}}}},
    });
    let compiled =
        compile_model_definition(&definition(ToolExecutionPolicy::ForegroundOnly, canonical))
            .unwrap();
    let root = &compiled.input_schema;
    assert_eq!(root["type"], "object");
    let reference = root["properties"]["left"]["$ref"].as_str().unwrap();
    assert_eq!(root["properties"]["right"]["$ref"], reference);
    assert_eq!(compiled.input_schema["$defs"].as_object().unwrap().len(), 1);
    assert_eq!(
        compiled.input_schema.pointer(&reference[1..]).unwrap()["properties"]["value"]["type"],
        "string"
    );
}

#[test]
fn projection_matches_the_original_validator_on_complex_roots() {
    let cases = [
        json!({"type":"object","enum":[{}, {"a":1}, {"child":{"elevation_reason":7}}]}),
        json!({"type":"object","const":{"command":"status"}}),
        json!({"type":"object","properties":{"command":{"type":"string"}},"required":["command"],"propertyNames":{"pattern":"^[a-z]+$"}}),
        json!({"type":"object","patternProperties":{"^a":{"type":"integer"}},"additionalProperties":false}),
        json!({"type":"object","minProperties":1,"maxProperties":1}),
        json!({"type":"object","maxProperties":0}),
        json!({"type":"object","minProperties":1.0,"maxProperties":2.0}),
        json!({"type":"object","additionalProperties":{"type":"integer"}}),
        json!({"type":"object","allOf":[{"properties":{"a":{"type":"integer"}},"additionalProperties":false},{"enum":[{}, {"a":1}]}]}),
        json!({"type":"object","anyOf":[{"required":["a"],"properties":{"a":{}}},{"required":["b"],"properties":{"b":{}}}],"unevaluatedProperties":false}),
        json!({"type":"object","oneOf":[{"const":{"a":1}},{"properties":{"b":{}},"required":["b"],"additionalProperties":false}]}),
        json!({"type":"object","allOf":[{"$ref":"#/$defs/item"}],"$defs":{"item":{"oneOf":[{"const":{}},{"const":{"a":1}}]}}}),
        json!({"type":"object","if":{"const":{}},"then":{"maxProperties":0},"else":{"required":["a"]}}),
        json!({"$schema":"http://json-schema.org/draft-07/schema#","type":"object","dependencies":{"command":["mode"]}}),
        json!({"type":"object","properties":{"child":{"$ref":"#"}},"additionalProperties":false}),
        json!({"type":"object","properties":{"literal":{"const":{"$ref":"#/definitions/value"}},"value":{"$ref":"#/definitions/value"}},"definitions":{"value":{"type":"integer"}}}),
    ];
    let values = [
        json!({}),
        json!({"a":1}),
        json!({"a":"wrong"}),
        json!({"b":2}),
        json!({"a":1,"b":2}),
        json!({"command":"status"}),
        json!({"command":"status","mode":1}),
        json!({"child":{"elevation_reason":7}}),
        json!({"child":{"child":{}}}),
        json!({"child":{"extra":true}}),
        json!({"literal":{"$ref":"#/definitions/value"},"value":1}),
    ];
    for schema in cases {
        let canonical = compile_business_validator(&schema).unwrap();
        let original = definition(ToolExecutionPolicy::ForegroundOnly, schema.clone());
        let compiled = compile_model_definition(&original).unwrap();
        assert_eq!(original.input_schema.as_ref(), &schema);
        let model = build_validator(&compiled.input_schema).unwrap();
        for call in &values {
            assert_eq!(
                model.is_valid(call),
                canonical.is_valid(call),
                "schema={schema}, call={call}, projection={}",
                compiled.input_schema
            );
        }
    }
}

#[test]
fn shared_root_and_nested_references_enforce_the_same_fields() {
    let schema = json!({
        "type":"object", "allOf":[{"$ref":"#/$defs/body"}],
        "$defs":{"body":{
            "type":"object", "properties":{
                "value":{"type":"integer"}, "child":{"$ref":"#/$defs/body"}
            }, "additionalProperties":false, "maxProperties":1
        }}
    });
    let tool = definition(ToolExecutionPolicy::ForegroundOnly, schema.clone());
    let model = compile_model_definition(&tool).unwrap();
    let projected = build_validator(&model.input_schema).unwrap();
    let business = compile_business_validator(&schema).unwrap();
    for (call, valid) in [
        (json!({"child":{"value":1}}), true),
        (json!({"elevation_reason":true}), false),
        (json!({"child":{"elevation_reason":"ask"}}), false),
        (json!({"child":{"value":"wrong"}}), false),
        (json!({"child":{},"value":1}), false),
    ] {
        assert_eq!(projected.is_valid(&call), valid, "{call}");
        assert_eq!(business.is_valid(&call), valid, "{call}");
    }
}

#[test]
fn invalid_schema_is_rejected_before_it_can_be_hidden_by_reference_rewriting() {
    for schema in [
        json!({"type":"object","properties":{"x":{"type":7}}}),
        json!({"$schema":"http://json-schema.org/draft-07/schema#","type":"object","$ref":"#/definitions/a","required":7,"definitions":{"a":{}}}),
        json!({"type":"object","$ref":"#/missing"}),
    ] {
        assert!(
            compile_model_definition(&definition(ToolExecutionPolicy::ForegroundOnly, schema))
                .is_err()
        );
    }
}

#[test]
fn business_validation_never_reads_a_schema_reference_from_the_host() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("private.json");
    let marker = "business-validation-must-not-read-local-content";
    std::fs::write(&path, json!({"x-private-marker": marker}).to_string()).unwrap();
    let schema = json!({"type": "object", "$ref": format!("file://{}", path.display())});
    let error = validate_business_arguments(&schema, &json!({})).unwrap_err();
    assert!(matches!(error, SchemaError::InvalidSchema(_)));
    assert!(error.to_string().contains("does not fetch resources"));
    assert!(!error.to_string().contains(marker));
    assert!(
        compile_model_definition(&definition(ToolExecutionPolicy::ForegroundOnly, schema)).is_err()
    );
}

#[test]
fn dependency_defaults_cannot_reintroduce_schema_host_access() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("private.json");
    std::fs::write(&path, r#"{"x-private-marker":"do-not-read"}"#).unwrap();
    let schema = json!({"type": "object", "$ref": format!("file://{}", path.display())});
    assert!(Validator::new(&schema).is_err());
}

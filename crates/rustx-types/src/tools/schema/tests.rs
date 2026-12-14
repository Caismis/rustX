use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::runtime::identity::ToolId;
use crate::tools::types::{ToolOrigin, ToolReplayPolicy};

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
    let model = compile_model_definition(&tool, true).unwrap();
    assert_eq!(model.description, tool.description);
    assert_eq!(model.input_schema["required"], json!(["query"]));
    assert!(model.input_schema["properties"].get("arguments").is_none());
    let validator = compile_business_validator(&tool.input_schema).unwrap();
    let call = json!({"query":"test","limit":2,"elevation_reason":"  inspect  "});
    assert!(
        build_validator(&model.input_schema)
            .unwrap()
            .is_valid(&call)
    );
    let (_, reason, business) = resolve_invocation_metadata(&tool, &call, true).unwrap();
    assert_eq!(reason.as_deref(), Some("inspect"));
    assert_eq!(business, json!({"query":"test", "limit":2}));
    validate_with(&validator, &tool.input_schema, &business, reason.as_deref()).unwrap();

    let wrapped = json!({"arguments":{"query":"test"},"elevation_reason":"inspect"});
    assert!(
        !build_validator(&model.input_schema)
            .unwrap()
            .is_valid(&wrapped)
    );
    let (_, _, business) = resolve_invocation_metadata(&tool, &wrapped, true).unwrap();
    assert!(!validator.is_valid(&business));
}

#[test]
fn genuine_arguments_and_nested_reasons_remain_business_data() {
    let schema = json!({"type":"object", "additionalProperties":false,
        "properties":{"arguments":{"type":"object", "properties":{
            "elevation_reason":{"type":"integer"}, "arguments":{"type":"array"}
        }, "required":["elevation_reason"]}}, "required":["arguments"]});
    let tool = definition(ToolExecutionPolicy::ForegroundOnly, schema.clone());
    let business =
        json!({"arguments":{"elevation_reason":7,"arguments":[{"elevation_reason":false}]}});
    let mut call = business.clone();
    call[ELEVATION_REASON_FIELD] = json!("  permit  ");
    let model = compile_model_definition(&tool, true).unwrap();
    assert!(
        build_validator(&model.input_schema)
            .unwrap()
            .is_valid(&call)
    );
    let (_, reason, stripped) = resolve_invocation_metadata(&tool, &call, true).unwrap();
    assert_eq!(reason.as_deref(), Some("permit"));
    assert_eq!(stripped, business);
    validate_business_arguments(&schema, &stripped).unwrap();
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
    let reason = "Inspect generated output 界".repeat(10_000);
    let tool = definition(ToolExecutionPolicy::ForegroundOnly, schema.clone());
    let (_, extracted, business) = resolve_invocation_metadata(
        &tool,
        &json!({"command":command,"typo":command,"elevation_reason":reason}),
        true,
    )
    .unwrap();
    assert_eq!(extracted.as_deref(), Some(reason.as_str()));
    let validator = compile_business_validator(&schema).unwrap();
    let error = validate_with(&validator, &schema, &business, extracted.as_deref())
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
    assert!(flat["elevation_reason"].as_str().unwrap().ends_with("..."));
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
    let model = compile_model_definition(
        &definition(ToolExecutionPolicy::ForegroundOnly, canonical),
        true,
    )
    .unwrap();
    let root = &model.input_schema;
    let child_ref = root["properties"]["child"]["$ref"].as_str().unwrap();
    assert!(child_ref.starts_with("#/$defs/"));
    let nested = root.pointer(&child_ref[1..]).unwrap();
    assert!(nested["properties"].get(ELEVATION_REASON_FIELD).is_none());
    let validator = build_validator(root).unwrap();
    assert!(validator.is_valid(&json!({"value":42,"child":{"value":3},"elevation_reason":"ask"})));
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
    let compiled = compile_model_definition(
        &definition(ToolExecutionPolicy::ForegroundOnly, canonical.clone()),
        true,
    )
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
    let compiled = compile_model_definition(
        &definition(ToolExecutionPolicy::ForegroundOnly, canonical),
        true,
    )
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
        let compiled = compile_model_definition(&original, true).unwrap();
        assert_eq!(original.input_schema.as_ref(), &schema);
        let model = build_validator(&compiled.input_schema).unwrap();
        for business in &values {
            for reason in [None, Some(json!("Request elevation"))] {
                let mut call = business.clone();
                if let Some(reason) = reason {
                    call[ELEVATION_REASON_FIELD] = reason;
                }
                let (_, _, stripped) = resolve_invocation_metadata(&original, &call, true).unwrap();
                assert_eq!(stripped, *business);
                assert_eq!(
                    model.is_valid(&call),
                    canonical.is_valid(&stripped),
                    "schema={schema}, call={call}, projection={}",
                    compiled.input_schema
                );
            }
        }
    }
}

#[test]
fn shared_root_and_nested_references_keep_distinct_metadata_rules() {
    let schema = json!({
        "type":"object", "allOf":[{"$ref":"#/$defs/body"}],
        "$defs":{"body":{
            "type":"object", "properties":{
                "value":{"type":"integer"}, "child":{"$ref":"#/$defs/body"}
            }, "additionalProperties":false, "maxProperties":1
        }}
    });
    let tool = definition(ToolExecutionPolicy::ForegroundOnly, schema.clone());
    let model = compile_model_definition(&tool, true).unwrap();
    let projected = build_validator(&model.input_schema).unwrap();
    let business = compile_business_validator(&schema).unwrap();
    for (call, valid) in [
        (json!({"child":{"value":1},"elevation_reason":"ask"}), true),
        (json!({"child":{"elevation_reason":"ask"}}), false),
        (
            json!({"child":{"value":"wrong"},"elevation_reason":"ask"}),
            false,
        ),
        (
            json!({"child":{},"value":1,"elevation_reason":"ask"}),
            false,
        ),
    ] {
        let (_, _, stripped) = resolve_invocation_metadata(&tool, &call, true).unwrap();
        assert_eq!(projected.is_valid(&call), valid, "{call}");
        assert_eq!(business.is_valid(&stripped), valid, "{stripped}");
    }
}

#[test]
fn reserved_root_collisions_are_rejected_before_registration() {
    for schema in [
        json!({"type":"object","properties":{"elevation_reason":{"type":"string"}}}),
        json!({"type":"object","oneOf":[{"required":["elevation_reason"]},{}]}),
        json!({"type":"object","anyOf":[{"const":{"elevation_reason":null}}]}),
        json!({"type":"object","enum":[{"elevation_reason":true}]}),
        json!({"type":"object","patternProperties":{"^elevation_reason$":{}}}),
        json!({"type":"object","dependentRequired":{"business":["elevation_reason"]}}),
        json!({"type":"object","allOf":[{"$ref":"#/$defs/shared"}],"$defs":{"shared":{"properties":{"elevation_reason":{}}}}}),
    ] {
        assert!(validate_canonical_schema(&schema).is_err(), "{schema}");
        assert!(compile_business_validator(&schema).is_err(), "{schema}");
        let tool = definition(ToolExecutionPolicy::ForegroundOnly, schema);
        for enabled in [false, true] {
            let error = compile_model_definition(&tool, enabled).unwrap_err();
            assert!(
                error.to_string().contains(ELEVATION_REASON_FIELD),
                "{error}"
            );
        }
    }
}

#[test]
fn reasons_are_optional_trimmed_and_not_subject_to_a_separate_size_limit() {
    let tool = definition(
        ToolExecutionPolicy::ForegroundOnly,
        json!({"type":"object"}),
    );
    let model = compile_model_definition(&tool, true).unwrap();
    let field = &model.input_schema["properties"][ELEVATION_REASON_FIELD];
    assert_eq!(field["type"], "string");
    assert!(field.get("maxLength").is_none());
    let validator = build_validator(&model.input_schema).unwrap();
    for call in [
        json!({}),
        json!({"elevation_reason":null}),
        json!({"elevation_reason":"  \n "}),
    ] {
        assert_eq!(
            resolve_invocation_metadata(&tool, &call, true).unwrap().1,
            None
        );
    }
    for reason in [
        "界".repeat(171),
        "x".repeat(513),
        "review 🦀".repeat(10_000),
    ] {
        let call = json!({"elevation_reason":format!("  {reason}  ")});
        assert!(validator.is_valid(&call));
        assert_eq!(
            resolve_invocation_metadata(&tool, &call, true).unwrap().1,
            Some(reason)
        );
    }
    for reason in [
        json!(false),
        json!(7),
        json!([]),
        json!({"large":"x".repeat(50_000)}),
    ] {
        let call = json!({"elevation_reason":reason});
        let error = resolve_invocation_metadata(&tool, &call, true).unwrap_err();
        assert!(matches!(error, SchemaError::InvalidElevationReason(_)));
        assert!(error.to_string().len() < 4096);
        assert!(error.to_string().ends_with("Example: {}"));
    }
    for call in [json!(null), json!(false), json!([]), json!("query")] {
        assert!(matches!(
            resolve_invocation_metadata(&tool, &call, true),
            Err(SchemaError::InvalidArguments(_))
        ));
    }
}

#[test]
fn fixed_policies_resolve_ownership_from_flat_calls() {
    for (policy, mode) in [
        (
            ToolExecutionPolicy::ForegroundOnly,
            ToolInvocationMode::Foreground,
        ),
        (
            ToolExecutionPolicy::BackgroundOnly,
            ToolInvocationMode::Background,
        ),
    ] {
        assert_eq!(
            resolve_invocation_metadata(
                &definition(policy, json!({"type":"object"})),
                &json!({}),
                true
            )
            .unwrap()
            .0,
            mode
        );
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
            compile_model_definition(
                &definition(ToolExecutionPolicy::ForegroundOnly, schema),
                true,
            )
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
        compile_model_definition(
            &definition(ToolExecutionPolicy::ForegroundOnly, schema),
            true
        )
        .is_err()
    );
}

#[test]
fn dependency_defaults_cannot_reintroduce_schema_host_access() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("private.json");
    std::fs::write(&path, r#"{"x-private-marker":"do-not-read"}"#).unwrap();
    let schema = json!({"type": "object", "$ref": format!("file://{}", path.display())});
    // This intentionally bypasses our explicit builder. The dependency feature
    // boundary also protects owner paths that construct their own validator.
    assert!(Validator::new(&schema).is_err());
}

#[test]
fn elevation_metadata_follows_tool_identity_and_the_permission_matrix() {
    let reason = json!({"elevation_reason": "request approval"});
    let mut tool = definition(
        ToolExecutionPolicy::ForegroundOnly,
        json!({"type": "object"}),
    );
    for (name, expected) in [
        ("read", false),
        ("find", false),
        ("ls", false),
        ("grep", false),
        ("todo_write", false),
        ("get_goal", false),
        ("update_goal", true),
        ("ask_user_question", false),
        ("present", false),
        ("job_list", false),
        ("codemode", true),
        ("write", true),
        ("edit", true),
        ("bash", true),
        ("create_goal", true),
    ] {
        tool.name = name.into();
        let model = compile_model_definition(&tool, expected).unwrap();
        assert_eq!(
            model.input_schema["properties"]
                .get(ELEVATION_REASON_FIELD)
                .is_some(),
            expected,
            "{name}"
        );
        assert_eq!(
            resolve_invocation_metadata(&tool, &reason, expected).is_ok(),
            expected,
            "{name}"
        );
        assert!(resolve_invocation_metadata(&tool, &json!({}), expected).is_ok());
    }
    tool.name = "get_goal".into();
    tool.id = crate::runtime::identity::ToolId::new("tool-workflow-get_goal");
    assert!(
        compile_model_definition(&tool, true).unwrap().input_schema["properties"]
            .get(ELEVATION_REASON_FIELD)
            .is_some()
    );
    assert!(resolve_invocation_metadata(&tool, &reason, true).is_ok());
    tool.id = crate::runtime::identity::ToolId::new("tool-host-read");
    tool.name = "read".into();
    tool.origin = ToolOrigin::Host {
        namespace: None,
        name: "read".into(),
    };
    assert!(
        compile_model_definition(&tool, true).unwrap().input_schema["properties"]
            .get(ELEVATION_REASON_FIELD)
            .is_some()
    );
    assert!(resolve_invocation_metadata(&tool, &reason, true).is_ok());
}

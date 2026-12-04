use std::sync::Arc;

use super::*;
use crate::runtime::identity::ToolId;
use crate::tools::types::{ToolOrigin, ToolReplayPolicy};

fn definition(policy: ToolExecutionPolicy, schema: Value) -> ToolDefinition {
    ToolDefinition {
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
fn misplaced_and_flat_tool_inputs_have_valid_corrections() {
    let tool = definition(
        ToolExecutionPolicy::ForegroundOnly,
        json!({
            "type":"object", "additionalProperties":false,
            "properties":{"query":{"type":"string"}, "limit":{"type":"integer"}},
            "required":["query"],
        }),
    );
    let reason = "Inspect the workspace";
    for (call, supports_elevation, diagnostics, corrected) in [
        (
            json!({"arguments":{"query":"test"},"limit":2,"typo":true}),
            false,
            [
                "Move \"limit\" inside \"arguments\".",
                "Remove unknown outer field \"typo\". Accepted outer fields: \"arguments\".",
            ],
            json!({"arguments":{"query":"test","limit":2}}),
        ),
        (
            json!({"query":"test","limit":2,"elevation_reason":reason}),
            true,
            [
                "Wrap \"query\" inside the \"arguments\" object.",
                "Wrap \"limit\" inside the \"arguments\" object.",
            ],
            json!({"arguments":{"query":"test","limit":2},"elevation_reason":reason}),
        ),
    ] {
        let error = resolve_invocation_metadata(&tool, &call, supports_elevation)
            .unwrap_err()
            .to_string();
        for diagnostic in diagnostics {
            assert!(error.contains(diagnostic), "{error}");
        }
        let (_, example) = error.split_once(" Example: ").expect("a corrected call");
        assert_eq!(serde_json::from_str::<Value>(example).unwrap(), corrected);
        let (_, _, arguments) =
            resolve_invocation_metadata(&tool, &corrected, supports_elevation).unwrap();
        validate_business_arguments(&tool.input_schema, &arguments).unwrap();
    }
}

#[test]
fn reserved_outer_properties_use_a_payload_independent_diagnostic() {
    let tool = definition(
        ToolExecutionPolicy::ForegroundOnly,
        json!({"type":"object"}),
    );
    let private_key = format!("__rustx_{}", "秘密".repeat(1024));
    for call in [
        json!({"arguments":{"query":"test"}, "__rustx_typo":true}),
        json!({"arguments":{"query":private_key}, (private_key):true, "elevation_reason":false}),
        json!({"other":"typo", "__rustx_typo":true}),
    ] {
        let error = resolve_invocation_metadata(&tool, &call, true).unwrap_err();
        let SchemaError::InvalidArguments(detail) = error else {
            panic!("expected a rejection of the invocation envelope: {error}");
        };
        assert_eq!(
            detail,
            "$ contains a reserved __rustx_* runtime envelope property. Remove all reserved envelope fields."
        );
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
        error.contains("Remove unknown field \"typo\" at \"/options\" inside \"arguments\"."),
        "{error}"
    );
    assert!(
        error.contains("Allowed argument fields: \"limit\"."),
        "{error}"
    );
    let (_, example) = error.split_once(" Example: ").expect("a corrected call");
    let corrected: Value = serde_json::from_str(example).unwrap();
    assert_eq!(corrected, json!({"arguments":{"options":{"limit":12}}}));
    validate_business_arguments(&schema, &corrected["arguments"]).unwrap();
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
    let reason = "Inspect generated output";
    let tool = definition(ToolExecutionPolicy::ForegroundOnly, schema.clone());
    let error = resolve_invocation_metadata(
        &tool,
        &json!({"command":command,"typo":command,"elevation_reason":reason}),
        true,
    )
    .unwrap_err()
    .to_string();
    let example = |error: &str| {
        assert!(error.len() < 4096, "{} bytes", error.len());
        assert_eq!(error.matches(" Example: ").count(), 1);
        let (_, example) = error.split_once(" Example: ").unwrap();
        serde_json::from_str::<Value>(example).expect("complete JSON example")
    };
    let wrap = example(&error);
    assert!(error.contains("Remove unknown outer field \"typo\"."));
    assert_eq!(wrap["elevation_reason"], reason);
    assert!(wrap["arguments"].get("typo").is_none());
    let truncated = wrap["arguments"]["command"].as_str().unwrap();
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
        json!({"arguments":{"command":truncated,"first":{},"second":{}}})
    );
    validate_business_arguments(&schema, &corrected["arguments"]).unwrap();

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
        &definition(ToolExecutionPolicy::ForegroundOnly, canonical.clone()),
        true,
    )
    .unwrap();
    let reference = model.input_schema["properties"]["arguments"]["$ref"]
        .as_str()
        .unwrap();
    assert!(reference.starts_with("#/$defs/"), "{reference}");
    let root = model.input_schema.pointer(&reference[1..]).unwrap();
    assert_eq!(root["type"], "object");
    let child_ref = root["properties"]["child"]["$ref"].as_str().unwrap();
    assert!(child_ref.starts_with("#/$defs/"));
    assert_eq!(child_ref, reference);
    assert_eq!(root["properties"]["value"]["type"], "integer");
    assert_eq!(
        root["properties"]["literal"]["const"],
        canonical["properties"]["literal"]["const"]
    );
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
    assert_eq!(compiled.input_schema["properties"]["arguments"], canonical);
    assert!(compiled.input_schema.get("$defs").is_none());
    let validator = build_validator(&compiled.input_schema).unwrap();
    for metadata in [
        json!({}),
        json!({"nested":{"list":[1,null,true,"x",{}]}}),
        json!({"$ref":"literal instance data"}),
    ] {
        assert!(validator.is_valid(&json!({"arguments":{"action":"create", "metadata":metadata}})));
    }
    assert!(
        !validator.is_valid(&json!({"arguments":{"action":"create", "metadata":"not an object"}}))
    );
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
    let root = &compiled.input_schema["properties"]["arguments"];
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
fn wrapped_projection_preserves_business_semantics_and_metadata_names() {
    let cases = [
        json!({"type":"object","enum":[{}]}),
        json!({"type":"object","const":{"command":"status"}}),
        json!({"type":"object","properties":{"command":{"type":"string"}},"required":["command"],"propertyNames":{"pattern":"^[a-z]+$"}}),
        json!({"type":"object","patternProperties":{"^e":{"type":"integer"}},"additionalProperties":false}),
        json!({"type":"object","minProperties":1,"maxProperties":1}),
        json!({"type":"object","properties":{"business_mode":{"type":"integer"},"elevation_reason":{"type":"boolean"},"__rustx_business":{}},"required":["business_mode","elevation_reason"]}),
        json!({"type":"object","allOf":[{"required":["a"]}],"anyOf":[{"required":["b"]},{"required":["c"]}]}),
        json!({"$schema":"http://json-schema.org/draft-07/schema#","type":"object","dependencies":{"command":["mode"]}}),
        json!({"type":"object","properties":{"child":{"$ref":"#"}},"additionalProperties":false}),
        json!({"type":"object","properties":{"literal":{"const":{"$ref":"#/definitions/value"}},"value":{"$ref":"#/definitions/value"}},"definitions":{"value":{"type":"integer"}}}),
    ];
    let values = [
        json!({}),
        json!({"command":"status"}),
        json!({"command":"status","mode":1}),
        json!({"elevation_reason":1}),
        json!({"business_mode":1,"elevation_reason":true,"__rustx_business":7}),
        json!({"a":1,"b":2}),
        json!({"child":{"child":{}}}),
        json!({"child":{"extra":true}}),
        json!({"literal":{"$ref":"#/definitions/value"},"value":1}),
    ];
    for schema in cases {
        let canonical = build_validator(&schema).unwrap();
        for policy in [
            ToolExecutionPolicy::ForegroundOnly,
            ToolExecutionPolicy::BackgroundOnly,
        ] {
            let original = definition(policy, schema.clone());
            let compiled = compile_model_definition(&original, true).unwrap();
            assert_eq!(original.input_schema.as_ref(), &schema);
            let model = build_validator(&compiled.input_schema).unwrap();
            for business in &values {
                for reason in [None, Some(json!(null)), Some(json!("Request elevation"))] {
                    let mut envelope = json!({"arguments":business});
                    if let Some(reason) = reason {
                        envelope[ELEVATION_REASON_FIELD] = reason;
                    }
                    assert_eq!(
                        model.is_valid(&envelope),
                        canonical.is_valid(business),
                        "schema={schema}, call={envelope}"
                    );
                    assert_eq!(
                        resolve_invocation_metadata(&original, &envelope, true)
                            .unwrap()
                            .2,
                        *business
                    );
                }
            }
        }
    }
}

#[test]
fn decoder_rejects_flat_calls_unknown_metadata_and_missing_business() {
    let foreground = definition(
        ToolExecutionPolicy::ForegroundOnly,
        json!({"type":"object"}),
    );
    for call in [
        json!({}),
        json!({"command":"status"}),
        json!({"arguments":[]}),
        json!({"arguments":{},"command":"status"}),
        json!({"arguments":{},"__rustx_approval":true}),
        json!({"arguments":{},"business_mode":"foreground"}),
    ] {
        assert!(
            resolve_invocation_metadata(&foreground, &call, true).is_err(),
            "{call}"
        );
    }
}

#[test]
fn decoder_enforces_elevation_utf8_budget_and_preserves_business_names() {
    let foreground = definition(
        ToolExecutionPolicy::ForegroundOnly,
        json!({"type":"object"}),
    );
    for reason in [json!(null), json!("  "), json!("\n")] {
        assert_eq!(
            resolve_invocation_metadata(
                &foreground,
                &json!({"arguments":{},"elevation_reason":reason}),
                true,
            )
            .unwrap()
            .1,
            None
        );
    }
    assert_eq!(resolve_invocation_metadata(&foreground,&json!({"arguments":{"elevation_reason":7,"business_mode":false},"elevation_reason":"  permit  "}),true).unwrap(),(ToolInvocationMode::Foreground,Some("permit".into()),json!({"elevation_reason":7,"business_mode":false})));
    for reason in [
        json!("界".repeat(171)),
        json!("x".repeat(513)),
        json!(false),
        json!(7),
        json!([]),
    ] {
        assert!(matches!(
            resolve_invocation_metadata(
                &foreground,
                &json!({"arguments":{},"elevation_reason":reason}),
                true,
            ),
            Err(SchemaError::InvalidElevationReason(_))
        ));
    }
    assert!(
        resolve_invocation_metadata(
            &foreground,
            &json!({"arguments":{},"elevation_reason":"界".repeat(170)}),
            true,
        )
        .is_ok()
    );
}

#[test]
fn fixed_policies_resolve_ownership_with_the_same_envelope() {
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
                &json!({"arguments":{}}),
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
    let reason = json!({"arguments": {}, "elevation_reason": "request approval"});
    let mut tool = definition(
        ToolExecutionPolicy::ForegroundOnly,
        json!({"type": "object"}),
    );
    for (name, expected) in [
        ("read", false),
        ("read_image", false),
        ("glob", false),
        ("grep", false),
        ("todo", false),
        ("get_goal", false),
        ("update_goal", false),
        ("ask_user", false),
        ("present", false),
        ("job_status", false),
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
        assert!(resolve_invocation_metadata(&tool, &json!({"arguments":{}}), expected).is_ok());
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

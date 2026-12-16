//! Structural authoring schemas derived from native document types.
//! Cross-reference and execution semantics stay in native validators.

use serde_json::Value;
use std::collections::BTreeMap;

/// Generate the checked-in editor schemas, deterministically and offline.
///
/// # Panics
/// Only if an authoritative schema implementation produces non-serializable data.
#[must_use]
pub fn generate() -> BTreeMap<&'static str, Value> {
    let mut schemas = BTreeMap::from([
        (
            "agent.schema.json",
            serde_json::to_value(crate::toml_authoring::source_schema::<
                super::config::NamedAgentProfileDocument,
            >())
            .expect("schema serializes"),
        ),
        (
            "rustx.schema.json",
            super::configuration::semantics::authoring_schema(),
        ),
        (
            "mcp.schema.json",
            serde_json::to_value(crate::toml_authoring::source_schema::<
                super::mcp_resources::McpDocument,
            >())
            .expect("schema serializes"),
        ),
        (
            "hook.schema.json",
            serde_json::to_value(crate::toml_authoring::source_schema::<
                crate::runtime::hooks::HookFileDocument,
            >())
            .expect("schema serializes"),
        ),
        (
            "workflow.schema.json",
            serde_json::to_value(schemars::schema_for!(
                crate::workflow_file::WorkflowFileDocument
            ))
            .expect("schema serializes"),
        ),
    ]);
    for (name, schema) in &mut schemas {
        if matches!(
            *name,
            "rustx.schema.json" | "mcp.schema.json" | "agent.schema.json" | "hook.schema.json"
        ) {
            toml_domain(schema);
        }
        schema.sort_all_objects();
    }
    schemas
}

// JSON Schema is an editor artifact. TOML has omission but no null literal;
// typed reset modes are described by the authoring enums, never Option's JSON null.
fn toml_domain(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if object.get("default") == Some(&Value::Null) {
                object.remove("default");
            }
            if let Some(Value::Array(types)) = object.get_mut("type") {
                types.retain(|t| t != "null");
            }
            for union in ["anyOf", "oneOf"] {
                if let Some(Value::Array(branches)) = object.get_mut(union) {
                    branches.retain(|branch| branch.get("type").is_none_or(|kind| kind != "null"));
                }
            }
            for child in object.values_mut() {
                toml_domain(child);
            }
        }
        Value::Array(array) => {
            for child in array {
                toml_domain(child);
            }
        }
        _ => {}
    }
}
#[cfg(test)]
mod tests {
    use crate::runtime::workflow::{WorkflowDefinition, WorkflowNodeDefinition};
    use serde_json::json;

    fn workflow(node: &serde_json::Value) -> serde_json::Value {
        json!({
            "description":"selector contract",
            "block":{
                "input":{"type":"object"}, "nodes": {"workflow_start":{"type":"start"},
                    "work":node,
                    "done":{"type":"return","outputs":[]}
                },"edges": [{"from":"workflow_start","to":"work"},{"from":"work","to":"done"}],}
        })
    }

    #[test]
    fn workflow_tool_authoring_and_schema_are_exact_only() {
        use crate::runtime::workflow::WorkflowToolSelector;
        let schema = super::generate()["workflow.schema.json"].clone();
        let validator = jsonschema::Validator::new(&schema).unwrap();
        let variants = schema["$defs"]["WorkflowToolSelector"]["oneOf"]
            .as_array()
            .unwrap();
        assert_eq!(variants.len(), 2);
        assert_eq!(variants[0]["properties"]["origin"]["const"], "builtin");
        assert_eq!(variants[1]["properties"]["origin"]["const"], "source");
        for selector in [
            json!({"origin":"builtin","name":"read"}),
            json!({"origin":"source","source_id":"github","name":"get_issue"}),
            json!({"origin":"source","source_id":"python:data-analysis","name":"run_python"}),
            json!({"origin":"source","source_id":"a/b ? 工具","name":" leading / 工具*? "}),
        ] {
            let node = json!({"type":"tool","selector":selector,
                "arguments":{"type":"literal","value":{}},
                "result":{"type":"json","schema":{"type":"object"}}});
            let document = workflow(&node);
            assert!(validator.is_valid(&document));
            let parsed: WorkflowDefinition =
                serde_yaml_ng::from_str(&serde_yaml_ng::to_string(&document).unwrap()).unwrap();
            let WorkflowNodeDefinition::Tool {
                selector: exact, ..
            } = &parsed.block.nodes["work"]
            else {
                panic!("Tool node")
            };
            // Exhaustive: every authored executable selector has one exact name.
            let name = match exact {
                WorkflowToolSelector::Builtin { name }
                | WorkflowToolSelector::Source { name, .. } => name,
            };
            assert_eq!(name, selector["name"].as_str().unwrap());
            {
                let pointer = "/block/nodes/work/selector";
                let mut invalid = document.clone();
                *invalid.pointer_mut(pointer).unwrap() =
                    json!({"origin":"all","source_id":"github"});
                assert!(!validator.is_valid(&invalid), "{pointer}");
                assert!(
                    serde_yaml_ng::from_str::<WorkflowDefinition>(
                        &serde_yaml_ng::to_string(&invalid).unwrap()
                    )
                    .is_err(),
                    "{pointer}"
                );
            }
        }
    }

    #[test]
    fn standalone_hook_schema_uses_file_identity_and_toml_values() {
        let schema = super::generate()["hook.schema.json"].clone();
        let validator = jsonschema::Validator::new(&schema).unwrap();
        let document = json!({
            "phase": "session_start", "deadline_seconds": 10,
            "handler": {"type": "command", "argv": ["/bin/true"]}
        });
        assert!(validator.is_valid(&document));
        let mut with_authored_id = document.clone();
        with_authored_id["id"] = json!("not-file-owned");
        assert!(!validator.is_valid(&with_authored_id));
        let mut zero_deadline = document.clone();
        zero_deadline["deadline_seconds"] = json!(0);
        assert!(!validator.is_valid(&zero_deadline));
        let mut no_command = document.clone();
        no_command["handler"]["argv"] = json!([]);
        assert!(!validator.is_valid(&no_command));
        let mut with_null = document;
        with_null["tool_id"] = json!(null);
        assert!(!validator.is_valid(&with_null));
    }

    #[test]
    fn source_policy_authoring_schema_requires_a_complete_policy() {
        let schemas = super::generate();
        for (name, root) in [("rustx.schema.json", true), ("agent.schema.json", false)] {
            let validator = jsonschema::validator_for(&schemas[name]).unwrap();
            let document = |policy| {
                let tools = json!({"sources": {"docs": policy}});
                if root {
                    json!({"agent": {"tools": tools}})
                } else {
                    json!({"description": "Review", "instructions": "Review code", "tools": tools})
                }
            };
            for exposure in ["direct", "code_mode", "disabled"] {
                for selection in [json!("all"), json!(["exact / Tool*?"])] {
                    let valid = document(json!({"exposure": exposure, "selection": selection}));
                    assert!(validator.is_valid(&valid), "{name}: {valid}");
                }
            }
            for policy in [
                json!("all"),
                json!(["fetch"]),
                json!({"selection": "all"}),
                json!({"exposure": "disabled"}),
                json!({"exposure": "both", "selection": "all"}),
                json!({"exposure": "direct", "selection": "*"}),
                json!({"exposure": "direct", "selection": []}),
                json!({"exposure": "direct", "selection": [""]}),
                json!({"exposure": "direct", "selection": ["fetch", "fetch"]}),
                json!({"exposure": "direct", "selection": "all", "enabled": false}),
            ] {
                let invalid = document(policy);
                assert!(!validator.is_valid(&invalid), "{name}: {invalid}");
            }
        }
    }

    #[test]
    fn source_request_parameter_schemas_are_json_strings() {
        for (name, schema) in super::generate() {
            if matches!(
                name,
                "workflow.schema.json" | "mcp.schema.json" | "hook.schema.json"
            ) {
                continue;
            }
            let text = schema.to_string();
            assert!(!text.contains("request_params_json"));
            // The obsolete per-invocation field remains absent; the optional
            // Model-owned reasoning_profile_order is a separate contract.
            assert!(!text.contains("\"reasoning_profile\""));
            assert!(!text.contains("\"RequestParams\""), "{name}");
            let parameter_schema =
                json!({"$ref":"#/$defs/RequestParamsJson", "$defs":schema["$defs"]});
            let validator = jsonschema::validator_for(&parameter_schema).unwrap();
            assert!(validator.is_valid(&json!(r#"{"provider":{"order":["a"]},"stop":null}"#)));
            for value in [json!({"temperature":0.7}), json!([]), json!(1)] {
                assert!(!validator.is_valid(&value));
            }
        }
    }
    #[test]
    fn cfg235_checked_in_schemas_match_authoritative_generation() {
        for (name, schema) in super::generate() {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("schemas")
                .join(name);
            let actual = std::fs::read_to_string(&path).expect("checked-in schema");
            assert!(
                actual == format!("{}\n", serde_json::to_string_pretty(&schema).unwrap()),
                "{} drifted; run cargo run --example generate_schemas",
                path.display()
            );
        }
    }
}

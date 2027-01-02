use serde_json::{Value, json};

pub(super) fn envelope(output: Option<&Value>) -> Value {
    let mut structured = output.cloned().unwrap_or_else(|| json!({}));
    let legacy = structured["$schema"]
        .as_str()
        .is_some_and(|uri| uri.contains("/draft-04/"));
    let id = if legacy { "id" } else { "$id" };
    if output.is_some()
        && let Some(object) = structured.as_object_mut()
    {
        object.entry(id).or_insert_with(|| json!("json-schema:///"));
    }
    let mut result = json!({
        (id):"json-schema:///rustx-mcp-result",
        "type":"object",
        "properties":{
            "content":{"type":"array","items":{"anyOf":[
                {"type":"object","properties":{"type":{"enum":["text"]},"text":{"type":"string"}},"required":["type","text"]},
                {"type":"object","properties":{"type":{"enum":["image","audio"]},"mimeType":{"type":"string"},"data":{"type":"string"}},"required":["type","mimeType","data"]},
                {"type":"object","properties":{"type":{"enum":["resource_link"]},"uri":{"type":"string"},"name":{"type":"string"},"mimeType":{"type":"string"},"description":{"type":"string"}},"required":["type","uri","name"]},
                {"type":"object","properties":{"type":{"enum":["resource"]},"resource":resource_contents()},"required":["type","resource"]},
                {"type":"object","properties":{"type":{"type":"string","not":{"enum":["text","image","audio","resource_link","resource"]}}},"required":["type"]}
            ]}},
            "isError":{"type":"boolean"},
            "structuredContent":structured,
            "_meta":{"type":"object"}
        },
        "required":["content"]
    });
    if let Some(dialect) = output.and_then(|s| s.get("$schema")) {
        result["$schema"] = dialect.clone();
    }
    result
}

pub(crate) fn structured_output(
    definition: &rustx_transcript::tools::types::ToolDefinition,
) -> Option<&Value> {
    definition.origin.source()?;
    let schema = definition
        .output_schema
        .as_deref()?
        .pointer("/properties/structuredContent")?;
    (!schema.as_object().is_some_and(serde_json::Map::is_empty)).then_some(schema)
}

pub(super) fn resource_contents() -> Value {
    let variant = |field: &str| {
        json!({"type":"object","properties":{
        "uri":{"type":"string"}, "mimeType":{"type":"string"}, (field):{"type":"string"}
    },"required":["uri",field]})
    };
    json!({"anyOf":[variant("text"),variant("blob")]})
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_tool_schema::schema::build_validator;

    #[test]
    fn embedded_resources_resolve_pointers_without_touching_literal_data() {
        for (dialect, defs) in [
            ("http://json-schema.org/draft-04/schema#", "definitions"),
            ("http://json-schema.org/draft-07/schema#", "definitions"),
            ("https://json-schema.org/draft/2020-12/schema", "$defs"),
        ] {
            let reference = format!("#/{defs}/a~1b~0c%20d");
            let schema = json!({
                "$schema":dialect,
                (defs):{"a/b~c d":{"type":"integer"}},
                "type":"object","required":["const"],
                "properties":{"const":{"$ref":reference},"child":{"$ref":"#"},"literal":{"enum":[{"$ref":"#"}]}},
                "default":{"$ref":"#/literal"},"examples":[{"$ref":"#"}]
            });
            let result = envelope(Some(&schema));
            let structured = &result["properties"]["structuredContent"];
            for key in ["properties", "default", "examples"] {
                assert_eq!(structured[key], schema[key]);
            }
            let validator = build_validator(&result).unwrap();
            for (i, value) in [
                json!({"const":1,"child":{"const":2}}),
                json!({"const":1,"child":{"const":"bad"}}),
            ]
            .iter()
            .enumerate()
            {
                assert_eq!(
                    validator.is_valid(&json!({"content":[],"structuredContent":value})),
                    i == 0,
                    "{dialect}"
                );
            }
        }
    }

    #[test]
    fn explicit_resources_keep_local_references_and_cannot_fetch_external_files() {
        let schema = json!({
            "$id":"https://example.test/remote",
            "$defs":{"value":{"type":"string"}},
            "properties":{"child":{"$id":"child","$defs":{"value":{"type":"boolean"}},"properties":{"ok":{"$ref":"#/$defs/value"}}}}
        });
        let validator = build_validator(&envelope(Some(&schema))).unwrap();
        for value in [json!(true), json!("wrong resource")] {
            assert_eq!(
                validator
                    .is_valid(&json!({"content":[],"structuredContent":{"child":{"ok":value}}})),
                value.is_boolean()
            );
        }
        assert!(
            build_validator(&envelope(Some(&json!({"$ref":"file:///missing-schema"})))).is_err()
        );
    }

    #[test]
    fn open_envelope_preserves_structured_values_and_mixed_blocks() {
        let validator = build_validator(&envelope(None)).unwrap();
        let mut value = json!({"content":[{"type":"text","text":"{}"},{"type":"audio","data":"AA==","mimeType":"audio/raw"},{"type":"image","data":"AA==","mimeType":"image/png"},{"type":"resource_link","uri":"x:y","name":"data"},{"type":"resource","resource":{"uri":"x:y","blob":"AA=="}},{"type":"future","payload":true}],"isError":true,"_meta":{"token":"redacted"},"future":123});
        assert!(validator.is_valid(&value));
        for structured in [
            Value::Null,
            json!(false),
            json!(23),
            json!([1]),
            json!({"ok":true}),
        ] {
            value["structuredContent"] = structured;
            assert!(validator.is_valid(&value));
        }
        value["content"][0]["text"] = json!({});
        assert!(!validator.is_valid(&value));
    }
}

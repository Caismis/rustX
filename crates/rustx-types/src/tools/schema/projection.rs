//! Only schemas evaluated against the call itself need to admit metadata.
//! A definition reached through a property or array item still describes the
//! original business value, even if another reference uses it at the root.

use std::collections::HashSet;

use referencing::Draft;
use serde_json::{Map, Value, json};

use super::{ELEVATION_REASON_FIELD as REASON, SchemaError, build_validator};

/// The registry resolves references during compilation. Catalog inspection
/// must also catch local collisions without retrieving any resources.
pub(super) fn check_declaration(schema: &Value) -> Result<(), SchemaError> {
    let mut pending = vec![(schema, schema, Draft::default())];
    let mut seen = HashSet::new();
    while let Some((node, base, inherited)) = pending.pop() {
        let draft = inherited.detect(node);
        let base = if draft.create_resource_ref(node).id().is_some() {
            node
        } else {
            base
        };
        if !seen.insert(std::ptr::from_ref(node)) {
            continue;
        }
        if let Some(pointer) = node
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|reference| reference.strip_prefix('#'))
            && let Some(target) = base.pointer(pointer)
        {
            pending.push((target, base, draft));
        }
        if legacy_reference(node, draft) {
            continue;
        }
        check_reserved(node)?;
        pending.extend(
            applicators(node, draft)
                .into_iter()
                .map(|child| (child, base, draft)),
        );
    }
    Ok(())
}

pub(super) fn legacy_reference(schema: &Value, draft: Draft) -> bool {
    matches!(draft, Draft::Draft4 | Draft::Draft6 | Draft::Draft7) && schema.get("$ref").is_some()
}

pub(super) fn applicators(schema: &Value, draft: Draft) -> Vec<&Value> {
    let mut children = Vec::new();
    for key in ["allOf", "anyOf", "oneOf"] {
        if let Some(branches) = schema.get(key).and_then(Value::as_array) {
            children.extend(branches);
        }
    }
    children.extend(schema.get("not"));
    if !matches!(draft, Draft::Draft4 | Draft::Draft6) && schema.get("if").is_some() {
        for key in ["if", "then", "else"] {
            children.extend(schema.get(key));
        }
    }
    for key in ["dependencies", "dependentSchemas"] {
        if key == "dependentSchemas" && !matches!(draft, Draft::Draft201909 | Draft::Draft202012) {
            continue;
        }
        if let Some(dependencies) = schema.get(key).and_then(Value::as_object) {
            children.extend(dependencies.values().filter(|value| value.is_object()));
        }
    }
    children
}

pub(super) fn check_reserved(schema: &Value) -> Result<(), SchemaError> {
    let collision = || {
        SchemaError::InvalidSchema(
            "elevation_reason is reserved for runtime permission requests at the tool input root"
                .into(),
        )
    };
    // A reference can point into an annotation, outside the positions
    // checked by the document metaschema. Never index malformed properties.
    if schema
        .get("properties")
        .is_some_and(|properties| !properties.is_object())
    {
        return Err(SchemaError::InvalidSchema(
            "properties must be an object".into(),
        ));
    }
    let names_reason = |value: &Value| value.get(REASON).is_some();
    let requires_reason = |value: &Value| {
        value
            .as_array()
            .is_some_and(|names| names.iter().any(|name| name == REASON))
    };
    if [
        "properties",
        "const",
        "dependencies",
        "dependentSchemas",
        "dependentRequired",
    ]
    .iter()
    .any(|key| schema.get(*key).is_some_and(names_reason))
        || schema.get("required").is_some_and(requires_reason)
        || schema
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|values| values.iter().any(names_reason))
        || ["dependencies", "dependentRequired"].iter().any(|key| {
            schema
                .get(*key)
                .and_then(Value::as_object)
                .is_some_and(|map| map.values().any(requires_reason))
        })
    {
        return Err(collision());
    }
    if let Some(patterns) = schema.get("patternProperties").and_then(Value::as_object) {
        for pattern in patterns.keys() {
            let validator = build_validator(&json!({"pattern":pattern}))
                .map_err(|error| SchemaError::InvalidSchema(error.to_string()))?;
            if validator.is_valid(&json!(REASON)) {
                return Err(collision());
            }
        }
    }
    Ok(())
}

/// Lift object constraints over one optional field. Apply this after resolving
/// schema children, so generated constraints never become business references.
pub(super) fn admit_metadata(schema: &mut Value, draft: Draft) {
    if schema.get("additionalProperties").is_some() || schema.get("unevaluatedProperties").is_some()
    {
        schema["properties"][REASON] = json!({});
    }
    let Some(object) = schema.as_object_mut() else {
        return;
    };
    if let Some(names) = object.get_mut("propertyNames") {
        *names = json!({"anyOf":[{"enum":[REASON]}, names.take()]});
    }
    if object.contains_key("minProperties") || object.contains_key("maxProperties") {
        let mut absent = json!({"not":{"required":[REASON]}});
        let mut present = json!({"required":[REASON]});
        for key in ["minProperties", "maxProperties"] {
            if let Some(count) = object.get(key)
                && let Some(number) = count.as_f64()
            {
                // Modern drafts also allow integer-valued JSON floats.
                present[key] = match count.as_u64() {
                    Some(n) => json!(n.saturating_add(1)),
                    None => json!(number + 1.0),
                };
                absent[key] = count.clone();
                object.remove(key);
            }
        }
        constrain(object, json!({"anyOf":[absent,present]}));
    }
    if draft != Draft::Draft4
        && let Some(value) = object.remove("const")
    {
        constrain(object, exact_objects([value]));
    }
    if let Some(Value::Array(values)) = object.remove("enum") {
        constrain(object, exact_objects(values));
    }
}

fn constrain(schema: &mut Map<String, Value>, constraint: Value) {
    if let Some(Value::Array(branches)) = schema.get_mut("allOf") {
        branches.push(constraint);
    } else {
        schema.insert("allOf".into(), json!([constraint]));
    }
}

fn exact_objects(values: impl IntoIterator<Item = Value>) -> Value {
    let mut choices = Vec::new();
    for value in values {
        let Value::Object(fields) = value else {
            continue;
        };
        let mut exact = json!({"properties":{(REASON):{}}, "additionalProperties":false});
        if !fields.is_empty() {
            exact["required"] = json!(fields.keys().collect::<Vec<_>>());
        }
        for (key, value) in fields {
            exact["properties"][key] = json!({"enum":[value]});
        }
        choices.push(exact);
    }
    if choices.is_empty() {
        return json!({"not":{}});
    }
    // A literal equality check must not mark fields as evaluated for a
    // surrounding unevaluatedProperties constraint.
    json!({"not":{"not":{"anyOf":choices}}})
}

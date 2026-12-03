//! Bounded, best-effort invocation examples for model-facing diagnostics.

use jsonschema::{ValidationError, Validator, error::ValidationErrorKind};
use serde_json::{Map, Value, json};

use super::{ARGUMENTS_FIELD, ELEVATION_REASON_FIELD, RUNTIME_PROPERTY_PREFIX, SchemaError};

const MAX_DETAILS: usize = 8;
const MAX_DIAGNOSTIC_BYTES: usize = 1536;
const MAX_EXAMPLE_BYTES: usize = 2048;
const MAX_EXAMPLE_DEPTH: usize = 6;
const MAX_STRING_BYTES: usize = 200;

pub(super) fn envelope_error(
    schema: &Value,
    object: Option<&Map<String, Value>>,
    supports_elevation: bool,
    reason: Option<&str>,
) -> Option<SchemaError> {
    if object.is_some_and(|object| {
        object
            .keys()
            .any(|name| name.starts_with(RUNTIME_PROPERTY_PREFIX))
    }) {
        return Some(SchemaError::InvalidArguments(
            "$ contains a reserved __rustx_* runtime envelope property. Remove all reserved envelope fields."
                .into(),
        ));
    }
    let accepted = if supports_elevation {
        &[ARGUMENTS_FIELD, ELEVATION_REASON_FIELD][..]
    } else {
        &[ARGUMENTS_FIELD][..]
    };
    let arguments = object.and_then(|object| object.get(ARGUMENTS_FIELD));
    let properties = schema.get("properties");
    let business_field = |name: &str| {
        !name.starts_with(RUNTIME_PROPERTY_PREFIX)
            && !accepted.contains(&name)
            && properties.is_some_and(|properties| properties.get(name).is_some())
    };
    let mut details = Vec::new();
    if object.is_none() {
        details.push("The tool call must be an invocation envelope object.".to_owned());
    } else if !arguments.is_some_and(Value::is_object) {
        details.push("The required arguments must be an object.".to_owned());
    }
    let mut has_unknown = false;
    for (name, _) in object
        .into_iter()
        .flatten()
        .filter(|(name, _)| !accepted.contains(&name.as_str()))
    {
        if details.len() == MAX_DETAILS {
            details.push("More violations omitted.".into());
            break;
        }
        let label = snippet(name, 80);
        if business_field(name) {
            if arguments.is_none() {
                details.push(format!("Wrap {label:?} inside the \"arguments\" object."));
            } else {
                details.push(format!("Move {label:?} inside \"arguments\"."));
            }
        } else {
            details.push(format!("Remove unknown outer field {label:?}."));
            has_unknown = true;
        }
    }
    if details.is_empty() {
        return None;
    }
    if has_unknown {
        details.push(format!(
            "Accepted outer fields: {}.",
            quoted_fields(accepted.iter().copied())
        ));
    }
    let mut example = Example::new(schema, arguments.unwrap_or(&Value::Null));
    for (name, _) in properties.and_then(Value::as_object).into_iter().flatten() {
        if example.remaining == 0 {
            break;
        }
        if business_field(name)
            && arguments.and_then(|args| args.get(name)).is_none()
            && let Some(value) = object.and_then(|object| object.get(name))
        {
            example.insert(name, value);
        }
    }
    example.fill_required(schema);
    Some(SchemaError::InvalidArguments(
        example.render(&details.join(" "), reason),
    ))
}

pub(super) fn validate(
    validator: &Validator,
    schema: &Value,
    arguments: &Value,
    reason: Option<&str>,
) -> Result<(), SchemaError> {
    let mut errors = validator.iter_errors(arguments).peekable();
    if errors.peek().is_none() {
        return Ok(());
    }
    let mut example = Example::new(schema, arguments);
    let mut details = Vec::new();
    for error in errors.by_ref().take(MAX_DETAILS) {
        details.push(repair(&error, schema, &mut example));
    }
    if errors.next().is_some() {
        details.push("More violations omitted.".into());
    }
    example.fill_required(schema);
    Err(SchemaError::InvalidArguments(
        example.render(&details.join(" "), reason),
    ))
}

fn repair(error: &ValidationError<'_>, schema: &Value, example: &mut Example) -> String {
    let path = error.instance_path().as_str();
    let location = if path.is_empty() {
        "inside \"arguments\"".to_owned()
    } else {
        format!("at {:?} inside \"arguments\"", snippet(path, 100))
    };
    let (parent, _) = error
        .schema_path()
        .as_str()
        .rsplit_once('/')
        .unwrap_or_default();
    let field_schema = schema.pointer(parent);
    let instance = example.arguments.pointer_mut(path);
    match error.kind() {
        ValidationErrorKind::AdditionalProperties { unexpected } => {
            if let Some(object) = instance.and_then(Value::as_object_mut) {
                for name in unexpected {
                    object.remove(name);
                }
            }
            let unknown = quoted_fields(unexpected.iter().map(String::as_str));
            let noun = if unexpected.len() == 1 {
                "field"
            } else {
                "fields"
            };
            let mut detail = format!("Remove unknown {noun} {unknown} {location}.");
            for (key, label) in [
                ("properties", "Allowed argument fields"),
                ("patternProperties", "Allowed field name patterns"),
            ] {
                if let Some(fields) = field_schema
                    .and_then(|schema| schema.get(key))
                    .and_then(Value::as_object)
                    .filter(|fields| !fields.is_empty())
                {
                    use std::fmt::Write as _;
                    let _ = write!(
                        detail,
                        " {label}: {}.",
                        quoted_fields(fields.keys().map(String::as_str))
                    );
                }
            }
            detail
        }
        ValidationErrorKind::Required { property } => {
            if let Some(name) = property.as_str() {
                let field = field_schema
                    .and_then(|schema| schema.get("properties"))
                    .and_then(|fields| fields.get(name));
                if let Some(object) = instance.and_then(Value::as_object_mut) {
                    insert_sample(object, name, &placeholder(field), &mut example.remaining);
                }
            }
            let name = snippet(property.as_str().unwrap_or(""), 80);
            format!("{name:?} is a required property {location}.")
        }
        kind => {
            if let (Some(value), Some(field)) = (instance, field_schema)
                && !path.is_empty()
                && let Some(replacement) =
                    sample(&placeholder(Some(field)), &mut example.remaining, 0)
            {
                *value = replacement;
            }
            match kind {
                ValidationErrorKind::Type { .. }
                | ValidationErrorKind::MinLength { .. }
                | ValidationErrorKind::MaxLength { .. }
                | ValidationErrorKind::Minimum { .. }
                | ValidationErrorKind::Maximum { .. } => {
                    format!("{} {location}.", error.masked_with("Value"))
                }
                _ => format!(
                    "Value violates the {:?} constraint {location}.",
                    snippet(kind.keyword(), 80)
                ),
            }
        }
    }
}

pub(super) struct Example {
    arguments: Value,
    remaining: usize,
}

impl Example {
    pub(super) fn new(schema: &Value, value: &Value) -> Self {
        let mut example = Self {
            arguments: json!({}),
            remaining: MAX_EXAMPLE_BYTES,
        };
        if let Some(object) = value.as_object() {
            for name in required_fields(schema) {
                if let Some(value) = object.get(name) {
                    example.insert(name, value);
                }
            }
            let properties = schema.get("properties").and_then(Value::as_object);
            let closed = schema.get("additionalProperties") == Some(&Value::Bool(false))
                && schema.get("patternProperties").is_none();
            for (name, value) in object {
                if example.remaining == 0 {
                    break;
                }
                if !closed || properties.is_some_and(|properties| properties.contains_key(name)) {
                    example.insert(name, value);
                }
            }
        }
        example
    }

    fn insert(&mut self, name: &str, value: &Value) {
        insert_sample(
            self.arguments.as_object_mut().expect("object example"),
            name,
            value,
            &mut self.remaining,
        );
    }

    pub(super) fn fill_required(&mut self, schema: &Value) {
        for name in required_fields(schema) {
            if self.remaining == 0 {
                break;
            }
            if self.arguments.get(name).is_none() {
                let field = schema.get("properties").and_then(|fields| fields.get(name));
                self.insert(name, &placeholder(field));
            }
        }
    }

    pub(super) fn render(self, detail: &str, reason: Option<&str>) -> String {
        let mut envelope = Map::from_iter([(ARGUMENTS_FIELD.to_owned(), self.arguments)]);
        if let Some(reason) = reason {
            envelope.insert(ELEVATION_REASON_FIELD.to_owned(), json!(reason));
        }
        let detail = snippet(detail, MAX_DIAGNOSTIC_BYTES);
        format!("{detail} Example: {}", Value::Object(envelope))
    }
}

fn required_fields(schema: &Value) -> impl Iterator<Item = &str> {
    schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn placeholder(schema: Option<&Value>) -> Value {
    let Some(schema) = schema else {
        return json!("example");
    };
    if let Some(value) = schema
        .get("const")
        .or_else(|| schema.get("default"))
        .or_else(|| schema.get("enum").and_then(|values| values.get(0)))
        && !value.is_array()
        && !value.is_object()
    {
        return value
            .as_str()
            .map_or_else(|| value.clone(), |s| json!(snippet(s, MAX_STRING_BYTES)));
    }
    let kind = schema.get("type").and_then(|kind| {
        kind.as_str()
            .or_else(|| kind.get(0).and_then(Value::as_str))
    });
    match kind {
        Some("boolean") => json!(false),
        Some("number" | "integer") => schema
            .get("minimum")
            .or_else(|| schema.get("maximum"))
            .filter(|value| value.is_number())
            .cloned()
            .unwrap_or_else(|| json!(1)),
        Some("array") => json!([]),
        Some("object") => json!({}),
        Some("null") => Value::Null,
        _ => json!("example"),
    }
}

fn insert_sample(
    object: &mut Map<String, Value>,
    name: &str,
    value: &Value,
    remaining: &mut usize,
) {
    if name.len() > MAX_STRING_BYTES || object.contains_key(name) {
        return;
    }
    if spend(remaining, json!(name).to_string().len() + 2)
        && let Some(value) = sample(value, remaining, 0)
    {
        object.insert(name.to_owned(), value);
    }
}

fn sample(value: &Value, remaining: &mut usize, depth: usize) -> Option<Value> {
    if depth >= MAX_EXAMPLE_DEPTH || !spend(remaining, 6) {
        return None;
    }
    match value {
        Value::String(text) => {
            let text = snippet(text, MAX_STRING_BYTES);
            spend(remaining, json!(&text).to_string().len()).then_some(Value::String(text))
        }
        Value::Number(number) => spend(remaining, number.to_string().len()).then(|| value.clone()),
        Value::Array(items) => Some(Value::Array(
            items
                .iter()
                .map_while(|item| sample(item, remaining, depth + 1))
                .collect(),
        )),
        Value::Object(fields) => {
            let mut sample_fields = Map::new();
            for (name, item) in fields {
                if *remaining == 0 {
                    break;
                }
                if name.len() <= MAX_STRING_BYTES
                    && spend(remaining, json!(name).to_string().len() + 2)
                    && let Some(value) = sample(item, remaining, depth + 1)
                {
                    sample_fields.insert(name.clone(), value);
                }
            }
            Some(Value::Object(sample_fields))
        }
        _ => Some(value.clone()),
    }
}

fn spend(remaining: &mut usize, bytes: usize) -> bool {
    let available = *remaining >= bytes;
    *remaining = remaining.saturating_sub(bytes);
    available
}

fn snippet(value: &str, max: usize) -> String {
    if value.len() <= max {
        value.into()
    } else {
        format!("{}...", &value[..value.floor_char_boundary(max)])
    }
}

fn quoted_fields<'a>(mut fields: impl Iterator<Item = &'a str>) -> String {
    let mut names = fields
        .by_ref()
        .take(4)
        .map(|field| format!("{:?}", snippet(field, 60)))
        .collect::<Vec<_>>();
    if fields.next().is_some() {
        names.push("...".into());
    }
    names.join(", ")
}

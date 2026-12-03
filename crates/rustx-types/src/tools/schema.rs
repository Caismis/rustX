//! Provider-neutral tool calls use a strict runtime envelope. The business
//! schema lives in its own resource graph and is never decorated with runtime
//! properties. Executors receive only `arguments`; authorization receives the
//! separately decoded metadata.

mod envelope;

use std::sync::Arc;

use crate::tools::types::{
    ModelToolDefinition, ToolDefinition, ToolExecutionPolicy, ToolInvocationMode, ToolOrigin,
};
use jsonschema::Validator;
use serde_json::{Map, Value, json};

/// The runtime-reserved top-level property namespace of tool schemas.
pub const RUNTIME_PROPERTY_PREFIX: &str = "__rustx_";

/// Optional runtime-owned elevation reason on tools that support escalation
/// (Issue #544). Stripped before business-argument validation and never
/// forwarded to executors.
pub const ELEVATION_REASON_FIELD: &str = "elevation_reason";

/// Maximum UTF-8 byte length of a nonblank [`ELEVATION_REASON_FIELD`] value.
pub const ELEVATION_REASON_MAX_UTF8_BYTES: usize = 512;

/// Model-facing description of [`ELEVATION_REASON_FIELD`].
pub const ELEVATION_REASON_DESCRIPTION: &str = "Optional reason requesting human escalation for \
     this exact tool call under Plan or Automatic permission modes. Omit or leave null when no \
     escalation is requested. At most 512 UTF-8 bytes when present. This is a reason only — never \
     approval evidence — and it never reaches the tool's business executor.";

/// Business arguments within the model-facing invocation envelope.
pub const ARGUMENTS_FIELD: &str = "arguments";

/// A schema compilation or invocation contract failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaError {
    /// Malformed JSON Schema or an unresolved resource.
    InvalidSchema(String),
    /// Business tool inputs must be object schemas.
    NotRootObjectSchema(String),
    /// A reserved outer runtime property was supplied.
    ReservedInvocationProperty(String),
    /// Elevation reason has invalid type or exceeds its byte budget.
    InvalidElevationReason(String),
    /// The invocation or business arguments violate their contract.
    InvalidArguments(Vec<String>),
}

impl core::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidSchema(message) => write!(f, "invalid JSON Schema: {message}"),
            Self::NotRootObjectSchema(message) => write!(f, "{message}"),
            Self::ReservedInvocationProperty(_) => write!(
                f,
                "$ contains a reserved __rustx_* runtime envelope property. Remove all reserved envelope fields."
            ),
            Self::InvalidElevationReason(value) => write!(
                f,
                "elevation_reason must be a string of at most {ELEVATION_REASON_MAX_UTF8_BYTES} UTF-8 bytes or null, got {value}"
            ),
            Self::InvalidArguments(errors) => write!(
                f,
                "tool arguments violate the canonical schema: {}",
                errors.join("; ")
            ),
        }
    }
}
impl std::error::Error for SchemaError {}

/// Whether a property belongs to the reserved outer runtime namespace.
#[must_use]
pub fn is_reserved_property(name: &str) -> bool {
    name.starts_with(RUNTIME_PROPERTY_PREFIX)
}

fn validate_root_shape(schema: &Value) -> Result<(), SchemaError> {
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        return Err(SchemaError::NotRootObjectSchema(
            "the canonical tool input schema must declare \"type\": \"object\"".into(),
        ));
    }
    Ok(())
}

/// Builds a validator using only resource bytes already supplied by its native
/// owner. A schema URI identifies a resource; it never authorizes file or
/// network access. Bundled resources and the engine's built-in metaschemas
/// remain available, while missing resources fail before any host I/O.
pub fn build_validator(
    schema: &Value,
) -> Result<Validator, Box<jsonschema::ValidationError<'static>>> {
    jsonschema::options()
        .with_retriever(referencing::DefaultRetriever)
        .build(schema)
        .map_err(Box::new)
}

/// Validates the authored business schema without introducing runtime names.
///
/// # Errors
/// Returns an error for an invalid schema or a non-object business root.
pub fn validate_canonical_schema(schema: &Value) -> Result<(), SchemaError> {
    validate_root_shape(schema)?;
    envelope::validate_declaration(schema)
}

/// Compiles an owner-supplied, self-contained definition and its frozen
/// canonical validator. Compilation, observation and calls do no schema I/O.
pub fn compile_tool_contract(
    definition: &ToolDefinition,
    supports_elevation: bool,
) -> Result<(ModelToolDefinition, Validator), SchemaError> {
    validate_root_shape(&definition.input_schema)?;
    let business = envelope::compile_business_resources(&definition.input_schema)?;
    let mut properties = json!({"arguments": business.schema});
    let mut description = format!(
        "{}\n\nPass business tool inputs inside the required arguments object.",
        definition.description
    );
    if supports_elevation {
        properties[ELEVATION_REASON_FIELD] = json!({"type": ["string", "null"], "maxLength": ELEVATION_REASON_MAX_UTF8_BYTES, "description": ELEVATION_REASON_DESCRIPTION});
        description.push_str(" Runtime permission metadata belongs outside arguments.");
    }
    // The envelope has its own identity; it must not shadow an authored resource.
    let mut uri = "urn:rustx:invocation".to_owned();
    while business.resources.get(&uri).is_some() {
        uri.push('_');
    }
    let mut input_schema = json!({
        "$schema":business.dialect, "$id":uri,
        "type":"object",
        "properties":properties, "required":[ARGUMENTS_FIELD], "additionalProperties":false
    });
    if business
        .resources
        .as_object()
        .is_some_and(|resources| !resources.is_empty())
    {
        input_schema["$defs"] = business.resources;
    }
    build_validator(&input_schema)
        .map_err(|error| SchemaError::InvalidSchema(error.to_string()))?;
    Ok((
        ModelToolDefinition {
            id: definition.id.clone(),
            name: definition.name.clone(),
            description,
            input_schema: Arc::new(input_schema),
        },
        business.validator,
    ))
}

/// Compiles the provider-neutral invocation envelope without changing the
/// authored business contract.
///
/// # Errors
/// Returns a schema compilation error before registration can commit.
pub fn compile_model_definition(
    definition: &ToolDefinition,
    supports_elevation: bool,
) -> Result<ModelToolDefinition, SchemaError> {
    compile_tool_contract(definition, supports_elevation).map(|(model, _)| model)
}

/// Decodes the strict invocation envelope. Flat calls are not accepted.
///
/// # Errors
/// Returns the first metadata or envelope violation.
pub fn resolve_invocation_metadata(
    definition: &ToolDefinition,
    call: &Value,
    supports_elevation: bool,
) -> Result<(ToolInvocationMode, Option<String>, Value), SchemaError> {
    let policy = definition.execution_policy;
    let object = call.as_object().ok_or_else(|| {
        SchemaError::InvalidArguments(vec![
            "tool call must be an invocation envelope object".into(),
        ])
    })?;
    if let Some(name) = object.keys().find(|name| is_reserved_property(name)) {
        return Err(SchemaError::ReservedInvocationProperty(name.clone()));
    }
    if let Some(error) = invocation_shape_error(definition, object, supports_elevation) {
        return Err(error);
    }
    let arguments = object
        .get(ARGUMENTS_FIELD)
        .filter(|value| value.is_object())
        .ok_or_else(|| {
            SchemaError::InvalidArguments(vec!["required arguments must be an object".into()])
        })?;
    let mode = match policy {
        ToolExecutionPolicy::ForegroundOnly => ToolInvocationMode::Foreground,
        ToolExecutionPolicy::BackgroundOnly => ToolInvocationMode::Background,
    };
    let reason = match object.get(ELEVATION_REASON_FIELD) {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.len() > ELEVATION_REASON_MAX_UTF8_BYTES {
                return Err(SchemaError::InvalidElevationReason(format!(
                    "UTF-8 byte length {}",
                    trimmed.len()
                )));
            } else {
                Some(trimmed.to_owned())
            }
        }
        Some(other) => return Err(SchemaError::InvalidElevationReason(other.to_string())),
    };
    Ok((mode, reason, arguments.clone()))
}

fn invocation_shape_error(
    definition: &ToolDefinition,
    object: &Map<String, Value>,
    supports_elevation: bool,
) -> Option<SchemaError> {
    // Recognize the retired selector only to explain the Bash schema error.
    const RETIRED_BASH_FIELD: &str = "execution_mode";
    let bash = definition.id.as_str() == "tool-bash" && definition.origin == ToolOrigin::Builtin;
    let arguments = object.get(ARGUMENTS_FIELD).and_then(Value::as_object);
    let retired_mode = if bash {
        object
            .get(RETIRED_BASH_FIELD)
            .or_else(|| arguments.and_then(|arguments| arguments.get(RETIRED_BASH_FIELD)))
    } else {
        None
    };
    let outer_fields: Vec<_> = object
        .iter()
        .filter(|(name, _)| {
            name.as_str() != ARGUMENTS_FIELD
                && !(supports_elevation && name.as_str() == ELEVATION_REASON_FIELD)
                && !(bash && name.as_str() == RETIRED_BASH_FIELD)
        })
        .collect();
    if outer_fields.is_empty() && retired_mode.is_none() {
        return None;
    }

    let mut details = Vec::new();
    let flat = !object.contains_key(ARGUMENTS_FIELD);
    let mut example = arguments.cloned().unwrap_or_default();
    for (name, value) in outer_fields {
        if name == ELEVATION_REASON_FIELD {
            details.push(format!(
                "Remove {name:?}. This tool does not support elevation."
            ));
        } else if flat || definition.input_schema["properties"].get(name).is_some() {
            if flat {
                details.push(format!("Wrap {name:?} inside the \"arguments\" object."));
            } else {
                details.push(format!("Move {name:?} inside \"arguments\"."));
            }
            example.entry(name).or_insert_with(|| value.clone());
        } else {
            details.push(format!(
                "Unknown outer field {name:?}. Move it inside \"arguments\" if it is a tool input, or remove it."
            ));
        }
    }
    if let Some(mode) = retired_mode {
        details.push(format!(
            "Remove {RETIRED_BASH_FIELD:?}. For Bash, use \"arguments.run_in_background\": true for background, or omit it for foreground."
        ));
        example.remove(RETIRED_BASH_FIELD);
        example
            .entry("run_in_background")
            .or_insert_with(|| Value::Bool(mode.as_str() == Some("background")));
    }
    if bash {
        // A short example should not repeat the caller's shell command.
        example.insert("command".into(), json!("pwd"));
    }
    Some(SchemaError::InvalidArguments(vec![format!(
        "{} Example: {}",
        details.join(" "),
        json!({"arguments": example}),
    )]))
}

/// Validates business arguments against an authored schema.
/// Registry calls use their captured validator directly.
///
/// # Errors
/// Returns invalid-schema or business-validation errors.
pub fn validate_business_arguments(schema: &Value, arguments: &Value) -> Result<(), SchemaError> {
    let validator =
        build_validator(schema).map_err(|error| SchemaError::InvalidSchema(error.to_string()))?;
    validate_with(&validator, arguments)
}

pub fn validate_with(validator: &Validator, arguments: &Value) -> Result<(), SchemaError> {
    let errors: Vec<_> = validator
        .iter_errors(arguments)
        .map(|error| error.to_string())
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(SchemaError::InvalidArguments(errors))
    }
}

#[cfg(test)]
mod tests;

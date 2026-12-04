//! Provider-neutral tool calls use a strict runtime envelope. The business
//! schema lives in its own resource graph and is never decorated with runtime
//! properties. Executors receive only `arguments`; authorization receives the
//! separately decoded metadata.

mod corrections;
mod envelope;

use std::sync::Arc;

use crate::tools::types::{
    ModelToolDefinition, ToolDefinition, ToolExecutionPolicy, ToolInvocationMode,
};
use jsonschema::Validator;
use serde_json::{Value, json};

/// The runtime-reserved top-level property namespace of tool schemas.
const RUNTIME_PROPERTY_PREFIX: &str = "__rustx_";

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
    /// Elevation reason has invalid type or exceeds its byte budget.
    InvalidElevationReason(String),
    /// The invocation or business arguments violate their contract.
    InvalidArguments(String),
}

impl core::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidSchema(message) => write!(f, "invalid JSON Schema: {message}"),
            Self::NotRootObjectSchema(message) => write!(f, "{message}"),
            Self::InvalidElevationReason(message) => f.write_str(message),
            Self::InvalidArguments(message) => {
                write!(f, "tool arguments violate the canonical schema: {message}")
            }
        }
    }
}
impl std::error::Error for SchemaError {}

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
    let object = call.as_object();
    let reason = object
        .filter(|_| supports_elevation)
        .and_then(|object| object.get(ELEVATION_REASON_FIELD));
    let reason = match reason {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.len() > ELEVATION_REASON_MAX_UTF8_BYTES {
                Err(format!("UTF-8 byte length {}", trimmed.len()))
            } else {
                Ok((!trimmed.is_empty()).then_some(trimmed))
            }
        }
        Some(value) => Err(format!("JSON type {}", value_type(value))),
    };
    if let Some(error) = corrections::envelope_error(
        &definition.input_schema,
        object,
        supports_elevation,
        reason.as_ref().ok().copied().flatten(),
    ) {
        return Err(error);
    }
    let arguments = &call[ARGUMENTS_FIELD];
    let reason = reason.map_err(|actual| {
        let schema = &definition.input_schema;
        let mut example = corrections::Example::new(schema, arguments);
        example.fill_required(schema);
        SchemaError::InvalidElevationReason(
            example.render(
                &format!("elevation_reason must be a string of at most {ELEVATION_REASON_MAX_UTF8_BYTES} UTF-8 bytes or null, got {actual}."),
                None,
            ),
        )
    })?;
    let mode = match definition.execution_policy {
        ToolExecutionPolicy::ForegroundOnly => ToolInvocationMode::Foreground,
        ToolExecutionPolicy::BackgroundOnly => ToolInvocationMode::Background,
    };
    Ok((mode, reason.map(str::to_owned), arguments.clone()))
}

fn value_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Validates business arguments against an authored schema.
/// Registry calls use their captured validator directly.
///
/// # Errors
/// Returns invalid-schema or business-validation errors.
pub fn validate_business_arguments(schema: &Value, arguments: &Value) -> Result<(), SchemaError> {
    let validator =
        build_validator(schema).map_err(|error| SchemaError::InvalidSchema(error.to_string()))?;
    validate_with(&validator, schema, arguments, None)
}

pub fn validate_with(
    validator: &Validator,
    schema: &Value,
    arguments: &Value,
    elevation_reason: Option<&str>,
) -> Result<(), SchemaError> {
    corrections::validate(validator, schema, arguments, elevation_reason)
}

#[cfg(test)]
mod tests;

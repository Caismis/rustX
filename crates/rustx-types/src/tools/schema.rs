//! Tool calls carry optional permission metadata beside the business fields.
//! Only the model projection sees this addition. Validation and execution use
//! the original schema and the arguments left after metadata extraction.

mod corrections;
mod envelope;
mod projection;

use std::sync::Arc;

use crate::tools::types::{
    ModelToolDefinition, ToolDefinition, ToolExecutionPolicy, ToolInvocationMode,
};
use jsonschema::Validator;
use serde_json::Value;

/// Reserved only at the root of a tool call. Nested names belong to the tool.
pub const ELEVATION_REASON_FIELD: &str = "elevation_reason";

/// Model-facing description of [`ELEVATION_REASON_FIELD`].
pub const ELEVATION_REASON_DESCRIPTION: &str = "Optional reason requesting human approval for \
    this exact call under Plan or Automatic permission modes. A reason does not grant approval.";

/// A schema compilation or invocation contract failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaError {
    /// Malformed JSON Schema or an unresolved resource.
    InvalidSchema(String),
    /// Business tool inputs must be object schemas.
    NotRootObjectSchema(String),
    /// The tool does not support elevation or the reason has an invalid type.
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
    envelope::validate_declaration(schema)?;
    projection::check_declaration(schema)
}

/// Compiles the original business schema for registration and dispatch.
///
/// # Errors
/// Returns an error for invalid schemas, non-object roots, or unresolved references.
pub fn compile_business_validator(schema: &Value) -> Result<Validator, SchemaError> {
    validate_root_shape(schema)?;
    projection::check_declaration(schema)?;
    build_validator(schema).map_err(|error| SchemaError::InvalidSchema(error.to_string()))
}

/// Projects the flat call schema without changing the authored business contract.
///
/// # Errors
/// Returns a schema compilation error before registration can commit.
pub fn compile_model_definition(
    definition: &ToolDefinition,
    supports_elevation: bool,
) -> Result<ModelToolDefinition, SchemaError> {
    validate_root_shape(&definition.input_schema)?;
    let input_schema =
        envelope::compile_model_schema(&definition.input_schema, supports_elevation)?;
    build_validator(&input_schema)
        .map_err(|error| SchemaError::InvalidSchema(error.to_string()))?;
    Ok(ModelToolDefinition {
        id: definition.id.clone(),
        name: definition.name.clone(),
        description: definition.description.clone(),
        input_schema: Arc::new(input_schema),
    })
}

/// Extracts only the root permission metadata. The registry normalizes the
/// remaining business object and validates it with its captured validator.
///
/// # Errors
/// Rejects non-object calls, unsupported metadata and invalid reason types.
pub fn resolve_invocation_metadata(
    definition: &ToolDefinition,
    call: &Value,
    supports_elevation: bool,
) -> Result<(ToolInvocationMode, Option<String>, Value), SchemaError> {
    let Some(object) = call.as_object() else {
        return Err(SchemaError::InvalidArguments(
            "Tool inputs must be a JSON object.".into(),
        ));
    };
    let reason = match object.get(ELEVATION_REASON_FIELD) {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        Some(value) => {
            let schema = &definition.input_schema;
            let mut example = corrections::Example::new(schema, call);
            example.fill_required(schema);
            return Err(SchemaError::InvalidElevationReason(example.render(
                &format!(
                    "elevation_reason must be a string or null, got {}.",
                    value_type(value)
                ),
                None,
            )));
        }
    };
    if !supports_elevation && reason.is_some() {
        return Err(SchemaError::InvalidElevationReason(
            "This tool does not support elevation. Omit elevation_reason.".into(),
        ));
    }
    let arguments = object
        .iter()
        .filter(|(name, _)| name.as_str() != ELEVATION_REASON_FIELD)
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let mode = match definition.execution_policy {
        ToolExecutionPolicy::ForegroundOnly => ToolInvocationMode::Foreground,
        ToolExecutionPolicy::BackgroundOnly => ToolInvocationMode::Background,
    };
    Ok((mode, reason.map(str::to_owned), Value::Object(arguments)))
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
    let validator = compile_business_validator(schema)?;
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

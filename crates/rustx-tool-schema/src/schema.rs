mod corrections;
mod projection;

use std::sync::Arc;

use jsonschema::Validator;
use rustx_transcript::tools::types::{ModelToolDefinition, ToolDefinition};
use serde_json::Value;

/// A schema compilation or invocation contract failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaError {
    /// Malformed JSON Schema or an unresolved resource.
    InvalidSchema(String),
    /// Business tool inputs must be object schemas.
    NotRootObjectSchema(String),
    /// The invocation or business arguments violate their contract.
    InvalidArguments(String),
}

impl core::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidSchema(message) => write!(f, "invalid JSON Schema: {message}"),
            Self::NotRootObjectSchema(message) => write!(f, "{message}"),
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
    projection::validate_declaration(schema)
}

/// Compiles the original business schema for registration and dispatch.
///
/// # Errors
/// Returns an error for invalid schemas, non-object roots, or unresolved references.
pub fn compile_business_validator(schema: &Value) -> Result<Validator, SchemaError> {
    validate_root_shape(schema)?;
    build_validator(schema).map_err(|error| SchemaError::InvalidSchema(error.to_string()))
}

/// Projects the flat call schema without changing the authored business contract.
///
/// # Errors
/// Returns a schema compilation error before registration can commit.
pub fn compile_model_definition(
    definition: &ToolDefinition,
) -> Result<ModelToolDefinition, SchemaError> {
    validate_root_shape(&definition.input_schema)?;
    let input_schema = projection::compile_model_schema(&definition.input_schema)?;
    build_validator(&input_schema)
        .map_err(|error| SchemaError::InvalidSchema(error.to_string()))?;
    Ok(ModelToolDefinition {
        id: definition.id.clone(),
        name: definition.name.clone(),
        description: definition.description.clone(),
        input_schema: Arc::new(input_schema),
    })
}

/// Validates business arguments against an authored schema.
/// Registry calls use their captured validator directly.
///
/// # Errors
/// Returns invalid-schema or business-validation errors.
pub fn validate_business_arguments(schema: &Value, arguments: &Value) -> Result<(), SchemaError> {
    let validator = compile_business_validator(schema)?;
    validate_with(&validator, schema, arguments)
}

pub fn validate_with(
    validator: &Validator,
    schema: &Value,
    arguments: &Value,
) -> Result<(), SchemaError> {
    corrections::validate(validator, schema, arguments)
}

#[cfg(test)]
mod tests;

//! Peer diagnostics are sanitized before native framing and byte bounds.
use crate::credentials::SourceCredentials;
use rmcp::model::ErrorData;
use rmcp::service::ServiceError;

pub(super) fn bearer_token(value: &str) -> Option<&str> {
    let mut parts = value.split_ascii_whitespace();
    if !parts.next()?.eq_ignore_ascii_case("Bearer") {
        return None;
    }
    parts.next()
}

pub(super) fn peer_json_matches(
    value: &serde_json::Value,
    matches_text: &impl Fn(&str) -> bool,
    matches_scalar: &impl Fn(&str) -> bool,
) -> bool {
    match value {
        serde_json::Value::String(text) => matches_text(text),
        serde_json::Value::Object(entries) => entries.iter().any(|(key, value)| {
            matches_text(key) || peer_json_matches(value, matches_text, matches_scalar)
        }),
        serde_json::Value::Array(entries) => entries
            .iter()
            .any(|value| peer_json_matches(value, matches_text, matches_scalar)),
        serde_json::Value::Number(number) => matches_scalar(&number.to_string()),
        serde_json::Value::Bool(value) => matches_scalar(if *value { "true" } else { "false" }),
        serde_json::Value::Null => matches_scalar("null"),
    }
}

// JSON Schema's `type` vocabulary is a closed set. Only a valid type or
// nonempty, unique union is grammar; malformed values remain peer data.
fn valid_schema_type(value: &serde_json::Value) -> bool {
    fn token(value: &serde_json::Value) -> bool {
        value.as_str().is_some_and(|value| {
            matches!(
                value,
                "null" | "boolean" | "object" | "array" | "number" | "string" | "integer"
            )
        })
    }
    match value {
        serde_json::Value::String(_) => token(value),
        serde_json::Value::Array(values) => {
            !values.is_empty()
                && values
                    .iter()
                    .enumerate()
                    .all(|(index, value)| token(value) && !values[..index].contains(value))
        }
        _ => false,
    }
}

// Only traverse schema-bearing keywords as schemas. Values of `const`,
// `enum`, annotations and extensions are peer data, even when they happen to
// contain objects with names such as `maxItems`.
fn schema_matches(
    schema: &serde_json::Value,
    matches_text: &impl Fn(&str) -> bool,
    matches_scalar: &impl Fn(&str) -> bool,
) -> bool {
    use serde_json::Value;
    let Value::Object(entries) = schema else {
        return if schema.is_boolean() {
            false // JSON Schema permits a boolean schema.
        } else {
            peer_json_matches(schema, matches_text, matches_scalar)
        };
    };
    entries.iter().any(|(key, value)| {
        if matches_text(key) {
            return true;
        }
        match key.as_str() {
            "type" if valid_schema_type(value) => false,
            "multipleOf" | "maximum" | "minimum" | "exclusiveMaximum" | "exclusiveMinimum"
                if value.is_number() =>
            {
                false
            }
            "maxLength" | "minLength" | "maxItems" | "minItems" | "maxContains" | "minContains"
            | "maxProperties" | "minProperties"
                if value.as_u64().is_some() =>
            {
                false
            }
            "uniqueItems" | "readOnly" | "writeOnly" | "deprecated" | "$recursiveAnchor"
            | "exclusiveMaximum" | "exclusiveMinimum"
                if value.is_boolean() =>
            {
                false
            }
            "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" => {
                if let Value::Object(schemas) = value {
                    schemas.iter().any(|(name, child)| {
                        matches_text(name) || schema_matches(child, matches_text, matches_scalar)
                    })
                } else {
                    peer_json_matches(value, matches_text, matches_scalar)
                }
            }
            "$vocabulary" => {
                if let Value::Object(vocabulary) = value {
                    vocabulary.iter().any(|(uri, required)| {
                        matches_text(uri)
                            || (!required.is_boolean()
                                && peer_json_matches(required, matches_text, matches_scalar))
                    })
                } else {
                    peer_json_matches(value, matches_text, matches_scalar)
                }
            }
            // Draft 4-7 dependencies can be either schemas or property-name arrays.
            "dependencies" => {
                if let Value::Object(dependencies) = value {
                    dependencies.iter().any(|(name, child)| {
                        matches_text(name)
                            || if child.is_object() || child.is_boolean() {
                                schema_matches(child, matches_text, matches_scalar)
                            } else {
                                peer_json_matches(child, matches_text, matches_scalar)
                            }
                    })
                } else {
                    peer_json_matches(value, matches_text, matches_scalar)
                }
            }
            "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
                if let Value::Array(schemas) = value {
                    schemas
                        .iter()
                        .any(|child| schema_matches(child, matches_text, matches_scalar))
                } else {
                    peer_json_matches(value, matches_text, matches_scalar)
                }
            }
            "items" if value.is_array() => value
                .as_array()
                .unwrap()
                .iter()
                .any(|child| schema_matches(child, matches_text, matches_scalar)),
            "items"
            | "additionalItems"
            | "additionalProperties"
            | "unevaluatedProperties"
            | "unevaluatedItems"
            | "contains"
            | "propertyNames"
            | "not"
            | "if"
            | "then"
            | "else"
            | "contentSchema" => schema_matches(value, matches_text, matches_scalar),
            _ => peer_json_matches(value, matches_text, matches_scalar),
        }
    })
}

pub(super) fn check_tool_client_grants(
    tool: &super::CanonicalMcpTool,
    credentials: &SourceCredentials,
) -> Result<(), super::McpError> {
    if !credentials.client_owned {
        return Ok(());
    }
    let grants = credentials
        .resolve()
        .map_err(super::McpError::Configuration)?;
    if grants.headers.is_empty() && grants.templates.is_empty() {
        return Ok(());
    }
    let matches_grant = |matches: &dyn Fn(&str) -> bool| {
        grants
            .headers
            .values()
            .chain(grants.templates.values())
            .any(|value| {
                let value = value.expose();
                matches(value) || bearer_token(value).is_some_and(matches)
            })
    };
    let contains_grant = |text: &str| matches_grant(&|value| text.contains(value));
    let equals_grant = |text: &str| matches_grant(&|value| text == value);
    let schema_echoes_grant =
        |schema: &serde_json::Value| schema_matches(schema, &contains_grant, &equals_grant);
    if contains_grant(&tool.name)
        || contains_grant(&tool.description)
        || schema_echoes_grant(&tool.input_schema)
        || tool.output_schema.as_ref().is_some_and(schema_echoes_grant)
    {
        return Err(super::McpError::Configuration(
            "Client MCP credential matches tool declaration content; use a distinct grant or change the matching declaration".into(),
        ));
    }
    Ok(())
}

pub(super) fn peer_json(value: &mut serde_json::Value, credentials: &SourceCredentials) {
    match value {
        serde_json::Value::String(text) => *text = credentials.redact(text),
        serde_json::Value::Array(values) => {
            for value in values {
                peer_json(value, credentials);
            }
        }
        serde_json::Value::Object(values) => {
            let old = std::mem::take(values);
            for (key, mut value) in old {
                peer_json(&mut value, credentials);
                values.insert(credentials.redact(&key), value);
            }
        }
        _ => {}
    }
}

pub(super) fn protocol_error(mut error: ErrorData, credentials: &SourceCredentials) -> ErrorData {
    error.message = credentials.redact(&error.message).into();
    if let Some(data) = &mut error.data {
        peer_json(data, credentials);
    }
    error
}

/// Decoder Display can already contain escaped peer values. Location and
/// category are native facts and do not disclose those values a second time.
pub(super) fn decode_error(error: &serde_json::Error) -> String {
    format!(
        "{:?} at line {} column {}",
        error.classify(),
        error.line(),
        error.column()
    )
}

pub(super) fn service_error(error: &ServiceError, credentials: &SourceCredentials) -> String {
    let diagnostic = match error {
        ServiceError::McpError(error) => {
            format!("Mcp error: {}", protocol_error(error.clone(), credentials))
        }
        ServiceError::TransportSend(error) => format!(
            "Transport send error: Transport [{}] failed",
            error.transport_name
        ),
        ServiceError::Cancelled { reason } => format!(
            "task cancelled for reason {}",
            reason
                .as_deref()
                .map_or_else(|| "<unknown>".into(), |reason| credentials.redact(reason))
        ),
        // These variants contain native facts, never peer text.
        ServiceError::TransportClosed
        | ServiceError::UnexpectedResponse
        | ServiceError::SubscriptionLagged { .. }
        | ServiceError::Timeout { .. }
        | ServiceError::InputRequiredRoundsExceeded { .. } => error.to_string(),
        _ => "unrecognized MCP service error".into(),
    };
    super::bound_error(&diagnostic)
}

pub(super) fn initialize_error(
    error: &rmcp::service::ClientInitializeError,
    credentials: &SourceCredentials,
) -> String {
    use rmcp::service::ClientInitializeError as Error;
    let diagnostic = match error {
        Error::JsonRpcError(error) => format!(
            "JSON-RPC error: {}",
            protocol_error(error.clone(), credentials)
        ),
        Error::TransportError { error, context } => format!(
            "Send message error: Transport [{}] failed when {context}",
            error.transport_name
        ),
        Error::NoCompatibleProtocolVersion {
            client_supported,
            server_supported,
        } => format!(
            "rustX speaks {}; the server speaks {}",
            super::connect::joined_versions(client_supported),
            if server_supported.is_empty() {
                "no revision it disclosed".into()
            } else {
                server_supported
                    .iter()
                    .map(|version| credentials.redact(&version.to_string()))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ),
        Error::ExpectedInitResponse(_) => {
            "expected MCP initialized response; received an unexpected message".into()
        }
        Error::ExpectedInitResult(_) => {
            "expected MCP initialized result; received an unexpected result".into()
        }
        Error::ConflictInitResponseId(expected, received)
        | Error::UncorrelatedErrorResponse { expected, received } => {
            let mut received = serde_json::to_value(received).expect("request ID is JSON");
            peer_json(&mut received, credentials);
            format!("uncorrelated MCP initialize response: expected id {expected}, got {received}")
        }
        // ConnectionClosed carries the SDK's local handshake phase.
        Error::ConnectionClosed(_)
        | Error::NoPreferredProtocolVersion
        | Error::Cancelled
        | Error::LegacyFallbackFailed { .. } => error.to_string(),
        _ => "unrecognized MCP initialization error".into(),
    };
    super::bound_error(&diagnostic)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::catalog::ResolvedCredential;

    #[test]
    fn schema_type_grammar_is_distinct_from_peer_data() {
        let matches_text = |text: &str| text.contains("object");
        let matches_scalar = |_: &str| false;
        for schema in [
            serde_json::json!({"type": "object"}),
            serde_json::json!({"type": ["object", "null"]}),
            serde_json::json!({"properties": {"nested": {"type": ["object", "string"]}}}),
        ] {
            assert!(
                !schema_matches(&schema, &matches_text, &matches_scalar),
                "{schema}"
            );
        }
        for schema in [
            serde_json::json!({"type": "object-suffix"}),
            serde_json::json!({"type": ["object", "object"]}),
            serde_json::json!({"type": ["object", 1]}),
            serde_json::json!({"type": ["object", "object-suffix"]}),
            serde_json::json!({"type": {"name": "object"}}),
            serde_json::json!({"const": "object"}),
            serde_json::json!({"description": "object"}),
            serde_json::json!({"default": {"type": "object"}}),
            serde_json::json!({"x-extension": {"type": "object"}}),
        ] {
            assert!(
                schema_matches(&schema, &matches_text, &matches_scalar),
                "{schema}"
            );
        }
        assert!(!valid_schema_type(&serde_json::json!([])));
        for value in [
            "null", "boolean", "object", "array", "number", "string", "integer",
        ] {
            assert!(valid_schema_type(&serde_json::json!(value)));
        }
    }

    #[test]
    fn schema_controls_are_typed_and_only_recognized_in_schema_positions() {
        let matches_text = |text: &str| text.contains("10") || text.contains("true");
        let matches_scalar = |text: &str| matches!(text, "10" | "true");
        let clean = serde_json::json!({
            "$defs": {"entry": {"allOf": [{"minItems": 10}, true]}},
            "properties": {"maxItems": {"type": "array", "uniqueItems": true}},
            "additionalProperties": true,
            "$vocabulary": {"urn:fixture": true},
            "dependencies": {"foo": {"maxItems": 10}},
            "exclusiveMinimum": 10,
        });
        assert!(!schema_matches(&clean, &matches_text, &matches_scalar));
        for reflected in [
            serde_json::json!({"const": 10}),
            serde_json::json!({"enum": [true]}),
            serde_json::json!({"default": {"maxItems": 10}}),
            serde_json::json!({"x-extra": {"uniqueItems": true}}),
            serde_json::json!({"maxItems": "10"}),
            serde_json::json!({"properties": {"foo": {"const": true}}}),
        ] {
            assert!(
                schema_matches(&reflected, &matches_text, &matches_scalar),
                "{reflected}"
            );
        }
    }

    #[test]
    fn typed_peer_errors_redact_json_before_escaping_and_preserve_native_facts() {
        let secret = "escaped\"credential\\533";
        let credentials = SourceCredentials {
            literal_redactions: [secret, "e", "1"]
                .into_iter()
                .map(ResolvedCredential::new)
                .collect(),
            ..Default::default()
        };
        let error = serde_json::from_value(serde_json::json!({
            "code":1, "message":secret, "data":{(secret):[secret]}
        }))
        .unwrap();
        let diagnostic = service_error(&ServiceError::McpError(error), &credentials);
        assert!(diagnostic.starts_with("Mcp error: 1: "));
        assert!(!diagnostic.contains("credential"));
        assert!(diagnostic.contains("<redacted>"));
        for error in [
            ServiceError::Timeout {
                timeout: std::time::Duration::from_secs(1),
            },
            ServiceError::SubscriptionLagged { capacity: 1 },
            ServiceError::InputRequiredRoundsExceeded { max_rounds: 1 },
            ServiceError::TransportClosed,
        ] {
            assert_eq!(service_error(&error, &credentials), error.to_string());
        }
    }
}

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

pub(super) fn decode_error(error: &serde_json::Error) -> String {
    format!(
        "{:?} at line {} column {}",
        error.classify(),
        error.line(),
        error.column()
    )
}

pub(super) const INSUFFICIENT_SCOPE: &str = r#"Bearer error="insufficient_scope""#;
const REVIEW_SCOPES: &str = "MCP server requested additional OAuth permissions. Review scopes and reauthorize in MCP connection settings. Check the remote outcome before retrying.";

pub(super) fn service_error(error: &ServiceError, credentials: &SourceCredentials) -> String {
    if error.auth_challenge() == Some(INSUFFICIENT_SCOPE) {
        return REVIEW_SCOPES.into();
    }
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
    if error.auth_challenge() == Some(INSUFFICIENT_SCOPE) {
        return REVIEW_SCOPES.into();
    }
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
    fn failed_call_explains_scope_review_without_echoing_provider_headers() {
        use rmcp::transport::{
            DynamicTransportError, streamable_http_client::InsufficientScopeError,
        };
        let diagnostic = |header: &str| {
            let source = InsufficientScopeError::new(header.to_owned(), None);
            let error = ServiceError::TransportSend(DynamicTransportError::from_parts(
                "HTTP",
                std::any::TypeId::of::<()>(),
                Box::new(source),
            ));
            service_error(&error, &SourceCredentials::default())
        };
        assert!(diagnostic(INSUFFICIENT_SCOPE).contains("reauthorize"));
        assert!(!diagnostic("private header").contains("private"));
    }

    #[test]
    fn interpolated_workspace_bearer_tokens_are_redacted_as_complete_values() {
        use crate::credentials::CredentialSnapshot;
        use crate::runtime::identity::McpServerId;
        use crate::tools::mcp::{McpServerBinding, McpTransportConfig};

        for (template, grants, token) in [
            (
                "$API_AUTH",
                vec![("API_AUTH", "Bearer fixture-whole-token")],
                "fixture-whole-token",
            ),
            (
                "Bearer $PART1-$PART2",
                vec![("PART1", "fixture-head"), ("PART2", "fixture-tail")],
                "fixture-head-fixture-tail",
            ),
        ] {
            for name in ["Authorization", "pRoXy-AuThOrIzAtIoN"] {
                let mut credentials: SourceCredentials = serde_json::from_value(serde_json::json!({
                    "clientOwned": true,
                    "templates": grants.iter().map(|(name, _)| ((*name).to_owned(), format!("${name}"))).collect::<std::collections::BTreeMap<_, _>>()
                })).unwrap();
                credentials.capture(CredentialSnapshot::new(
                    grants
                        .iter()
                        .map(|(name, value)| ((*name).into(), (*value).into())),
                ));
                let binding = McpServerBinding {
                    credentials,
                    transport: McpTransportConfig::StreamableHttp {
                        endpoint: "https://fixture.invalid/mcp".into(),
                        headers: [(name.into(), template.into())].into(),
                    },
                    policy: rustx_transcript::tools::types::ToolInvocationPolicy::default(),
                    permissions: None,
                    selection: None,
                    resources: true,
                    paused: false,
                    tool_permissions: std::collections::BTreeMap::new(),
                    plugin: None,
                };
                assert_eq!(
                    binding.http_header_value(template).unwrap(),
                    format!("Bearer {token}")
                );
                let binding =
                    binding.with_connection_redactions(&McpServerId::new("workspace-http"));
                let credentials = &binding.credentials;
                assert_eq!(
                    credentials.redact(&format!("peer echoed {token}")),
                    "peer echoed <redacted>"
                );
                let error = protocol_error(
                    ErrorData::internal_error(format!("peer echoed {token}"), None),
                    credentials,
                );
                assert_eq!(error.message, "peer echoed <redacted>");
                let mut result =
                    serde_json::json!({"text": format!("peer echoed {token}"), (token): [token]});
                peer_json(&mut result, credentials);
                assert_eq!(
                    result,
                    serde_json::json!({"text": "peer echoed <redacted>", "<redacted>": ["<redacted>"]})
                );
            }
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

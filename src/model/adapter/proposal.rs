//! The `ToolCall` acceptance boundary.
//!
//! A model-emitted tool proposal is **non-authoritative** wire state. Each
//! adapter recognizes and assembles it in its own protocol terms — provider
//! envelopes, chunk indexes, snapshot merges, block ids — and then presents
//! the assembled proposal here exactly once:
//!
//! ```text
//! provider/model stream
//!     -> provider-specific proposal assembly   (adapter, protocol-aware)
//!     -> proposal identity resolution          (this module)
//!         -> `ModelEvent::ToolCallStarted`, argument streaming
//!     -> complete argument parsing             (this module)
//!     -> `ToolCall` ACCEPTANCE  <- linearization point
//!         -> canonical `ToolCall` in `ModelEvent::ToolCallCompleted`
//! ```
//!
//! # The correlation id draws the line
//!
//! A proposal with a usable invocation id and a non-empty tool name can be
//! answered with a `ToolResult`, so every other defect of it is settled in
//! band. [`resolve_tool_identity`] gives an undeclared name the reserved
//! [`UNDECLARED_TOOL_ID`], and [`accept_tool_call_arguments`] turns argument
//! text that is not one JSON object into the `{}` placeholder plus a bounded
//! [`ToolCall::arguments_error`]. Tool preflight then settles either call as
//! a failed result without executing it, and the model reads the reason in
//! the next turn. Replay sends only the placeholder, so the history stays
//! valid for every provider.
//!
//! A proposal without an id or a name has nothing a result could answer.
//! It is refused as
//! [`ModelErrorKind::MalformedToolProposal`](crate::model::error::ModelErrorKind::MalformedToolProposal),
//! and the Agent Loop owns the single bounded corrective regeneration that
//! class authorizes.
//!
//! # Nothing is invented
//!
//! Neither stage repairs a proposal to make it fit: no synthesized
//! invocation id, no guessed or fuzzy-matched tool name, no repaired or
//! brace-completed JSON, no reconstruction of a call from reasoning text or
//! leaked protocol markup.
//!
//! [`ModelEvent::ToolCallStarted`]: crate::model::event::ModelEvent::ToolCallStarted

use crate::model::adapter::validation::ValidatedTools;
use crate::model::error::{MalformedToolProposalSource, ModelError};
use crate::runtime::identity::{ToolCallId, ToolId};
use crate::tools::types::{
    MAX_TOOL_ARGUMENTS_ERROR_BYTES, ToolCall, ToolCallStart, UNDECLARED_TOOL_ID,
};

/// Resolves the identity of one tool proposal, making it attributable.
///
/// The correlation identity and the tool name must both be present: a
/// missing one is a stream that never delivered a complete invocation. A
/// name that resolves to no declared tool keeps the model's name and gets
/// [`UNDECLARED_TOOL_ID`]. Adapters call this as soon as a proposal's
/// identity is known, which is also when the canonical
/// [`ModelEvent::ToolCallStarted`](crate::model::event::ModelEvent::ToolCallStarted)
/// may be emitted and argument deltas may stream.
///
/// # Errors
///
/// Returns a [`MalformedToolProposalSource::StreamAssembly`] failure for a
/// missing invocation id or tool name.
pub(crate) fn resolve_tool_identity(
    call_id: Option<&str>,
    name: Option<&str>,
    tools: &ValidatedTools,
) -> Result<ToolCallStart, ModelError> {
    let call_id = call_id.filter(|id| !id.is_empty()).ok_or_else(|| {
        ModelError::malformed_tool_proposal(
            MalformedToolProposalSource::StreamAssembly,
            "the model tool proposal carries no usable invocation id",
        )
    })?;
    let name = name.filter(|name| !name.is_empty()).ok_or_else(|| {
        ModelError::malformed_tool_proposal(
            MalformedToolProposalSource::StreamAssembly,
            format!("tool proposal {call_id} carries no usable tool name"),
        )
    })?;
    let tool_id = tools
        .resolve(name)
        .cloned()
        .unwrap_or_else(|| ToolId::new(UNDECLARED_TOOL_ID));
    Ok(ToolCallStart {
        id: ToolCallId::new(call_id),
        tool_id,
        name: name.to_owned(),
    })
}

/// The `ToolCall` acceptance linearization point.
///
/// The complete argument text of a proposal whose identity is already
/// resolved is parsed here. Empty text means no arguments.
/// Text that is not one JSON object becomes the `{}` placeholder with a
/// bounded [`ToolCall::arguments_error`] instead of being repaired.
pub(crate) fn accept_tool_call_arguments(start: &ToolCallStart, arguments: &str) -> ToolCall {
    let (arguments, arguments_error) = parse_tool_call_arguments(Some(&start.tool_id), arguments);
    ToolCall {
        id: start.id.clone(),
        tool_id: start.tool_id.clone(),
        name: start.name.clone(),
        arguments,
        arguments_error,
    }
}

/// Runs both stages for a proposal that was assembled complete, so identity
/// resolution and `ToolCall` acceptance happen back to back.
///
/// # Errors
///
/// Returns the identity failure of [`resolve_tool_identity`].
pub(crate) fn accept_tool_call(
    call_id: Option<&str>,
    name: Option<&str>,
    arguments: &str,
    tools: &ValidatedTools,
) -> Result<ToolCall, ModelError> {
    let start = resolve_tool_identity(call_id, name, tools)?;
    Ok(accept_tool_call_arguments(&start, arguments))
}

/// The argument text a replay sends for a call whose model text was
/// `text`: the text itself when it is one JSON object, otherwise the `{}`
/// placeholder the canonical call holds.
pub(crate) fn replay_arguments<'a>(tool: Option<&ToolId>, text: &'a str) -> &'a str {
    if text.trim().is_empty() || parse_tool_call_arguments(tool, text).1.is_some() {
        "{}"
    } else {
        text
    }
}

fn parse_tool_call_arguments(
    tool: Option<&ToolId>,
    text: &str,
) -> (serde_json::Value, Option<String>) {
    let placeholder = || serde_json::Value::Object(serde_json::Map::new());
    if text.trim().is_empty() {
        return (placeholder(), None);
    }
    // Inspect the original decimal before serde_json can round it to a valid timeout.
    if matches!(
        tool.map(ToolId::as_str),
        Some("tool-bash" | "tool-wait_agent" | "tool-job_output")
    ) {
        #[derive(serde::Deserialize)]
        struct TimeoutLiteral<'a> {
            #[serde(borrow)]
            timeout_seconds: Option<&'a serde_json::value::RawValue>,
        }
        match serde_json::from_str::<TimeoutLiteral>(text) {
            Ok(input)
                if input.timeout_seconds.is_some_and(|raw| {
                    let literal = raw.get();
                    literal.parse::<u64>().is_err()
                        && !rustx_bounded_json::exact_json_number(literal)
                }) =>
            {
                return (
                    placeholder(),
                    Some(arguments_error(
                        "timeout_seconds must be an exactly representable number",
                        text,
                    )),
                );
            }
            Err(error) => {
                return (
                    placeholder(),
                    Some(arguments_error(&error.to_string(), text)),
                );
            }
            Ok(_) => {}
        }
    }
    let reason = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value @ serde_json::Value::Object(_)) => return (value, None),
        Ok(_) => "tool arguments must be a JSON object".to_owned(),
        Err(error) => error.to_string(),
    };
    (placeholder(), Some(arguments_error(&reason, text)))
}

/// Renders the reason and as much of the received text as fits in
/// [`MAX_TOOL_ARGUMENTS_ERROR_BYTES`], never splitting a character.
fn arguments_error(reason: &str, received: &str) -> String {
    const MARKER: &str = "\u{2026}[truncated]";
    let mut message = format!("{reason}\n\nReceived arguments:\n{received}");
    if message.len() > MAX_TOOL_ARGUMENTS_ERROR_BYTES {
        let mut end = MAX_TOOL_ARGUMENTS_ERROR_BYTES - MARKER.len();
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
        message.push_str(MARKER);
    }
    message
}

#[cfg(test)]
mod tests {
    use super::{accept_tool_call, accept_tool_call_arguments, resolve_tool_identity};
    use crate::model::adapter::validation::{ValidatedTools, validate_request};
    use crate::model::error::{MalformedToolProposalSource, ModelErrorKind};
    use crate::model::types::{ModelProtocol, ModelRequest};
    use crate::runtime::identity::ToolId;
    use crate::tools::types::ModelToolDefinition;
    use crate::tools::types::{MAX_TOOL_ARGUMENTS_ERROR_BYTES, UNDECLARED_TOOL_ID};

    fn tools() -> ValidatedTools {
        let request = ModelRequest {
            prompt_fallback_authorization:
                crate::model::types::PromptFallbackAuthorization::default(),
            response_schema: None,
            response_byte_limit: None,
            continuation_source: None,
            images: std::collections::BTreeMap::new(),
            invocation: crate::model::invocation::ModelInvocationConfig {
                replay_binding: Some("test-binding".into()),
                model: "m".to_owned(),
                protocol: ModelProtocol::OpenAiChatCompletions,
                max_output_tokens: 512,
                request_params: crate::model::invocation::RequestParams::new(),
                capabilities: crate::model::catalog::ModelCapabilities::text_only(),
                compat: crate::model::catalog::ModelCompat::default(),
            },
            messages: crate::model::SelectedModelInput::default(),
            tools: vec![ModelToolDefinition {
                id: ToolId::new("tool-write"),
                name: "write_file".to_owned(),
                description: "d".to_owned(),
                input_schema: serde_json::json!({"type": "object"}).into(),
            }],
            effective_system_prompt: String::new(),
            continuation: None,
        };
        validate_request(&request, ModelProtocol::OpenAiChatCompletions).expect("valid request")
    }

    /// A complete proposal crosses acceptance into a canonical call whose
    /// arguments are the parsed provider JSON, unmodified.
    #[test]
    fn a_complete_proposal_becomes_a_canonical_call() {
        let call = accept_tool_call(
            Some("call_1"),
            Some("write_file"),
            r#"{"path":"a.txt"}"#,
            &tools(),
        )
        .expect("acceptance succeeds");
        assert_eq!(call.id.as_str(), "call_1");
        assert_eq!(call.tool_id.as_str(), "tool-write");
        assert_eq!(call.name, "write_file");
        assert_eq!(call.arguments, serde_json::json!({"path": "a.txt"}));
    }

    #[test]
    fn native_wait_rejects_raw_timeout_precision_loss_before_numeric_conversion() {
        let mut start =
            resolve_tool_identity(Some("call_1"), Some("write_file"), &tools()).unwrap();
        let raw = r#"{"timeout_seconds":1.00000000000000001}"#;
        for tool in ["tool-bash", "tool-wait_agent", "tool-job_output"] {
            start.tool_id = ToolId::new(tool);
            assert!(
                accept_tool_call_arguments(&start, raw)
                    .arguments_error
                    .unwrap()
                    .contains("timeout_seconds")
            );
            assert_eq!(super::replay_arguments(Some(&start.tool_id), raw), "{}");
            assert!(
                accept_tool_call_arguments(&start, r#"{"timeout_seconds":1001e-3}"#)
                    .arguments_error
                    .is_none()
            );
        }
        start.tool_id = ToolId::new("mcp-example");
        assert!(
            accept_tool_call_arguments(&start, raw)
                .arguments_error
                .is_none()
        );
    }

    /// A missing or empty correlation identity is a stream-assembly refusal,
    /// never a fabricated id.
    #[test]
    fn a_missing_invocation_id_is_refused() {
        for id in [None, Some("")] {
            let error = resolve_tool_identity(id, Some("write_file"), &tools())
                .expect_err("acceptance must fail");
            assert_eq!(error.kind, ModelErrorKind::MalformedToolProposal);
            assert_eq!(
                error.malformed_tool_proposal,
                Some(MalformedToolProposalSource::StreamAssembly)
            );
        }
    }

    /// A missing tool name is refused rather than guessed.
    #[test]
    fn a_missing_tool_name_is_refused() {
        for name in [None, Some("")] {
            let error =
                resolve_tool_identity(Some("call_1"), name, &tools()).expect_err("must fail");
            assert_eq!(
                error.malformed_tool_proposal,
                Some(MalformedToolProposalSource::StreamAssembly)
            );
        }
    }

    /// An undeclared tool name keeps the model's name under the reserved
    /// identity; nothing is fuzzy-matched onto a declared tool.
    #[test]
    fn an_unknown_tool_name_becomes_an_undeclared_call() {
        let call = accept_tool_call(Some("call_1"), Some("write_fil"), "{}", &tools())
            .expect("an attributable proposal is accepted");
        assert_eq!(call.tool_id.as_str(), UNDECLARED_TOOL_ID);
        assert_eq!(call.name, "write_fil");
        assert_eq!(call.arguments_error, None);
    }

    /// Truncated or non-object argument JSON becomes the `{}` placeholder
    /// with a reason and the received text; no brace is appended.
    #[test]
    fn unusable_arguments_become_a_placeholder_with_an_error() {
        let start =
            resolve_tool_identity(Some("call_1"), Some("write_file"), &tools()).expect("identity");
        for arguments in ["{\"path\":\"a.txt\"", "{\"path\":", "[1,2]", "\"text\""] {
            let call = accept_tool_call_arguments(&start, arguments);
            assert_eq!(call.arguments, serde_json::json!({}));
            let error = call.arguments_error.expect("the defect is recorded");
            assert!(error.ends_with(arguments), "{error}");
        }
    }

    /// Empty argument text is a call without arguments, not a defect.
    #[test]
    fn empty_arguments_are_an_empty_object() {
        let start =
            resolve_tool_identity(Some("call_1"), Some("write_file"), &tools()).expect("identity");
        for arguments in ["", "  \n"] {
            let call = accept_tool_call_arguments(&start, arguments);
            assert_eq!(call.arguments, serde_json::json!({}));
            assert_eq!(call.arguments_error, None);
        }
    }

    /// A huge malformed argument text is bounded on a character boundary.
    #[test]
    fn the_arguments_error_is_bounded() {
        let start =
            resolve_tool_identity(Some("call_1"), Some("write_file"), &tools()).expect("identity");
        let arguments = format!("{{\"content\":\"{}", "水".repeat(10_000));
        let error = accept_tool_call_arguments(&start, &arguments)
            .arguments_error
            .expect("the defect is recorded");
        assert!(error.len() <= MAX_TOOL_ARGUMENTS_ERROR_BYTES);
        assert!(error.ends_with("\u{2026}[truncated]"));
    }

    /// Structurally valid JSON that violates a declared Tool schema is still
    /// accepted here: schema validation belongs to Tool preflight, not to
    /// `ToolCall` acceptance.
    #[test]
    fn schema_violating_arguments_still_cross_acceptance() {
        let call = accept_tool_call(
            Some("call_1"),
            Some("write_file"),
            r#"{"unexpected":[1,2,3]}"#,
            &tools(),
        )
        .expect("structural acceptance succeeds");
        assert_eq!(call.arguments, serde_json::json!({"unexpected": [1, 2, 3]}));
        assert_eq!(call.arguments_error, None);
    }
}

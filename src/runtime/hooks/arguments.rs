use rustx_types::hooks::HookPhase;
use serde_json::{Map, Value};

fn permitted(phase: HookPhase, path: &str) -> bool {
    match path {
        "version" | "phase" | "conversation_id" => true,
        "attempt_id" => matches!(
            phase,
            HookPhase::PreToolUse
                | HookPhase::PostToolUse
                | HookPhase::Stop
                | HookPhase::BeforeModelRequest
                | HookPhase::AfterRun
        ),
        "turn_id" | "run_id" | "user_message_id" | "user" | "user_truncated" => {
            matches!(phase, HookPhase::BeforeModelRequest | HookPhase::AfterRun)
        }
        "finish_reason" => phase == HookPhase::AfterRun,
        "tool_id" | "tool_call_id" | "arguments" => {
            matches!(phase, HookPhase::PreToolUse | HookPhase::PostToolUse)
        }
        "input_id" | "content" => phase == HookPhase::UserPromptSubmit,
        "result" | "result.status" | "result.content" | "result.duration_ms"
        | "result.exit_code" => phase == HookPhase::PostToolUse,
        "assistant" | "assistant_truncated" | "assistant_message_id" => {
            matches!(phase, HookPhase::Stop | HookPhase::AfterRun)
        }
        _ => false,
    }
}

const LIMIT_ERROR: &str = "resolved MCP arguments exceed the hook input limit";

fn append(output: &mut String, text: &str, remaining: &mut usize) -> Result<(), String> {
    *remaining = remaining.checked_sub(text.len()).ok_or(LIMIT_ERROR)?;
    output.push_str(text);
    Ok(())
}

fn expression(
    phase: HookPhase,
    value: &str,
    event: Option<&Value>,
    remaining: &mut usize,
) -> Result<Value, String> {
    const OPEN: &str = "${";
    let mut rest = value;
    let mut output = String::new();
    while let Some(pos) = rest.find('$') {
        append(&mut output, &rest[..pos], remaining)?;
        let token = &rest[pos..];
        if let Some(tail) = token.strip_prefix("$${") {
            append(&mut output, OPEN, remaining)?;
            rest = tail;
        } else if let Some(body) = token.strip_prefix(OPEN) {
            let (field, tail) = body
                .split_once('}')
                .ok_or("unclosed hook event reference")?;
            let path = field
                .strip_prefix("event.")
                .filter(|path| permitted(phase, path))
                .ok_or("unknown hook event field for phase")?;
            if let Some(event) = event {
                let resolved = path
                    .split('.')
                    .try_fold(event, |v, key| v.get(key))
                    .ok_or("hook event field is absent")?;
                if token.len() == value.len() && tail.is_empty() {
                    let bytes = rustx_bounded_json::encode_capped_bytes(resolved, *remaining)
                        .map_err(|_| LIMIT_ERROR.to_owned())?;
                    *remaining -= bytes.len();
                    return Ok(resolved.clone());
                }
                match resolved {
                    Value::String(text) => append(&mut output, text, remaining)?,
                    Value::Bool(_) | Value::Number(_) | Value::Null => {
                        append(&mut output, &resolved.to_string(), remaining)?;
                    }
                    _ => return Err("hook interpolation requires a scalar".into()),
                }
            }
            rest = tail;
        } else {
            append(&mut output, "$", remaining)?;
            rest = &token[1..];
        }
    }
    append(&mut output, rest, remaining)?;
    Ok(Value::String(output))
}

fn map(
    phase: HookPhase,
    value: &Value,
    event: Option<&Value>,
    remaining: &mut usize,
) -> Result<Value, String> {
    match value {
        Value::Object(object) => Ok(Value::Object(object_fields(
            phase, object, event, remaining,
        )?)),
        Value::Array(items) => items
            .iter()
            .map(|item| map(phase, item, event, remaining))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::String(value) => expression(phase, value, event, remaining),
        other => Ok(other.clone()),
    }
}

pub(super) fn arguments(
    phase: HookPhase,
    object: &Map<String, Value>,
    event: Option<&Value>,
) -> Result<Map<String, Value>, String> {
    let mut remaining = rustx_execution_protocol::process::MAX_PROCESS_DATA_BYTES;
    object_fields(phase, object, event, &mut remaining)
}

fn object_fields(
    phase: HookPhase,
    object: &Map<String, Value>,
    event: Option<&Value>,
    remaining: &mut usize,
) -> Result<Map<String, Value>, String> {
    object
        .iter()
        .map(|(key, value)| {
            *remaining = remaining.checked_sub(key.len()).ok_or(LIMIT_ERROR)?;
            Ok((key.clone(), map(phase, value, event, remaining)?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn resolve(phase: HookPhase, text: &str, event: Option<&Value>) -> Result<Value, String> {
        let mut remaining = rustx_execution_protocol::process::MAX_PROCESS_DATA_BYTES;
        expression(phase, text, event, &mut remaining)
    }

    #[test]
    fn observer_arguments_expose_only_the_selected_exchange() {
        let event = json!({
            "version":1,"phase":"before_model_request","conversation_id":"c","attempt_id":"a",
            "run_id":"r","turn_id":"t","user_message_id":null,"user":"","user_truncated":false,
        });
        for phase in [HookPhase::BeforeModelRequest, HookPhase::AfterRun] {
            for (key, value) in event.as_object().unwrap() {
                assert_eq!(
                    resolve(phase, &format!("${{event.{key}}}"), Some(&event)).unwrap(),
                    *value
                );
            }
            for key in ["tool_id", "arguments", "content", "result", "reasoning"] {
                assert!(resolve(phase, &format!("${{event.{key}}}"), None).is_err());
            }
        }
        for field in [
            "assistant",
            "assistant_message_id",
            "assistant_truncated",
            "finish_reason",
        ] {
            let reference = format!("${{event.{field}}}");
            assert!(resolve(HookPhase::BeforeModelRequest, &reference, None).is_err());
            assert!(resolve(HookPhase::AfterRun, &reference, None).is_ok());
        }
    }

    #[test]
    fn duplicated_hook_references_share_one_expansion_limit() {
        let text = "x".repeat(rustx_execution_protocol::process::MAX_PROCESS_DATA_BYTES / 2 + 1);
        let event = json!({"assistant": text});
        for fields in [
            json!({"items":["${event.assistant}", "${event.assistant}"]}),
            json!({"text":"${event.assistant} ${event.assistant}"}),
        ] {
            assert_eq!(
                arguments(HookPhase::Stop, fields.as_object().unwrap(), Some(&event)).unwrap_err(),
                LIMIT_ERROR
            );
        }
    }

    #[test]
    fn expressions_keep_types_and_escaped_tokens_stay_literal() {
        let event = json!({"arguments":{"n":4},"tool_id":"builtin:bash"});
        let phase = HookPhase::PreToolUse;
        assert_eq!(
            resolve(phase, "${event.arguments}", Some(&event)).unwrap(),
            json!({"n":4})
        );
        assert_eq!(
            resolve(phase, "$${event.x} for ${event.tool_id}", Some(&event)).unwrap(),
            json!("${event.x} for builtin:bash")
        );
        assert!(resolve(phase, "args=${event.arguments}", Some(&event)).is_err());
        assert!(resolve(phase, "${event.result}", None).is_err());
        assert!(resolve(phase, "${event.attempt_id}", Some(&event)).is_err());
    }
}

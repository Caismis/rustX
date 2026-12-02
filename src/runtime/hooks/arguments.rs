//! Closed event references in authored MCP arguments. Keys are always literal.
use rustx_types::hooks::HookPhase;
use serde_json::{Map, Value};

fn permitted(phase: HookPhase, path: &str) -> bool {
    match path {
        "version" | "phase" | "conversation_id" => true,
        "attempt_id" => matches!(
            phase,
            HookPhase::PreToolUse | HookPhase::PostToolUse | HookPhase::Stop
        ),
        "tool_id" | "tool_call_id" | "arguments" => {
            matches!(phase, HookPhase::PreToolUse | HookPhase::PostToolUse)
        }
        "input_id" | "content" => phase == HookPhase::UserPromptSubmit,
        "result" | "result.status" | "result.content" | "result.duration_ms"
        | "result.exit_code" => phase == HookPhase::PostToolUse,
        "assistant" | "assistant_truncated" | "assistant_message_id" => phase == HookPhase::Stop,
        _ => false,
    }
}

fn expression(phase: HookPhase, value: &str, event: Option<&Value>) -> Result<Value, String> {
    const OPEN: &str = "${";
    let mut rest = value;
    let mut output = String::new();
    while let Some(pos) = rest.find('$') {
        output.push_str(&rest[..pos]);
        let token = &rest[pos..];
        if let Some(tail) = token.strip_prefix("$${") {
            output.push_str(OPEN);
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
                    return Ok(resolved.clone());
                }
                match resolved {
                    Value::String(text) => output.push_str(text),
                    Value::Bool(_) | Value::Number(_) | Value::Null => {
                        output.push_str(&resolved.to_string());
                    }
                    _ => return Err("hook interpolation requires a scalar".into()),
                }
            }
            rest = tail;
        } else {
            output.push('$');
            rest = &token[1..];
        }
    }
    output.push_str(rest);
    Ok(Value::String(output))
}

fn map(phase: HookPhase, value: &Value, event: Option<&Value>) -> Result<Value, String> {
    match value {
        Value::Object(object) => Ok(Value::Object(arguments(phase, object, event)?)),
        Value::Array(items) => items
            .iter()
            .map(|item| map(phase, item, event))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::String(value) => expression(phase, value, event),
        other => Ok(other.clone()),
    }
}

pub(super) fn arguments(
    phase: HookPhase,
    object: &Map<String, Value>,
    event: Option<&Value>,
) -> Result<Map<String, Value>, String> {
    object
        .iter()
        .map(|(key, value)| Ok((key.clone(), map(phase, value, event)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn expressions_keep_types_and_escaped_tokens_stay_literal() {
        let event = json!({"arguments":{"n":4},"tool_id":"builtin:bash"});
        let phase = HookPhase::PreToolUse;
        assert_eq!(
            expression(phase, "${event.arguments}", Some(&event)).unwrap(),
            json!({"n":4})
        );
        assert_eq!(
            expression(phase, "$${event.x} for ${event.tool_id}", Some(&event)).unwrap(),
            json!("${event.x} for builtin:bash")
        );
        assert!(expression(phase, "args=${event.arguments}", Some(&event)).is_err());
        assert!(expression(phase, "${event.result}", None).is_err());
        assert!(expression(phase, "${event.attempt_id}", Some(&event)).is_err());
    }
}

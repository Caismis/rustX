//! Fixed Bash has a closed input contract independent of the calling Agent.
use super::WorkflowValue;
use rustx_workflow::compile_error::WorkflowCompileError;
use serde_json::Value;
use std::time::Duration;

fn invalid(field: &str, message: &str) -> WorkflowCompileError {
    WorkflowCompileError::InvalidField(message.into()).at(field)
}

fn timeout(value: &Value) -> Result<Duration, WorkflowCompileError> {
    serde_json::from_value::<rustx_execution_protocol::Seconds>(value.clone())
        .ok()
        .map(rustx_execution_protocol::Seconds::duration)
        .filter(|time| !time.is_zero() && std::time::Instant::now().checked_add(*time).is_some())
        .ok_or_else(|| {
            invalid(
                "timeout_seconds",
                "Fixed Bash requires positive seconds representable in whole milliseconds",
            )
        })
}

fn field(key: &str, value: Option<&Value>) -> Result<(), WorkflowCompileError> {
    match key {
        "command" => {
            if value.is_some_and(|v| v.as_str().is_none_or(str::is_empty)) {
                return Err(invalid(key, "Fixed Bash requires a nonempty command"));
            }
        }
        "description" => {
            if value.is_some_and(|v| {
                !v.as_str()
                    .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= 160)
            }) {
                return Err(invalid(
                    key,
                    "Expected a nonblank label of up to 160 characters",
                ));
            }
        }
        "timeout_seconds" => {
            if let Some(value) = value {
                timeout(value)?;
            }
        }
        _ => return Err(invalid(key, "Unsupported fixed Bash argument")),
    }
    Ok(())
}

fn rendered(value: &Value) -> Result<Duration, WorkflowCompileError> {
    let duration = timeout(&value["timeout_seconds"])?;
    field("command", Some(&value["command"]))?;
    if let Some(object) = value.as_object() {
        for (key, v) in object {
            if !matches!(key.as_str(), "command" | "timeout_seconds") {
                field(key, Some(v))?;
            }
        }
    }
    Ok(duration)
}

pub(super) fn validate(arguments: &WorkflowValue) -> Result<(), WorkflowCompileError> {
    match arguments {
        WorkflowValue::Literal { value } => rendered(value)
            .map(|_| ())
            .map_err(|e| e.at("arguments.value")),
        WorkflowValue::Object { fields } => {
            for key in ["timeout_seconds", "command"] {
                if !fields.contains_key(key) {
                    return Err(
                        invalid(key, "Missing required fixed Bash argument").at("arguments.fields")
                    );
                }
            }
            for (key, expression) in fields {
                let literal = match expression {
                    WorkflowValue::Literal { value } => Some(value),
                    _ => None,
                };
                field(key, literal).map_err(|e| e.at("arguments.fields"))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(super) fn requested(
    selector: &crate::capabilities::selection::ExactToolSelector,
    arguments: &crate::tools::invocation::FixedLeafArguments,
    node: &super::WorkflowNodeInstance,
) -> Result<Option<Duration>, super::WorkflowRunError> {
    use crate::capabilities::selection::ExactToolSelector;
    use crate::tools::invocation::FixedLeafArguments;
    match (selector, arguments) {
        (ExactToolSelector::Builtin { name }, FixedLeafArguments::Native(value))
            if name == crate::tools::native::BASH_TOOL_NAME =>
        {
            rendered(value)
                .map(Some)
                .map_err(|e| super::WorkflowRunError::InvalidValue(format!("{node}.arguments.{e}")))
        }
        _ => Ok(None),
    }
}

pub(super) fn deadline(
    policy: crate::tools::deadline::ToolExecutionDeadlinePolicy,
    requested: Duration,
    remaining: Option<Duration>,
) -> super::read_model::BashDeadline {
    use super::read_model::BashDeadlineSource::{Ancestor, Command, Host};
    let effective = policy.for_command(requested).hard_deadline;
    let (source, duration) = match remaining {
        Some(time) if time <= effective => (Ancestor, time),
        _ if policy.explicit_cap() == Some(effective) => (Host, effective),
        _ => (Command, effective),
    };
    super::read_model::BashDeadline {
        source,
        effective_millis: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
    }
}

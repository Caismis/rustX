//! Check duration literals before TOML rounds decimal tokens into binary64.
//! Restrict inspection to native duration fields. In particular, provider
//! parameters, command environments and MCP server documents stay opaque.

use super::{ParseFailure, exact_json_number};
use toml_edit::{ImDocument, Item};

/// A retired duration field in a rustX source. Repair must preserve the file
/// for an explicit unit conversion instead of silently dropping the policy.
#[must_use]
pub fn obsolete_duration_field(root: &Item) -> Option<&'static str> {
    let paths = [
        "timeout_ms",
        "deadline_ms",
        "phase_budget_ms",
        "agent.timeout_ms",
        "app_server.idle_grace_ms",
        "app_server.shutdown_deadline_ms",
        "model_timeout_policy.response_start_timeout_ms",
        "model_timeout_policy.stream_idle_timeout_ms",
        "tool_deadline_policy.hard_deadline_ms",
        "tool_deadline_policy.idle_liveness_ms",
        "tool_deadline_policy.idle_liveness_seconds.milliseconds",
        "mcp_startup_policy.wait_timeout_ms",
    ];
    paths
        .into_iter()
        .find(|path| {
            path.split('.')
                .try_fold(root, |item, key| item.get(key))
                .is_some()
        })
        .or_else(|| {
            let hooks = root.get("hooks")?;
            (0..)
                .map_while(|index| hooks.get(index))
                .any(|hook| hook.get("deadline_ms").is_some())
                .then_some("hooks.deadline_ms")
        })
}

pub(super) fn check(document: &ImDocument<&str>) -> Result<(), ParseFailure> {
    let root = document.as_item();
    if let Some(path) = obsolete_duration_field(root) {
        return Err(ParseFailure::at(
            document.raw(),
            None,
            false,
            Some(path.to_owned()),
            &format!(
                "{path} is obsolete; express this duration in seconds with the current field name"
            ),
        ));
    }
    let check = |item: Option<&Item>, path: &str| {
        let Some(item) = item else { return Ok(()) };
        let Some(span) = item.span() else {
            return Ok(());
        };
        let valid = if let Some(seconds) = item.as_integer() {
            u64::try_from(seconds)
                .ok()
                .and_then(|value| value.checked_mul(1000))
                .is_some()
        } else if let Some(seconds) = item.as_float() {
            let literal = document.raw()[span.clone()].replace('_', "");
            let literal = literal.strip_prefix('+').unwrap_or(&literal);
            exact_json_number(literal)
                && seconds
                    .to_string()
                    .parse::<rustx_execution_protocol::Seconds>()
                    .is_ok()
        } else {
            false
        };
        if valid {
            return Ok(());
        }
        Err(ParseFailure::at(
            document.raw(),
            Some(span),
            false,
            Some(path.to_owned()),
            &format!(
                "{path} must be a nonnegative number of seconds representable with millisecond precision"
            ),
        ))
    };

    for path in [
        "timeout_seconds",
        "agent.timeout_seconds",
        "deadline_seconds",
        "app_server.idle_grace_seconds",
        "app_server.shutdown_deadline_seconds",
        "model_timeout_policy.response_start_timeout_seconds",
        "model_timeout_policy.stream_idle_timeout_seconds",
        "tool_deadline_policy.hard_deadline_seconds",
        "tool_deadline_policy.idle_liveness_seconds.seconds",
        "mcp_startup_policy.wait_timeout_seconds",
    ] {
        check(
            path.split('.').try_fold(root, |item, key| item.get(key)),
            path,
        )?;
    }
    if let Some(budgets) = root
        .get("phase_budget_seconds")
        .and_then(Item::as_table_like)
    {
        for (_, item) in budgets.iter() {
            check(Some(item), "phase_budget_seconds")?;
        }
    }
    if let Some(hooks) = root.get("hooks") {
        let mut index = 0;
        while let Some(hook) = hooks.get(index) {
            check(
                hook.get("deadline_seconds"),
                &format!("hooks[{index}].deadline_seconds"),
            )?;
            index += 1;
        }
    }
    Ok(())
}

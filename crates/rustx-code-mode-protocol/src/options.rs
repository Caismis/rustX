//! Pi's first-line source directive. Parse before worker admission so the
//! requested time includes startup and a misplaced directive cannot run code.

use rustx_execution_protocol::Seconds;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptOptions {
    pub timeout: Option<Duration>,
    pub max_output_tokens: usize,
}

impl Default for ScriptOptions {
    fn default() -> Self {
        Self {
            timeout: None,
            max_output_tokens: 10_000,
        }
    }
}

pub fn parse_options(code: &str) -> Result<ScriptOptions, String> {
    if code.trim().is_empty() {
        return Err("expected non-empty JavaScript source".into());
    }
    let mut options = ScriptOptions::default();
    if let Some(directive) = code
        .lines()
        .next()
        .and_then(|line| line.trim_start().strip_prefix("// @options"))
    {
        let json = directive
            .strip_prefix(':')
            .ok_or("expected // @options: followed by a JSON object")?;
        let fields: std::collections::BTreeMap<String, &serde_json::value::RawValue> =
            serde_json::from_str(json)
                .map_err(|error| format!("invalid @options JSON object: {error}"))?;
        for (name, raw) in fields {
            match name.as_str() {
                "max_output_tokens" => {
                    options.max_output_tokens = serde_json::from_str::<f64>(raw.get())
                        .ok()
                        .and_then(safe_integer)
                        .and_then(|n| usize::try_from(n).ok())
                        .ok_or("max_output_tokens must be a non-negative safe integer")?;
                }
                "timeout_seconds" => {
                    if !rustx_bounded_json::exact_json_number(raw.get()) {
                        return Err(
                            "timeout_seconds must be an exactly representable number".into()
                        );
                    }
                    let seconds: Seconds = serde_json::from_str(raw.get())
                        .map_err(|error| format!("timeout_seconds: {error}"))?;
                    if !(1..=2_147_483_647).contains(&seconds.as_millis()) {
                        return Err("timeout_seconds must be between 0.001 and 2147483.647".into());
                    }
                    options.timeout = Some(seconds.duration());
                }
                _ => return Err(format!("unknown @options field `{name}`")),
            }
        }
        if code
            .split_once('\n')
            .is_none_or(|(_, body)| body.trim().is_empty())
        {
            return Err("the @options line must be followed by JavaScript source".into());
        }
    }
    Ok(options)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn safe_integer(n: f64) -> Option<u64> {
    ((0.0..=9_007_199_254_740_991.0).contains(&n) && n.fract() == 0.0).then_some(n as u64)
}

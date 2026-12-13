//! Pi's first-line source directive. Parse before worker admission so the
//! requested time includes startup and a misplaced directive cannot run code.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptOptions {
    pub timeout_ms: Option<u64>,
    pub max_output_tokens: usize,
}

impl Default for ScriptOptions {
    fn default() -> Self {
        Self {
            timeout_ms: None,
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
        let value: Value = serde_json::from_str(json)
            .map_err(|error| format!("invalid @options JSON: {error}"))?;
        let fields = value.as_object().ok_or("@options must be a JSON object")?;
        for (name, value) in fields {
            match name.as_str() {
                "max_output_tokens" => {
                    options.max_output_tokens = safe_integer(value)
                        .and_then(|n| usize::try_from(n).ok())
                        .ok_or("max_output_tokens must be a non-negative safe integer")?;
                }
                "timeout_ms" => {
                    options.timeout_ms = Some(
                        safe_integer(value)
                            .filter(|n| (1..=2_147_483_647).contains(n))
                            .ok_or("timeout_ms must be a positive integer up to 2147483647")?,
                    );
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
fn safe_integer(value: &Value) -> Option<u64> {
    let n = value.as_f64()?;
    ((0.0..=9_007_199_254_740_991.0).contains(&n) && n.fract() == 0.0).then_some(n as u64)
}

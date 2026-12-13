//! The typed model-facing input contract of the native Read tool.

use schemars::JsonSchema;
use serde::Deserialize;

use crate::tools::native::input::decode;

/// The canonical input contract of the Read tool.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ReadInput {
    /// A relative path resolved against the execution cwd, or an absolute
    /// path on the Client filesystem.
    #[schemars(length(min = 1))]
    pub path: String,
    /// The 1-based first logical line. Defaults to 1 and treats zero as 1.
    #[schemars(range(min = 0))]
    pub offset: Option<u64>,
    /// Maximum number of logical lines to select before preview limits apply.
    #[schemars(range(min = 1))]
    pub limit: Option<u64>,
}

impl ReadInput {
    pub(super) fn parse(arguments: &serde_json::Value) -> Result<Self, String> {
        let input: Self = decode(super::NAME, arguments)?;
        if input.path.trim().is_empty() {
            return Err("read requires a non-empty path".into());
        }
        if input.limit == Some(0) {
            return Err("read requires a limit of at least 1".into());
        }
        Ok(input)
    }

    pub(super) fn offset(&self) -> u64 {
        self.offset.unwrap_or(1).max(1)
    }
}

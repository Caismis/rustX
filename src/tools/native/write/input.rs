//! The typed model-facing input contract of the native Write tool.

use schemars::JsonSchema;
use serde::Deserialize;

/// The canonical input contract of the Write tool.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::tools::native) struct WriteInput<'a> {
    /// A relative path resolved against the execution cwd, or an absolute
    /// path on the Client filesystem.
    pub path: &'a str,
    /// Complete UTF-8 text or a sealed text artifact from this conversation.
    #[serde(borrow)]
    pub content: crate::tools::text_input::TextInput<&'a str>,
}

impl<'a> WriteInput<'a> {
    /// Deserializes one canonical Write invocation.
    pub(in crate::tools::native) fn parse(
        arguments: &'a serde_json::Value,
    ) -> Result<Self, String> {
        Self::deserialize(arguments).map_err(|error| format!("invalid write arguments: {error}"))
    }
}

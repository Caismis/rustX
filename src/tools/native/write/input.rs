use schemars::JsonSchema;
use serde::Deserialize;

/// The canonical input contract of the Write tool.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::tools::native) struct WriteInput<'a> {
    /// Client path, absolute or relative to the execution cwd.
    pub path: &'a str,
    /// Complete UTF-8 text or a sealed text artifact from this conversation.
    #[serde(borrow)]
    pub content: crate::tools::text_input::TextInput<&'a str>,
}

impl<'a> WriteInput<'a> {
    pub(in crate::tools::native) fn parse(
        arguments: &'a serde_json::Value,
    ) -> Result<Self, String> {
        Self::deserialize(arguments).map_err(|error| format!("invalid write arguments: {error}"))
    }
}

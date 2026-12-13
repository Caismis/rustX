//! The typed model-facing input contract of the native Edit tool.

use schemars::JsonSchema;
use serde::Deserialize;

use crate::tools::native::input::decode;

/// The canonical input contract of the Edit tool.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct EditInput {
    /// A relative path resolved against the execution cwd, or an absolute
    /// path on the Client filesystem.
    pub path: String,
    /// Replacements matched against one original file snapshot and committed
    /// together as one change.
    #[schemars(length(min = 1))]
    pub edits: Vec<EditReplacement>,
}

/// One text replacement of an [`EditInput`].
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct EditReplacement {
    /// The source text to replace. Exact matching is preferred; when exact
    /// matching fails, the executor applies its documented NFKC-based fuzzy
    /// normalization without guessing between ambiguous candidates.
    #[serde(rename = "oldText")]
    #[schemars(rename = "oldText", length(min = 1))]
    pub old_text: String,
    /// The replacement text — validated here, planned and applied by the
    /// admitted Execution Client from the invocation arguments.
    #[serde(rename = "newText")]
    #[schemars(rename = "newText")]
    #[allow(dead_code)] // schema shape; the Client consumes the raw args
    pub new_text: String,
}

impl EditInput {
    /// Deserializes and semantically validates one canonical Edit invocation.
    pub(super) fn parse(arguments: &serde_json::Value) -> Result<Self, String> {
        let input: Self = decode(super::NAME, arguments)?;
        input.validate()?;
        Ok(input)
    }
    fn validate(&self) -> Result<(), String> {
        if self.edits.is_empty() {
            return Err("edit requires at least one replacement".to_owned());
        }
        if let Some(index) = self
            .edits
            .iter()
            .position(|replacement| replacement.old_text.is_empty())
        {
            return Err(format!(
                "edit requires a non-empty oldText; edits[{index}] is empty"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::EditInput;
    use serde_json::json;

    #[test]
    fn only_canonical_nonempty_replacement_arrays_are_accepted() {
        let edit = json!({"oldText": "a", "newText": ""});
        for invalid in [
            json!({"path":"file", "oldText":"a", "newText":"b"}),
            json!({"path":"file", "edits": edit}),
            json!({"path":"file", "edits": json!([edit]).to_string()}),
            json!({"path":"file", "edits": [edit], "oldText":"a", "newText":"b"}),
            json!({"path":"file", "edits": []}),
            json!({"path":"file", "edits": [{"oldText":"", "newText":"b"}]}),
            json!({"path":"file", "edits": [{"oldText":"a"}]}),
            json!({"path":"file", "edits": [{"oldText":"a", "newText":"", "extra":false}]}),
        ] {
            assert!(EditInput::parse(&invalid).is_err(), "{invalid}");
        }
        assert!(EditInput::parse(&json!({"path":"file", "edits":[edit]})).is_ok());
    }
}

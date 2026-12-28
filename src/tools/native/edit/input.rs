use schemars::JsonSchema;
use serde::Deserialize;

use crate::tools::native::input::decode;

/// The canonical input contract of the Edit tool.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct EditInput {
    /// Client path, absolute or relative to the execution cwd.
    pub path: String,
    /// Disjoint replacements against the original file.
    #[schemars(length(min = 1))]
    pub edits: Vec<EditReplacement>,
}

/// One text replacement of an [`EditInput`].
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct EditReplacement {
    /// Unique match. Exact first, then Unicode and trailing whitespace normalization.
    #[serde(rename = "oldText")]
    #[schemars(rename = "oldText", length(min = 1))]
    pub old_text: String,
    /// Replacement. Empty text deletes the match.
    #[serde(rename = "newText")]
    #[schemars(rename = "newText")]
    #[allow(dead_code)]
    pub new_text: String,
}

impl EditInput {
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

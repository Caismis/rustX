use rustx_transcript::tools::todo::TodoTask;

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct TodoInput {
    /// The entire new list in display order. An empty list clears it.
    pub todos: Vec<TodoTask>,
}

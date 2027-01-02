use std::num::NonZeroU64;

use rustx_execution_protocol::{SearchSpec, save::ConversationId};
use schemars::JsonSchema;
use serde::Deserialize;

use super::input::decode;
use super::registration::{NativeToolRegistration, native_definition};
use super::search::SearchTool;
use rustx_transcript::tools::types::{ToolDefinition, ToolInvocationPolicy};

pub const NAME: &str = "ls";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LsInput {
    /// Directory to list on the Client. Defaults to the execution cwd.
    path: Option<String>,
    /// Maximum number of entries. Defaults to 500.
    #[serde(default = "default_limit")]
    limit: NonZeroU64,
}

fn default_limit() -> NonZeroU64 {
    NonZeroU64::new(500).unwrap()
}

pub(super) fn definition(policy: ToolInvocationPolicy) -> ToolDefinition {
    native_definition::<LsInput>(
        "tool-ls",
        NAME,
        "List one directory, including hidden and ignored entries. Sorts alphabetically without regard to case and adds / to directories. Returns up to 500 entries by default, with a 50 KiB preview.",
        policy,
        serde_json::json!({"type":"string"}),
    )
}

pub(super) fn registration(policy: ToolInvocationPolicy) -> NativeToolRegistration {
    NativeToolRegistration::new(definition(policy), std::sync::Arc::new(SearchTool::Ls))
}

pub(super) fn parse(
    arguments: &serde_json::Value,
    conversation: ConversationId,
) -> Result<(Option<String>, SearchSpec), String> {
    let input: LsInput = decode(NAME, arguments)?;
    Ok((
        input.path,
        SearchSpec::Ls {
            limit: input.limit.get().into(),
            conversation,
        },
    ))
}

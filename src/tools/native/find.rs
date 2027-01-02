use std::num::NonZeroU64;

use rustx_execution_protocol::{SearchSpec, save::ConversationId};
use schemars::JsonSchema;
use serde::Deserialize;

use super::input::decode;
use super::registration::{NativeToolRegistration, native_definition};
use super::search::{SearchTool, validate_glob};
use rustx_transcript::tools::types::{ToolDefinition, ToolInvocationPolicy};

pub const NAME: &str = "find";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FindInput {
    /// Glob such as *.rs for a basename at any depth or src/**/*.rs for a root-relative path.
    pattern: String,
    /// Directory to search on the Client. Defaults to the execution cwd.
    path: Option<String>,
    /// Maximum number of matching entries. Defaults to 1000.
    #[serde(default = "default_limit")]
    limit: NonZeroU64,
}

fn default_limit() -> NonZeroU64 {
    NonZeroU64::new(1000).unwrap()
}

pub(super) fn definition(policy: ToolInvocationPolicy) -> ToolDefinition {
    native_definition::<FindInput>(
        "tool-find",
        NAME,
        "Find files, directories and symlinks by glob, relative to the search directory. Includes hidden entries and respects ignore files. Lowercase patterns ignore case. An uppercase letter makes matching case-sensitive. Returns up to 1000 results by default, with a 50 KiB preview.",
        policy,
        serde_json::json!({"type":"string"}),
    )
}

pub(super) fn registration(policy: ToolInvocationPolicy) -> NativeToolRegistration {
    NativeToolRegistration::new(definition(policy), std::sync::Arc::new(SearchTool::Find))
}

pub(super) fn parse(
    arguments: &serde_json::Value,
    conversation: ConversationId,
) -> Result<(Option<String>, SearchSpec), String> {
    let input: FindInput = decode(NAME, arguments)?;
    validate_glob(&input.pattern)?;
    Ok((
        input.path,
        SearchSpec::Find {
            pattern: input.pattern,
            limit: input.limit.get().into(),
            conversation,
        },
    ))
}

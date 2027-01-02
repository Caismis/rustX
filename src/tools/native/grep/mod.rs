mod published;
pub(super) use published::published;

use std::num::NonZeroU64;

use rustx_execution_protocol::{MAX_SEARCH_BUFFER_BYTES, SearchSpec, save::ConversationId};
use schemars::JsonSchema;
use serde::Deserialize;

use super::input::decode;
use super::registration::{NativeToolRegistration, native_definition};
pub(crate) use super::search::SearchTool::Grep as GrepTool;
use super::search::validate_glob;
use rustx_transcript::tools::types::{ToolDefinition, ToolInvocationPolicy};

pub const NAME: &str = "grep";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct GrepInput {
    /// Search pattern, interpreted as a regular expression by default.
    pattern: String,
    /// Directory or file on the Client. Defaults to the execution cwd.
    path: Option<String>,
    /// Filter files by basename at any depth or by a root-relative slash pattern.
    glob: Option<String>,
    /// Ignore case when matching the pattern. Defaults to false.
    #[serde(default)]
    ignore_case: bool,
    /// Treat the pattern as literal text. Defaults to false.
    #[serde(default)]
    literal: bool,
    /// Surrounding lines to return on each side of a match. Defaults to zero.
    #[serde(default)]
    context: u32,
    /// Maximum number of matching lines, excluding context. Defaults to 100.
    #[serde(default = "default_limit")]
    limit: NonZeroU64,
}

fn default_limit() -> NonZeroU64 {
    NonZeroU64::new(100).unwrap()
}

pub(super) fn definition(policy: ToolInvocationPolicy) -> ToolDefinition {
    native_definition::<GrepInput>(
        "tool-grep",
        NAME,
        "Search file contents for matching lines with paths and line numbers. Includes hidden files and respects ignore files. Defaults to 100 case-sensitive regex matches. The preview shows up to 50 KiB and 500 characters per line.",
        policy,
        serde_json::json!({"type":"string"}),
    )
}

pub(super) fn registration(policy: ToolInvocationPolicy) -> NativeToolRegistration {
    NativeToolRegistration::new(definition(policy), std::sync::Arc::new(GrepTool))
}

pub(super) fn parse(
    arguments: &serde_json::Value,
    conversation: ConversationId,
) -> Result<(Option<String>, SearchSpec), String> {
    let input: GrepInput = decode(NAME, arguments)?;
    if let Some(glob) = &input.glob {
        validate_glob(glob)?;
    }
    grep_regex::RegexMatcherBuilder::new()
        .fixed_strings(input.literal)
        .case_insensitive(input.ignore_case)
        .multi_line(false)
        .size_limit(MAX_SEARCH_BUFFER_BYTES)
        .dfa_size_limit(MAX_SEARCH_BUFFER_BYTES)
        .build(&input.pattern)
        .map_err(|error| format!("invalid pattern: {error}"))?;
    Ok((
        input.path,
        SearchSpec::Grep {
            pattern: input.pattern,
            glob: input.glob,
            literal: input.literal,
            ignore_case: input.ignore_case,
            context: input.context,
            limit: input.limit.get().into(),
            conversation,
        },
    ))
}

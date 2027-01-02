use super::{
    Arc, BTreeMap, ForegroundPolicy, ToolDefinition, ToolExecutionContext, ToolExecutionHandle,
    ToolExecutionPolicy, ToolExecutor, ToolId, ToolInvocation, ToolOrigin, ToolRegistration,
    ToolReplayPolicy, failed_result, json,
};
use crate::tools::native::support::success_json;

pub(crate) const SEARCH_ID: &str = "native.tool_search";

pub(crate) fn search_registration() -> ToolRegistration {
    ToolRegistration::from_parts(
        ToolDefinition {
            id: ToolId::new(SEARCH_ID),
            name: "tool_search".into(),
            output_schema: None,
            description: "Find allowed Code Mode methods by query or namespace. Use exact names in codemode. Lookup grants no access.".into(),
            input_schema: json!({
                "type":"object","additionalProperties":false,
                "properties":{
                    "query":{"type":"string","minLength":1,"maxLength":512,"description":"Exact name or keywords."},
                    "namespace":{"type":"string","minLength":1,"description":"Exact group. Omit for global search."},
                    "limit":{"type":"integer","minimum":1,"maximum":20,"description":"Defaults to 5 hits or 20 for listings."},
                    "offset":{"type":"integer","minimum":0,"description":"Resume at next_offset."}
                },
                "anyOf":[{"required":["query"]},{"required":["namespace"]}]
            }).into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin: ToolOrigin::Builtin,
        },
        Arc::new(Search),
        |arguments| Ok(arguments.clone()),
        ForegroundPolicy::Leaf,
        None,
        BTreeMap::new(),
    )
}

struct Search;

impl ToolExecutor for Search {
    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }

    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let Some(directory) = context.directory else {
                    return failed_result("Tool directory unavailable");
                };
                match directory
                    .search(&invocation.arguments, &context.cancellation)
                    .await
                {
                    Ok(answer) => success_json(answer),
                    Err(error) => failed_result(error.message),
                }
            }),
            cancellation,
        )
    }
}

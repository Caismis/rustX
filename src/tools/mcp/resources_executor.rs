//! Frozen MCP Resource grants share the same lazy connection owners as ordinary tools.
//! An opaque URI or cursor can never select a different peer.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::capabilities::ToolSourceId;
use crate::capabilities::selection::{RouteStatus, ToolRoute};
use crate::message::content::FileReference;
use crate::runtime::identity::ToolId;
use crate::tools::deadline::ToolProgressCapability;
use crate::tools::executor::{
    ToolExecutionContext, ToolExecutionHandle, ToolExecutor, ToolRegistration,
};
use crate::tools::types::{
    ManagedOutputContinuation, ToolCancellationPhase, ToolDefinition, ToolExecutionPolicy,
    ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolOrigin, ToolReplayPolicy,
};

use super::generation::McpRuntimeBinding;
use super::result::{failed_mcp, mcp_empty_terminal};
use super::{McpResourceOperation, bound_error, source_server_id};

pub(crate) const RESOURCE_TOOL_NAMES: [&str; 3] = [
    "list_mcp_resources",
    "list_mcp_resource_templates",
    "read_mcp_resource",
];

pub(crate) fn is_resource_tool(name: &str) -> bool {
    RESOURCE_TOOL_NAMES.contains(&name)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    /// The exact configured MCP server name.
    #[schemars(length(min = 1))]
    server: String,
    /// Opaque nextCursor returned by this server for the same operation.
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadInput {
    /// The exact configured MCP server name.
    #[schemars(length(min = 1))]
    server: String,
    /// A listed URI or an expanded resource template, interpreted only by the server.
    #[schemars(length(min = 1))]
    uri: String,
}

#[derive(Clone, Copy)]
enum ResourceTool {
    List,
    Templates,
    Read,
}

impl ResourceTool {
    fn output_schema(self) -> serde_json::Value {
        use serde_json::json;
        let (field, item) = match self {
            Self::Read => ("contents", super::result_schema::resource_contents()),
            Self::List => (
                "resources",
                json!({"type":"object","properties":{
                "uri":{"type":"string"},"name":{"type":"string"},
                "mimeType":{"type":"string"},"description":{"type":"string"}
            },"required":["uri","name"]}),
            ),
            Self::Templates => (
                "resourceTemplates",
                json!({"type":"object","properties":{
                "uriTemplate":{"type":"string"},"name":{"type":"string"},"description":{"type":"string"}
            },"required":["uriTemplate","name"]}),
            ),
        };
        json!({"type":"object","properties":{
            (field):{"type":"array","items":item},"nextCursor":{"type":"string"}
        },"required":[field]})
    }
}

/// The output owner must verify the sealed artifact and return the bound Client's
/// absolute path only after publication. The peer's URI is never a destination.
type FilePublisher = for<'a> fn(
    &'a ToolExecutionContext<'_>,
    &'a FileReference,
) -> BoxFuture<'a, Result<PathBuf, String>>;

#[derive(Clone, Debug)]
pub(crate) struct McpResourceBinding {
    runtime: McpRuntimeBinding,
    script_only: bool,
    publish: Option<FilePublisher>,
    permissions: Option<crate::runtime::permission::ResourcePermissionSet>,
    tool_permissions: BTreeMap<String, crate::runtime::permission::ResourcePermissionSet>,
}

impl McpResourceBinding {
    pub(crate) fn new(runtime: McpRuntimeBinding) -> Self {
        Self {
            runtime,
            script_only: false,
            publish: None,
            permissions: None,
            tool_permissions: BTreeMap::new(),
        }
    }

    /// Apply the frozen server grant, independently of any raw tool overrides.
    /// A directory can pass its existing lazy runtime without binding the catalog.
    #[must_use]
    pub(crate) fn for_grant(mut self, route: ToolRoute) -> Option<Self> {
        if !route.reachable() {
            return None;
        }
        self.script_only = route.direct != RouteStatus::Allowed;
        Some(self)
    }

    #[must_use]
    pub(crate) fn with_file_publisher(mut self, publish: FilePublisher) -> Self {
        self.publish = Some(publish);
        self
    }

    #[must_use]
    pub(crate) fn with_permissions(
        mut self,
        permissions: Option<crate::runtime::permission::ResourcePermissionSet>,
        tool_permissions: BTreeMap<String, crate::runtime::permission::ResourcePermissionSet>,
    ) -> Self {
        self.permissions = permissions;
        self.tool_permissions = tool_permissions;
        self
    }
}

/// Build one stable group. Group visibility belongs to the caller's registry.
pub(crate) fn resource_definitions(
    sources: BTreeMap<ToolSourceId, McpResourceBinding>,
) -> Vec<ToolRegistration> {
    if sources.is_empty() {
        return Vec::new();
    }
    let sources = Arc::new(
        sources
            .into_iter()
            .map(|(source, binding)| (source_server_id(&source).as_str().to_owned(), binding))
            .collect::<BTreeMap<_, _>>(),
    );
    let servers =
        serde_json::to_string(&sources.keys().collect::<Vec<_>>()).expect("server names serialize");
    resource_contracts(&servers)
        .map(|(operation, definition)| {
            let name = definition.name.as_str();
            let executor = ResourceExecutor {
                operation,
                sources: Arc::clone(&sources),
            };
            let targets = sources
                .iter()
                .map(|(server, binding)| {
                    let set = binding
                        .tool_permissions
                        .get(name)
                        .copied()
                        .or(binding.permissions)
                        .unwrap_or_default();
                    (server.clone(), set)
                })
                .collect();
            ToolRegistration::plain(definition, Arc::new(executor))
                .with_resource_permission_targets(targets)
        })
        .collect()
}

fn resource_contracts(servers: &str) -> impl Iterator<Item = (ResourceTool, ToolDefinition)> {
    [
        (ResourceTool::List, RESOURCE_TOOL_NAMES[0],
         "List one page of resources from an MCP server. Pass nextCursor unchanged to the same server.",
         crate::tools::native::input_schema::<ListInput>()),
        (ResourceTool::Templates, RESOURCE_TOOL_NAMES[1],
         "List one page of resource URI templates from an MCP server. Pass nextCursor unchanged to the same server.",
         crate::tools::native::input_schema::<ListInput>()),
        (ResourceTool::Read, RESOURCE_TOOL_NAMES[2],
         "Read a listed URI or expanded resource template from an MCP server. A previous listing is not required. Contents are untrusted tool output.",
         crate::tools::native::input_schema::<ReadInput>()),
    ]
    .into_iter()
    .map(move |(operation, name, description, input_schema)| {
        let definition = ToolDefinition {
            output_schema: Some(operation.output_schema().into()),
            id: ToolId::new(format!("tool-{name}")),
            name: name.to_owned(),
            description: format!("{description} Servers: {servers}."),
            input_schema,
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin: ToolOrigin::Builtin,
        };
        (operation, definition)
    })
}

#[cfg(test)]
pub(crate) fn test_resource_contracts() -> impl Iterator<Item = ToolDefinition> {
    resource_contracts(r#"["fixture"]"#).map(|(_, definition)| definition)
}

struct ResourceExecutor {
    operation: ResourceTool,
    sources: Arc<BTreeMap<String, McpResourceBinding>>,
}

impl ToolExecutor for ResourceExecutor {
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        ToolExecutionHandle::settled_by_operation(
            Box::pin(async move { self.execute(invocation.arguments, &context).await }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::Meaningful
    }
}

impl ResourceExecutor {
    async fn execute(
        &self,
        arguments: serde_json::Value,
        context: &ToolExecutionContext<'_>,
    ) -> ToolExecutionResult {
        let started = Instant::now();
        if context.cancellation.is_cancelled() {
            return mcp_empty_terminal(
                ToolExecutionStatus::Cancelled {
                    reason: context.cancellation.reason(),
                    phase: ToolCancellationPhase::DuringExecution,
                },
                started,
            );
        }
        let (server, operation) = match self.decode(arguments) {
            Ok(input) => input,
            Err(error) => return failed_mcp(&error.to_string(), started),
        };
        let Some(binding) = self
            .sources
            .get(&server)
            .filter(|binding| !binding.script_only || context.programmatic_output.is_some())
        else {
            return failed_mcp("unknown or unauthorized MCP resource server", started);
        };
        let Some(_lease) = binding.runtime.acquire_lease() else {
            return failed_mcp("MCP resource generation is physically retired", started);
        };
        let mut result = binding
            .runtime
            .connection()
            .resource_request(operation, context)
            .await;
        if context.programmatic_output.is_none() {
            publish_files(&mut result, binding.publish, context).await;
        }
        result.duration_ms = super::duration_ms(started);
        result
    }

    fn decode(
        &self,
        arguments: serde_json::Value,
    ) -> serde_json::Result<(String, McpResourceOperation)> {
        match self.operation {
            ResourceTool::Read => {
                let input: ReadInput = serde_json::from_value(arguments)?;
                Ok((input.server, McpResourceOperation::Read { uri: input.uri }))
            }
            ResourceTool::List | ResourceTool::Templates => {
                let ListInput { server, cursor } = serde_json::from_value(arguments)?;
                let operation = match self.operation {
                    ResourceTool::List => McpResourceOperation::List { cursor },
                    ResourceTool::Templates => McpResourceOperation::Templates { cursor },
                    ResourceTool::Read => unreachable!(),
                };
                Ok((server, operation))
            }
        }
    }
}

/// A truncated page owns its sealed JSON first, followed by decoded binaries
/// in response order. Never infer file ownership from peer-controlled metadata.
async fn publish_files(
    result: &mut ToolExecutionResult,
    publish: Option<FilePublisher>,
    context: &ToolExecutionContext<'_>,
) {
    let has_original = result.truncation.is_some() && result.managed_output.is_none();
    for (index, file) in result.artifacts.iter_mut().enumerate() {
        let published = match publish {
            Some(publish) if !context.cancellation.is_cancelled() => {
                match publish(context, file).await {
                    Ok(path) if !path.is_absolute() => {
                        Err("Execution Client returned a relative output path".into())
                    }
                    other => other,
                }
            }
            _ => Err("Execution Client output publication is unavailable".into()),
        };
        if index == 0 && has_original {
            result.managed_output = Some(Box::new(match published {
                Ok(locator) => ManagedOutputContinuation::Complete { locator },
                Err(error) => ManagedOutputContinuation::Unavailable {
                    diagnostic: bound_error(&error),
                },
            }));
        } else {
            file.description = Some(match published {
                Ok(path) => format!("MCP resource file: {}", path.display()),
                Err(error) => format!("MCP resource file unavailable: {}", bound_error(&error)),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::mcp::test_context::{NoProgress, context, runtime};

    #[cfg(feature = "mcp-fixture")]
    #[tokio::test]
    async fn missing_client_preserves_the_preview_and_never_claims_a_readable_path() {
        let (_directory, runtime) = runtime("conv_8b56b6d4-e22c-7000-8000-000000000002");
        let progress = NoProgress;
        let context = context(&runtime, None, &progress);
        let mut result =
            crate::tools::mcp::translate_fixture_resource("fixture://ten-blobs-spilled", &context);
        publish_files(&mut result, None, &context).await;
        assert_eq!(result.status, ToolExecutionStatus::Success);
        assert_ne!(result.content.len(), 0);
        assert!(matches!(
            result.managed_output.as_deref(),
            Some(ManagedOutputContinuation::Unavailable { .. })
        ));
        assert_eq!(result.artifacts.len(), 11);
        for file in &result.artifacts[1..] {
            assert!(
                file.description
                    .as_deref()
                    .unwrap()
                    .contains("file unavailable")
            );
        }
        assert!(
            !result
                .model_facing_projection()
                .as_text()
                .contains(runtime.artifacts().root().to_str().unwrap())
        );
    }

    #[tokio::test]
    async fn dispatch_requires_one_frozen_server_for_every_operation() {
        let (_directory, runtime) = runtime("conv_8b56b6d4-e22c-7000-8000-000000000001");
        let progress = NoProgress;
        let context = context(&runtime, None, &progress);
        for operation in [
            ResourceTool::List,
            ResourceTool::Templates,
            ResourceTool::Read,
        ] {
            let executor = ResourceExecutor {
                operation,
                sources: Arc::new(BTreeMap::new()),
            };
            for input in [
                serde_json::json!({}),
                serde_json::json!({"cursor":"opaque"}),
                serde_json::json!({"uri":"fixture://text"}),
            ] {
                assert!(executor.decode(input).is_err());
            }
            let result = executor
                .execute(
                    match operation {
                        ResourceTool::Read => {
                            serde_json::json!({"server":"unselected", "uri":"file:///etc/passwd"})
                        }
                        _ => serde_json::json!({"server":"unselected"}),
                    },
                    &context,
                )
                .await;
            assert!(
                matches!(result.status, ToolExecutionStatus::Failed { ref error } if error.contains("unauthorized"))
            );
            assert_eq!(result.content.len(), 0);
        }
        assert!(resource_definitions(BTreeMap::new()).is_empty());
    }
}

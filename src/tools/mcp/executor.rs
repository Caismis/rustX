use std::sync::Arc;
use std::time::Instant;

use sha2::Digest;

use crate::runtime::identity::{McpServerId, ToolId};
use crate::tools::executor::{ToolExecutionContext, ToolExecutor};
use rustx_transcript::tools::deadline::ToolProgressCapability;
use rustx_transcript::tools::types::{
    McpToolAnnotations, PluginToolOrigin, ToolDefinition, ToolInvocation, ToolInvocationPolicy,
    ToolOrigin, ToolReplayPolicy,
};

use super::generation::McpRuntimeBinding;
use super::invocation::McpCallIdentity;
use super::names::PluginAliasTable;
use super::result::{failed_mcp, mcp_empty_terminal};
use super::runtime::McpServerRuntime;
use super::{McpError, connection, identity};

/// A canonicalized MCP tool definition at the adapter boundary.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct CanonicalMcpTool {
    /// Remote model-facing name.
    pub name: String,
    /// Remote description, normalized to a string.
    pub description: String,
    /// Display title supplied by the peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Bounded display metadata supplied by the peer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<rustx_transcript::tools::invocation::McpIcon>,
    /// Server-declared behavior hints for the selected tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<McpToolAnnotations>,
    /// Canonical JSON schema.
    pub input_schema: Arc<serde_json::Value>,
    /// The declared schema of the tool's `structuredContent`, when it has one.
    pub output_schema: Option<Arc<serde_json::Value>>,
    /// UI resource declared by this tool on its own server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_uri: Option<String>,
}

impl CanonicalMcpTool {
    pub(crate) fn programmatic_schema(&self) -> serde_json::Value {
        super::result_schema::envelope(self.output_schema.as_deref())
    }
}

impl TryFrom<rmcp::model::Tool> for CanonicalMcpTool {
    type Error = McpError;

    fn try_from(tool: rmcp::model::Tool) -> Result<Self, Self::Error> {
        let name = tool.name.into_owned();
        if name.is_empty() {
            return Err(McpError::Discovery("MCP tool name is empty".to_owned()));
        }
        let schema = |value| Arc::new(serde_json::Value::Object(Arc::unwrap_or_clone(value)));
        Ok(Self {
            name,
            description: tool
                .description
                .map_or_else(String::new, std::borrow::Cow::into_owned),
            title: super::catalog::display_text(tool.title.as_deref()),
            annotations: tool
                .annotations
                .map(|a| McpToolAnnotations {
                    read_only_hint: a.read_only_hint,
                    destructive_hint: a.destructive_hint,
                    idempotent_hint: a.idempotent_hint,
                    open_world_hint: a.open_world_hint,
                })
                .filter(|a| *a != McpToolAnnotations::default()),
            app_uri: super::apps::resource_uri(tool.meta.as_ref()),
            icons: super::catalog::display_icons(tool.icons.as_deref()),
            input_schema: schema(tool.input_schema),
            output_schema: tool.output_schema.map(schema),
        })
    }
}

/// One canonical executor bound to the exact server runtime captured at
/// capability preparation.
pub struct McpToolExecutor {
    connection: Arc<connection::McpConnection>,
    binding: Option<McpRuntimeBinding>,
    remote_name: String,
    expected: Option<CanonicalMcpTool>,
}

impl McpToolExecutor {
    /// Creates an executor bound to one discovered remote name.
    ///
    /// The caller owns the runtime and closes it itself, so the executor's
    /// connection is *fixed*: it serves exactly this transport and never
    /// establishes a replacement.
    #[must_use]
    pub fn new(runtime: Arc<McpServerRuntime>, remote_name: String) -> Self {
        Self {
            connection: connection::McpConnection::fixed(runtime),
            binding: None,
            remote_name,
            expected: None,
        }
    }

    fn new_owned(binding: McpRuntimeBinding, expected: CanonicalMcpTool) -> Self {
        Self {
            connection: binding.connection().clone(),
            binding: Some(binding),
            remote_name: expected.name.clone(),
            expected: Some(expected),
        }
    }
}

impl ToolExecutor for McpToolExecutor {
    /// Starts one remote `tools/call`.
    ///
    /// # Why the operation *is* the settlement plane
    ///
    /// The whole physical operation — transport resolution, the bounded
    /// reconnect attempt it may perform, dispatch, progress forwarding, the
    /// cancellation path (local HTTP request termination, its release proof,
    /// and the best-effort `notifications/cancelled`), and post-frontier
    /// classification — lives inside the single operation future of
    /// [`ToolExecutionHandle::settled_by_operation`](rustx_host::tools::ToolExecutionHandle::settled_by_operation), and the settlement
    /// plane takes exclusive ownership of that future and drives it to its
    /// terminal end.
    ///
    /// [`ToolExecutionHandle::settled_by_operation`](rustx_host::tools::ToolExecutionHandle::settled_by_operation) is therefore still the
    /// honest abstraction after the Streamable HTTP request lifecycle: it is
    /// correct exactly when "the operation future returned" implies "all
    /// rustX-owned local execution for this invocation is over", and it does
    /// here. This executor spawns no task and owns no process outside that
    /// future. The one local resource a dispatched call *does* own outside
    /// of Rust's stack — the in-flight Streamable HTTP request — is
    /// terminated inside the same future, and the settlement is only
    /// reported once that request's lifecycle state says no local owner
    /// remains:
    ///
    /// - `AwaitingDispatch` — the outbound participant has not reached the
    ///   seam yet, so the release proof is **awaited** and fires when that
    ///   participant arrives and refuses, or when the generation's outbound
    ///   seam ends and it provably never can;
    /// - `DispatchOwned` / `HttpOwned` — the release proof is **awaited**
    ///   before anything is reported, and it fires only after the send
    ///   future, the POST future, or the response body was actually dropped;
    /// - `Released` — every local participant was already terminal.
    ///
    /// The first case is why the claim holds for the *whole* invocation and
    /// not merely for its HTTP half: when this future returns, no rmcp send
    /// future for this request id can still dispatch it, so
    /// `Unconfirmed` keeps its Issue #204 meaning — every rustX-owned local
    /// activity of the invocation is over, and only the remote effect
    /// remains uncertain.
    ///
    /// The invocation's admission guard is a stack local of that same
    /// future. It is deliberately *not* the whole forget point: an entry
    /// whose outbound participant has not decided yet outlives it, because
    /// forgetting such an entry is exactly what let a stale send recreate
    /// uncancelled authority. Nothing is left for a separate settlement
    /// plane to reclaim, so splitting completion from settlement would add a
    /// second ownership plane with nothing in it.
    ///
    /// The executor never chooses a canonical terminal status: it reports
    /// physical outcomes and settlement evidence, and the Agent Loop's
    /// generic lifecycle owns deadlines, cancellation intent, and the
    /// canonical `ToolResult`.
    fn start<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        rustx_host::tools::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let started = Instant::now();
                if invocation.mode == rustx_transcript::tools::types::ToolInvocationMode::Background
                {
                    return pre_dispatch_failure(
                        "MCP tools require foreground execution",
                        &context,
                        started,
                    );
                }
                let lease = self
                    .binding
                    .as_ref()
                    .and_then(McpRuntimeBinding::acquire_lease);
                if self.binding.is_some() && lease.is_none() {
                    return pre_dispatch_failure(
                        "MCP server runtime generation is physically retired",
                        &context,
                        started,
                    );
                }
                let resolved = match &self.expected {
                    Some(expected) => self
                        .connection
                        .validate_tool(expected, &context)
                        .await
                        .map(|(transport, epoch)| (transport, Some(epoch))),
                    None => self
                        .connection
                        .acquire_owned(Some(&context.cancellation))
                        .await
                        .map(|transport| (transport, None)),
                };
                let (generation, catalog_epoch) = match resolved {
                    Ok(generation) => generation,
                    Err(McpError::PhysicalSettlement(reason)) => {
                        if let Some(output) = context.programmatic_output {
                            output.report_terminality_failure(&reason);
                        }
                        return pre_dispatch_failure(&reason, &context, started);
                    }
                    Err(error) => {
                        let facts = self.connection.recent_diagnostic();
                        return pre_dispatch_failure(
                            &format!(
                                "no MCP transport was available to dispatch the call, so it \
                                 never reached the server: {error}; connection history: {facts}"
                            ),
                            &context,
                            started,
                        );
                    }
                };
                generation
                    .runtime()
                    .call(
                        &self.remote_name,
                        &McpCallIdentity {
                            invocation_id: &invocation.id,
                            tool_id: &invocation.tool_id,
                            tool_name: &invocation.tool_name,
                            catalog_epoch,
                            app_uri: self
                                .expected
                                .as_ref()
                                .and_then(|tool| tool.app_uri.as_deref()),
                            origin: context.registered_origin,
                            standalone: self.binding.is_none(),
                        },
                        invocation.arguments,
                        &context,
                        generation.generation(),
                    )
                    .await
            }),
            cancellation,
        )
    }

    // The executor forwards genuine remote MCP progress notifications to
    // `context.progress.report(...)`, so a configured idle-liveness window
    // is honestly informed. It fabricates no heartbeats: a server that sends
    // no progress notifications simply stays bounded by the generic hard
    // deadline.
    fn progress_capability(&self) -> ToolProgressCapability {
        ToolProgressCapability::Meaningful
    }
}

/// Converts one server catalog into canonical registry entries.
#[must_use]
pub fn definitions(
    server_id: &McpServerId,
    policy: ToolInvocationPolicy,
    runtime: &Arc<McpServerRuntime>,
    tools: Vec<CanonicalMcpTool>,
) -> Vec<(ToolDefinition, Arc<dyn ToolExecutor>)> {
    let connection = connection::McpConnection::fixed(runtime.clone());
    tools
        .into_iter()
        .map(|tool| {
            let id = ToolId::new(mcp_tool_id(server_id, &tool.name));
            let definition = ToolDefinition {
                output_schema: Some(tool.programmatic_schema().into()),
                id,
                name: tool.name.clone(),
                description: tool.description,
                input_schema: tool.input_schema,
                execution_policy: policy.execution,
                replay_policy: ToolReplayPolicy::Never,
                origin: ToolOrigin::Mcp {
                    server_id: server_id.clone(),
                    source: None,
                    annotations: tool.annotations,
                    plugin: None,
                },
            };
            (
                definition,
                Arc::new(McpToolExecutor {
                    connection: connection.clone(),
                    binding: None,
                    remote_name: tool.name,
                    expected: None,
                }) as Arc<dyn ToolExecutor>,
            )
        })
        .collect()
}

pub(crate) fn definitions_owned(
    server_id: &McpServerId,
    policy: ToolInvocationPolicy,
    binding: &McpRuntimeBinding,
    tools: Vec<CanonicalMcpTool>,
    origin: Option<&super::PluginServerOrigin>,
    aliases: Option<&PluginAliasTable>,
) -> Vec<(ToolDefinition, Arc<dyn ToolExecutor>)> {
    tools
        .into_iter()
        .map(|tool| {
            let executor = Arc::new(McpToolExecutor::new_owned(binding.clone(), tool.clone()));
            let id = ToolId::new(mcp_tool_id(server_id, &tool.name));
            let exposed = aliases
                .and_then(|table| table.get(&(server_id.clone(), tool.name.clone())))
                .cloned()
                .unwrap_or_else(|| tool.name.clone());
            let definition = ToolDefinition {
                output_schema: Some(tool.programmatic_schema().into()),
                id,
                name: exposed,
                description: tool.description,
                input_schema: tool.input_schema,
                execution_policy: policy.execution,
                replay_policy: ToolReplayPolicy::Never,
                origin: ToolOrigin::Mcp {
                    server_id: server_id.clone(),
                    source: None,
                    annotations: tool.annotations,
                    plugin: origin.map(|origin| {
                        Box::new(PluginToolOrigin {
                            managed_python: false,
                            provenance: origin.provenance.clone(),
                            raw_server: origin.raw_server.clone(),
                            raw_tool: tool.name.clone(),
                        })
                    }),
                },
            };
            (definition, executor as Arc<dyn ToolExecutor>)
        })
        .collect()
}

pub(crate) fn with_binding_permissions(
    mut definition: rustx_transcript::tools::types::ToolDefinition,
    executor: std::sync::Arc<dyn crate::tools::executor::ToolExecutor>,
    binding: &super::McpServerBinding,
) -> crate::tools::executor::ToolRegistration {
    if binding.credentials.workspace_source
        && matches!(
            binding.transport,
            super::McpTransportConfig::StreamableHttp { .. }
        )
        && let ToolOrigin::Mcp { source, .. } = &mut definition.origin
    {
        *source = Some("workspace".to_owned());
    }
    if let ToolOrigin::Mcp {
        plugin: Some(origin),
        ..
    } = &mut definition.origin
    {
        origin.managed_python =
            matches!(binding.transport, super::McpTransportConfig::PluginPython);
    }
    let remote_name = definition.source_local_name().to_owned();
    let mut registration = crate::tools::executor::ToolRegistration::plain(definition, executor);
    if let Some(set) = binding.method_permissions(&remote_name) {
        registration = registration.with_resource_permissions(set);
    }
    registration
}

/// Generates a stable, length-prefixed MCP logical tool identity.
#[must_use]
pub fn mcp_tool_id(server_id: &McpServerId, remote_name: &str) -> String {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"rustx:mcp-tool-id:v1\0");
    append_length_prefixed(&mut bytes, server_id.as_str().as_bytes());
    append_length_prefixed(&mut bytes, remote_name.as_bytes());
    let digest = sha2::Sha256::digest(bytes);
    format!("mcp:sha256:{}", hex_digest(&digest))
}

fn append_length_prefixed(target: &mut Vec<u8>, bytes: &[u8]) {
    target.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    target.extend_from_slice(bytes);
}

fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

/// Physical MCP-compatible binding key, derived from typed source provenance at
/// the materialization boundary. Python remains owned by its preparation store.
#[must_use]
pub fn source_server_id(
    source: &rustx_declarations::capabilities::source::ToolSourceId,
) -> McpServerId {
    match source {
        rustx_declarations::capabilities::source::ToolSourceId::Mcp(id) => id.clone(),
        rustx_declarations::capabilities::source::ToolSourceId::ManagedPython(package) => {
            crate::tools::python::python_server_id(package)
        }
    }
}

/// Freeze the canonical materializer identity without making callers interpret
/// a transport namespace as capability provenance.
#[must_use]
pub fn source_tool_identity(
    source: &rustx_declarations::capabilities::source::ToolSourceId,
    definition: &ToolDefinition,
) -> crate::runtime::identity::SourceToolIdentity {
    identity::mcp_tool_identity(
        &source_server_id(source),
        definition.source_local_name(),
        &definition.description,
        &definition.input_schema,
        definition.output_schema.as_deref(),
        definition.execution_policy,
        match definition.origin {
            ToolOrigin::Mcp { annotations, .. } => annotations,
            _ => None,
        },
    )
}

pub(crate) fn definitions_owned_for_source(
    source: &rustx_declarations::capabilities::source::ToolSourceId,
    server_id: &McpServerId,
    policy: ToolInvocationPolicy,
    binding: &McpRuntimeBinding,
    tools: Vec<CanonicalMcpTool>,
    origin: Option<&super::PluginServerOrigin>,
    aliases: Option<&PluginAliasTable>,
) -> Vec<(ToolDefinition, Arc<dyn ToolExecutor>)> {
    definitions_owned(server_id, policy, binding, tools, origin, aliases)
        .into_iter()
        .map(|(mut definition, executor)| {
            match source {
                rustx_declarations::capabilities::source::ToolSourceId::Mcp(id) => {
                    if let ToolOrigin::Mcp { server_id, .. } = &mut definition.origin {
                        server_id.clone_from(id);
                    }
                }
                rustx_declarations::capabilities::source::ToolSourceId::ManagedPython(package) => {
                    definition.origin = ToolOrigin::ManagedPython {
                        package: package.clone(),
                    };
                }
            }
            (definition, executor)
        })
        .collect()
}

fn pre_dispatch_failure(
    message: &str,
    context: &ToolExecutionContext<'_>,
    started: Instant,
) -> rustx_transcript::tools::types::ToolExecutionResult {
    if context.cancellation.is_cancelled() {
        mcp_empty_terminal(
            rustx_transcript::tools::types::ToolExecutionStatus::Cancelled {
                reason: context.cancellation.reason(),
                phase: rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
            },
            started,
        )
    } else {
        failed_mcp(message, started)
    }
}

#[cfg(test)]
mod tests {
    use super::mcp_tool_id;
    use crate::runtime::identity::McpServerId;

    #[test]
    fn mcp_tool_ids_are_length_prefixed_and_stable() {
        let first = mcp_tool_id(&McpServerId::new("a"), "b");
        assert_eq!(first, mcp_tool_id(&McpServerId::new("a"), "b"));
        assert_ne!(first, mcp_tool_id(&McpServerId::new("ab"), ""));
        assert!(first.starts_with("mcp:sha256:"));
    }
}

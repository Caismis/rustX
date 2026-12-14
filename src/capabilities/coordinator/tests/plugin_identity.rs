//! Two plugin registrations that publish identical raw server and tool names
//! must coexist: distinct registration identities, distinct `ToolId`s, and one
//! raw remote name on every routing and permission seam.

#[path = "mcp_routes.rs"]
mod mcp_routes;

use std::collections::BTreeMap;
use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, DiscoverResult,
    ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler};

use super::{
    CapabilityCoordinator, CapabilityCoordinatorConfig, CapabilityResourceInputs,
    RuntimeCapabilityPublication,
};
use crate::capabilities::selected::{SelectedCapabilityPlan, SelectedSourceTool};
use crate::capabilities::{AgentActivation, ToolSourceId};
use crate::plugins::{
    PluginBindingKey, PluginMcpTransport, PluginProvenance, PluginRef, PluginRelease,
    PluginSourceId, PluginSourceScope,
};
use crate::runtime::CancellationSignal;
use crate::runtime::identity::{ConversationId, McpServerId, ToolCallId};
use crate::runtime::types::{CancellationReason, ConversationLifecycle};
use crate::tools::environment::ToolEnvironment;
use crate::tools::executor::{ProgressReporter, ToolExecutionContext, ToolRegistry};
use crate::tools::mcp::{McpServerBinding, McpTransportConfig};
use crate::tools::workspace::Workspace;

const RAW_SERVER: &str = "tools";
const RAW_TOOL: &str = "search";
const RESERVED_RAW_TOOL: &str = "workflow_output";

#[derive(Clone)]
struct Peer {
    tool_name: String,
    calls: Arc<std::sync::Mutex<Vec<String>>>,
}

impl ServerHandler for Peer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    fn supported_protocol_versions(&self) -> std::borrow::Cow<'static, [ProtocolVersion]> {
        std::borrow::Cow::Owned(vec![ProtocolVersion::V_2026_07_28])
    }

    fn discover(
        &self,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<DiscoverResult, rmcp::ErrorData>> + Send {
        std::future::ready(Ok(DiscoverResult::from_server_info(
            vec![ProtocolVersion::V_2026_07_28],
            self.get_info(),
        )))
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListToolsResult, rmcp::ErrorData>> + Send {
        let tool_name = self.tool_name.clone();
        async move {
            Ok(ListToolsResult {
                tools: vec![crate::tools::mcp::fixture::fixture_tool_named(&tool_name)],
                ..Default::default()
            })
        }
    }
    fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<CallToolResponse, rmcp::ErrorData>> + Send {
        let expected = self.tool_name.clone();
        let calls = self.calls.clone();
        async move {
            let name = request.name.into_owned();
            calls.lock().unwrap().push(name.clone());
            if name != expected {
                return Err(rmcp::ErrorData::method_not_found::<
                    rmcp::model::CallToolRequestMethod,
                >());
            }
            Ok(CallToolResult::success(vec![ContentBlock::text(format!("called {name}"))]).into())
        }
    }
}

pub(crate) struct PeerServer {
    endpoint: String,
    calls: Arc<std::sync::Mutex<Vec<String>>>,
    literal_headers: Arc<std::sync::Mutex<Vec<String>>>,
    cancellation: tokio_util::sync::CancellationToken,
    server: tokio::task::JoinHandle<()>,
}

impl PeerServer {
    async fn start(tool_name: &str) -> Self {
        use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService,
        };
        let cancellation = tokio_util::sync::CancellationToken::new();
        let mut config = StreamableHttpServerConfig::default();
        config.cancellation_token = cancellation.child_token();
        config.sse_keep_alive = None;
        let tool_name = tool_name.to_owned();
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let peer_calls = calls.clone();
        let service = StreamableHttpService::<Peer, LocalSessionManager>::new(
            move || {
                Ok(Peer {
                    tool_name: tool_name.clone(),
                    calls: peer_calls.clone(),
                })
            },
            Arc::default(),
            config,
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fixture listener");
        let address = listener.local_addr().unwrap();
        let literal_headers = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = literal_headers.clone();
        let router =
            axum::Router::new()
                .nest_service("/mcp", service)
                .layer(axum::middleware::from_fn(
                    move |request: axum::extract::Request, next: axum::middleware::Next| {
                        if let Some(value) = request.headers().get("x-plugin-fixture") {
                            seen.lock()
                                .unwrap()
                                .push(value.to_str().unwrap().to_owned());
                        }
                        next.run(request)
                    },
                ));
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            endpoint: format!("http://{address}/mcp"),
            calls,
            literal_headers,
            cancellation,
            server,
        }
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Drop for PeerServer {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.server.abort();
    }
}

fn provenance(plugin: &str) -> PluginProvenance {
    let binding = PluginBindingKey::try_from(plugin.to_owned()).unwrap();
    PluginProvenance {
        binding: binding.clone(),
        reference: PluginRef {
            source: PluginSourceId {
                scope: PluginSourceScope::User,
                authority: "authority".to_owned(),
                binding,
            },
            name: plugin.to_owned(),
            release: PluginRelease::Version("1.0.0".to_owned()),
            refresh: None,
        },
    }
}

/// One generated registration whose raw server name is identical for every
/// plugin.
fn plugin_binding(plugin: &str, endpoint: &str) -> (McpServerId, McpServerBinding) {
    let id = crate::tools::mcp::plugin_registration(plugin, RAW_SERVER);
    let provenance = provenance(plugin);
    let cache_key = crate::plugins::PluginCacheKey::for_binding(&provenance.reference, "test");
    let binding = McpServerBinding::from_plugin(
        crate::tools::mcp::PluginServerOrigin {
            provenance,
            cache_key: cache_key.storage_key(),
            raw_server: RAW_SERVER.to_owned(),
            reference: None,
            retained: None,
        },
        &PluginMcpTransport::StreamableHttp {
            url: endpoint.to_owned(),
            headers: BTreeMap::new(),
        },
        &crate::local_runtime::plugin_resources::PluginMcpPolicy::default(),
    );
    (id, binding)
}

/// The same physical endpoint registered as an ordinary native server.
fn native_binding(endpoint: &str) -> McpServerBinding {
    McpServerBinding {
        credentials: crate::credentials::SourceCredentials::default(),
        transport: McpTransportConfig::StreamableHttp {
            endpoint: endpoint.to_owned(),
            headers: BTreeMap::new(),
        },
        policy: crate::tools::types::ToolInvocationPolicy::default(),
        permissions: None,
        tool_permissions: BTreeMap::new(),
        plugin: None,
    }
}

fn inputs(
    workspace: &Workspace,
    servers: &[(McpServerId, McpServerBinding)],
) -> CapabilityResourceInputs {
    let sources: std::collections::BTreeSet<ToolSourceId> = servers
        .iter()
        .map(|(id, _)| ToolSourceId::Mcp(id.clone()))
        .collect();
    let mut activation = AgentActivation::default();
    activation.profile.tools.sources = servers
        .iter()
        .map(|(id, _)| {
            (
                ToolSourceId::Mcp(id.clone()),
                crate::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
            )
        })
        .collect();
    CapabilityResourceInputs {
        source_demand: crate::capabilities::source::ToolSourceDemand::new(
            sources,
            crate::runtime::resources::ManagedPythonCatalog::default(),
        ),
        base_tool_registry: Arc::new(ToolRegistry::new()),
        agent_activation: activation,
        skill_discovery: crate::skills::SkillDiscoveryConfig::workspace_root(
            workspace.root().join(".agents/skills"),
        ),
        mcp_servers: servers.iter().cloned().collect(),
        base_environment: ToolEnvironment::new(),
    }
}

fn build_coordinator(
    dir: &tempfile::TempDir,
    servers: &[(McpServerId, McpServerBinding)],
) -> (
    CapabilityCoordinator,
    CapabilityResourceInputs,
    RuntimeCapabilityPublication,
) {
    let workspace_root = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).unwrap();
    let workspace = Workspace::new(&workspace_root).unwrap();
    let resource_inputs = inputs(&workspace, servers);
    let coordinator = CapabilityCoordinator::new(CapabilityCoordinatorConfig {
        source_demand: resource_inputs.source_demand.clone(),
        conversation_id: ConversationId::new("conv_2a0f1a1e-6a51-7c9e-9a0e-2c7f0f5a1b77"),
        workspace: workspace.clone(),
        base_tool_registry: Arc::new(ToolRegistry::new()),
        extension_tools: crate::extensions::ExtensionToolPlane::none(),
        agent_activation: resource_inputs.agent_activation.clone(),
        skill_discovery: resource_inputs.skill_discovery.clone(),
        mcp_servers: resource_inputs.mcp_servers.clone(),
        base_environment: ToolEnvironment::new(),
        environment_store_root: dir.path().join("environments"),
    })
    .unwrap();
    let lifecycle = ConversationLifecycle::new();
    let publication = coordinator.claim_conversation_runtime(&lifecycle).unwrap();
    assert!(lifecycle.activate());
    (coordinator, resource_inputs, publication)
}

pub(crate) async fn prepare_workflow_plugin(
    dir: &tempfile::TempDir,
) -> (PeerServer, super::PreparedCapabilityCandidate) {
    let peer = PeerServer::start(RAW_TOOL).await;
    let (coordinator, inputs, _) = build_coordinator(dir, &[plugin_binding("cad", &peer.endpoint)]);
    let candidate = coordinator
        .prepare_captured_inputs(inputs, empty_discovery(), &CancellationSignal::new())
        .await
        .unwrap();
    (peer, candidate)
}

#[tokio::test]
async fn plug641_p3_http_literal_preparation_and_direct_policy_refusal() {
    let peer = PeerServer::start(RAW_TOOL).await;
    let (user_id, mut user) = plugin_binding("server-user", &peer.endpoint);
    let McpTransportConfig::StreamableHttp { headers, .. } = &mut user.transport else {
        unreachable!();
    };
    headers.insert(
        "x-plugin-fixture".into(),
        "${PLUGIN_ROOT}:${env.TEST_KEY}".into(),
    );
    let (workspace_id, workspace) = plugin_binding("client-workspace", &peer.endpoint);
    let dir = tempfile::tempdir().unwrap();
    let (coordinator, mut input, publication) = build_coordinator(
        &dir,
        &[(user_id.clone(), user), (workspace_id.clone(), workspace)],
    );
    let signal = CancellationSignal::new();
    let initial = coordinator
        .prepare_captured_inputs(input.clone(), empty_discovery(), &signal)
        .await
        .unwrap();
    assert!(matches!(
        initial
            .availability()
            .get(&ToolSourceId::Mcp(workspace_id.clone())),
        Some(crate::capabilities::CapabilitySourceState::Ready)
    ));
    let original = coordinator.commit_runtime(&publication, initial).unwrap();
    input
        .mcp_servers
        .get_mut(&workspace_id)
        .unwrap()
        .plugin
        .as_mut()
        .unwrap()
        .provenance
        .reference
        .source
        .scope = PluginSourceScope::Workspace;
    let outcome = coordinator
        .prepare_captured_inputs(input, empty_discovery(), &signal)
        .await;
    assert!(
        matches!(outcome, Err(super::CapabilityPreparationError::ToolActivation(reason))
        if reason.contains(workspace_id.as_str()) && reason.contains("denied by Workspace network policy"))
    );
    assert!(Arc::ptr_eq(
        &original.snapshot,
        &coordinator.current_snapshot()
    ));
    let received = peer.literal_headers.lock().unwrap().clone();
    assert_ne!(received, [] as [String; 0]);
    assert!(
        received
            .iter()
            .all(|value| value == "${PLUGIN_ROOT}:${env.TEST_KEY}")
    );
    assert_eq!(coordinator.pending_mcp_retirements(), 0);
}

fn empty_discovery() -> crate::skills::SkillDiscoveryOutcome {
    crate::skills::SkillDiscovery::with_config(crate::skills::SkillDiscoveryConfig {
        automatic: Vec::new(),
    })
    .discover()
}

fn plugin_registrations(
    candidate: &super::PreparedCapabilityCandidate,
) -> Vec<crate::tools::executor::ToolRegistration> {
    candidate
        .available_tools()
        .registrations()
        .iter()
        .filter(|entry| {
            matches!(
                entry.definition.origin,
                crate::tools::types::ToolOrigin::Mcp {
                    plugin: Some(_),
                    ..
                }
            )
        })
        .cloned()
        .collect()
}

struct NoProgress;

impl ProgressReporter for NoProgress {
    fn report(&self, _progress: crate::tools::types::ToolProgress) {}
}

async fn call(
    registration: &crate::tools::executor::ToolRegistration,
    runtime: &crate::tools::runtime::ConversationToolRuntime,
    progress: &NoProgress,
    call_id: &str,
) {
    let definition = &registration.definition;
    let context = ToolExecutionContext::new(
        runtime.conversation_id(),
        None,
        crate::runtime::ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::UserRequested,
        ),
        runtime.workspace(),
        progress,
        runtime.artifacts(),
        runtime.tool_output(),
        runtime.environment(),
    );
    let invocation = crate::tools::types::ToolInvocation {
        id: crate::tools::types::ToolInvocationId::Agent {
            call_id: ToolCallId::new(call_id),
        },
        tool_id: definition.id.clone(),
        tool_name: definition.name.clone(),
        mode: crate::tools::types::ToolInvocationMode::Foreground,
        arguments: serde_json::json!({}),
    };
    let result = registration
        .executor
        .start(invocation, context)
        .completion
        .await;
    assert!(
        matches!(
            result.status,
            crate::tools::types::ToolExecutionStatus::Success
        ),
        "the exposed alias must execute its raw remote tool: {result:?}"
    );
}

/// Two plugins declaring the same raw server and tool name keep separate
/// registration identities, separate `ToolId`s and one shared raw remote name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p2_same_raw_tools_have_distinct_ids_and_remote_calls() {
    let dir = tempfile::tempdir().unwrap();
    let cad = PeerServer::start(RAW_TOOL).await;
    let docs = PeerServer::start(RAW_TOOL).await;
    let servers = vec![
        plugin_binding("cad", &cad.endpoint),
        plugin_binding("docs", &docs.endpoint),
    ];
    let (coordinator, resource_inputs, _) = build_coordinator(&dir, &servers);
    let candidate = coordinator
        .prepare_captured_inputs(
            resource_inputs,
            empty_discovery(),
            &CancellationSignal::new(),
        )
        .await
        .expect("both plugin registrations prepare");
    let registrations = plugin_registrations(&candidate);
    assert_eq!(registrations.len(), 2, "both plugins are registered");
    for registration in &registrations {
        assert_eq!(
            registration.definition.source_local_name(),
            RAW_TOOL,
            "routing and exact permissions keep the raw remote name"
        );
    }
    let mut ids: Vec<_> = registrations
        .iter()
        .map(|entry| entry.definition.id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 2, "identical raw names keep distinct ToolIds");
    let mut exposed: Vec<_> = registrations
        .iter()
        .map(|entry| entry.definition.name.clone())
        .collect();
    exposed.sort();
    assert_eq!(
        exposed,
        ["mcp__cad__tools__search", "mcp__docs__tools__search"],
        "each plugin keeps its own unsuffixed exposed name"
    );

    let execution_workspace = dir.path().join("execution-workspace");
    std::fs::create_dir(&execution_workspace).unwrap();
    let runtime = crate::tools::runtime::ConversationToolRuntime::new(
        ConversationId::new("conv_2a0f1a1e-6a51-7c9e-9a0e-2c7f0f5a1b77"),
        execution_workspace,
        dir.path().join("execution-artifacts"),
    )
    .unwrap();
    let progress = NoProgress;
    for (index, registration) in registrations.iter().enumerate() {
        call(registration, &runtime, &progress, &format!("call-{index}")).await;
    }
    assert_eq!(cad.calls(), [RAW_TOOL]);
    assert_eq!(docs.calls(), [RAW_TOOL]);
    candidate.retire_uncommitted().await;
}

/// A child verifies the raw remote contract against the peer and installs the
/// parent's frozen exposed name, even when the colliding sibling that produced
/// that alias is absent from the child.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p2_child_verifies_remote_contract_and_freezes_parent_alias() {
    let dir = tempfile::tempdir().unwrap();
    let cad = PeerServer::start(RAW_TOOL).await;
    let servers = vec![plugin_binding("cad", &cad.endpoint)];
    let (coordinator, _, _) = build_coordinator(&dir, &servers);
    let (cad_id, cad_binding) = servers[0].clone();
    let tool = crate::tools::mcp::fixture::fixture_tool_named(RAW_TOOL);
    let identity = crate::tools::mcp::identity::mcp_tool_identity(
        &cad_id,
        RAW_TOOL,
        tool.description.as_deref().unwrap_or_default(),
        &serde_json::Value::Object((*tool.input_schema).clone()),
        Some(
            &crate::tools::mcp::CanonicalMcpTool::try_from(tool.clone())
                .unwrap()
                .programmatic_schema(),
        ),
        cad_binding.policy.execution,
    );
    // The parent allocated this suffixed alias while a colliding sibling was
    // present; the child is given only `cad` and must still publish it.
    let frozen_alias = "mcp__cad__tools__search__0123456789".to_owned();
    let plan = SelectedCapabilityPlan {
        resource_sources: std::collections::BTreeSet::new(),
        routes: crate::capabilities::selection::ToolRouteProjection::default(),
        source_tools: vec![SelectedSourceTool {
            source_id: ToolSourceId::Mcp(cad_id.clone()),
            raw_name: RAW_TOOL.to_owned(),
            exposed_name: frozen_alias.clone(),
            identity: identity.clone(),
        }],
    };
    let candidate = coordinator
        .prepare_selected_candidate(&plan, &CancellationSignal::new())
        .await
        .expect("the child materializes its one selected plugin tool");
    let registrations = plugin_registrations(&candidate);
    assert_eq!(registrations.len(), 1);
    assert_eq!(registrations[0].definition.name, frozen_alias);
    assert_eq!(registrations[0].definition.source_local_name(), RAW_TOOL);

    // The same selection with a contract the peer does not publish is refused
    // rather than silently substituted.
    let mut forged = plan.clone();
    forged.source_tools[0].identity = crate::tools::mcp::identity::mcp_tool_identity(
        &cad_id,
        RAW_TOOL,
        "a different remote contract",
        &serde_json::Value::Object((*tool.input_schema).clone()),
        Some(
            &crate::tools::mcp::CanonicalMcpTool::try_from(tool.clone())
                .unwrap()
                .programmatic_schema(),
        ),
        cad_binding.policy.execution,
    );
    let error = coordinator
        .prepare_selected_candidate(&forged, &CancellationSignal::new())
        .await
        .expect_err("a forged remote contract cannot materialize");
    assert!(matches!(
        error,
        crate::capabilities::CapabilityPreparationError::SelectedMaterialization(
            crate::capabilities::selected::SelectedMaterializationError::SourceIdentityMismatch { .. }
        )
    ));
}

/// A plugin server may publish a raw name the model-facing namespace reserves.
/// Its raw declaration stays valid, the exposed alias is what the provider
/// sees, and the native reserved-name rule is unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p2_reserved_raw_name_routes_through_safe_alias() {
    let dir = tempfile::tempdir().unwrap();
    let peer = PeerServer::start(RESERVED_RAW_TOOL).await;
    let (plugin_id, binding) = plugin_binding("cad", &peer.endpoint);
    let (coordinator, resource_inputs, _) =
        build_coordinator(&dir, &[(plugin_id.clone(), binding.clone())]);
    let candidate = coordinator
        .prepare_captured_inputs(
            resource_inputs,
            empty_discovery(),
            &CancellationSignal::new(),
        )
        .await
        .expect("a plugin raw name may use the reserved model-facing spelling");
    let registrations = plugin_registrations(&candidate);
    assert_eq!(registrations.len(), 1);
    assert_eq!(
        registrations[0].definition.source_local_name(),
        RESERVED_RAW_TOOL,
        "the raw name remains the routing and permission identity"
    );
    assert_eq!(
        registrations[0].definition.name, "mcp__cad__tools__workflow_output",
        "the model sees the sanitized alias, never the reserved raw name"
    );

    // The same peer registered natively is still refused by the unchanged
    // native reserved-name rule.
    let native = McpServerId::new("native-tools");
    let (native_coordinator, native_inputs, _) =
        build_coordinator(&dir, &[(native, native_binding(&peer.endpoint))]);
    let outcome = native_coordinator
        .prepare_captured_inputs(native_inputs, empty_discovery(), &CancellationSignal::new())
        .await;
    assert!(
        matches!(outcome, Err(super::CapabilityPreparationError::ToolActivation(reason))
        if reason.contains("native-tools") && reason.contains("workflow_output")
            && reason.contains("reserved for Workflow Agent terminalization"))
    );
    assert_eq!(
        native_coordinator
            .current_snapshot()
            .available_tools()
            .tools(),
        []
    );
}

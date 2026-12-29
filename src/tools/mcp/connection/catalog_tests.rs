mod redaction;

use super::*;
use crate::runtime::identity::{ConversationId, ToolCallId};
use crate::tools::executor::{ProgressReporter, ToolExecutionContext};
use crate::tools::mcp::{
    CanonicalMcpTool, McpRuntimeGeneration, McpRuntimeRetirementRegistry, McpTransportConfig,
};
use crate::tools::runtime::ConversationToolRuntime;
use crate::tools::types::{ToolInvocation, ToolInvocationId, ToolInvocationMode};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, DiscoverResult, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::watch;

struct Silent;
impl ProgressReporter for Silent {
    fn report(&self, _: crate::tools::types::ToolProgress) {}
}

#[derive(Clone)]
struct Peer {
    hook_reply: Arc<Mutex<Option<serde_json::Value>>>,
    tool: Arc<Mutex<Tool>>,
    lists: watch::Sender<usize>,
    release: watch::Sender<bool>,
    calls: Arc<AtomicUsize>,
    reads: Arc<AtomicUsize>,
    handshakes: Arc<AtomicUsize>,
    fail: Arc<std::sync::atomic::AtomicBool>,
    duplicate: Arc<std::sync::atomic::AtomicBool>,
}

impl ServerHandler for Peer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
    }
    fn discover(
        &self,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<DiscoverResult, rmcp::ErrorData>> {
        self.handshakes.fetch_add(1, Ordering::SeqCst);
        std::future::ready(Ok(DiscoverResult::from_server_info(
            crate::tools::mcp::supported_protocol_versions(),
            self.get_info(),
        )))
    }
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        let tool = self.tool.lock().unwrap().clone();
        self.lists.send_modify(|count| *count += 1);
        let mut release = self.release.subscribe();
        tokio::select! {
            _ = release.wait_for(|released| *released) => {},
            () = context.ct.cancelled() => return Err(rmcp::ErrorData::internal_error("request cancelled", None)),
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(rmcp::ErrorData::internal_error(
                "fresh listing failed",
                None,
            ));
        }
        let mut tools = vec![tool];
        if self.duplicate.load(Ordering::SeqCst) {
            let mut duplicate = tools[0].clone();
            duplicate.description = Some("ambiguous duplicate".into());
            tools.push(duplicate);
        }
        Ok(ListToolsResult {
            tools,
            ttl_ms: Some(3_600_000),
            ..Default::default()
        })
    }
    fn read_resource(
        &self,
        request: rmcp::model::ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<rmcp::model::ReadResourceResponse, rmcp::ErrorData>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let content = rmcp::model::ResourceContents::text("<h1>App</h1>", request.uri)
            .with_mime_type("text/html;profile=mcp-app");
        std::future::ready(Ok(
            rmcp::model::ReadResourceResult::new(vec![content]).into()
        ))
    }
    fn call_tool(
        &self,
        _request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CallToolResponse, rmcp::ErrorData>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut result = CallToolResult::success(vec![]);
        result
            .structured_content
            .clone_from(&self.hook_reply.lock().unwrap());
        std::future::ready(Ok(result.into()))
    }
}

struct Fixture {
    peer: Peer,
    binding: McpServerBinding,
    server: tokio::task::JoinHandle<()>,
    shutdown: tokio_util::sync::CancellationToken,
    _temp: tempfile::TempDir,
    tools: ConversationToolRuntime,
    invocation: ToolInvocationId,
    app_resources: Option<crate::runtime::permission::ResourcePermissionValue>,
}

impl Fixture {
    async fn new() -> Self {
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };
        let peer = Peer {
            hook_reply: Arc::default(),
            tool: Arc::new(Mutex::new(tool("string"))),
            lists: watch::channel(0).0,
            release: watch::channel(true).0,
            calls: Arc::default(),
            reads: Arc::default(),
            handshakes: Arc::default(),
            fail: Arc::default(),
            duplicate: Arc::default(),
        };
        let shutdown = tokio_util::sync::CancellationToken::new();
        let mut config = StreamableHttpServerConfig::default();
        config.cancellation_token = shutdown.child_token();
        config.sse_keep_alive = None;
        let handler = peer.clone();
        let service = StreamableHttpService::<Peer, LocalSessionManager>::new(
            move || Ok(handler.clone()),
            Arc::default(),
            config,
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().nest_service("/mcp", service))
                .await
                .unwrap();
        });
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let tools = ConversationToolRuntime::new(
            ConversationId::new("conv_14dafca7-8c38-7c20-8ac1-caa3300d9cab"),
            workspace,
            temp.path().join("artifacts"),
        )
        .unwrap();
        Self {
            invocation: ToolInvocationId::Agent {
                call_id: ToolCallId::new("catalog-call"),
            },
            app_resources: None,
            peer,
            binding: McpServerBinding {
                credentials: crate::credentials::SourceCredentials::default(),
                transport: McpTransportConfig::StreamableHttp {
                    endpoint: format!("http://{address}/mcp"),
                    headers: std::collections::BTreeMap::default(),
                },
                policy: crate::tools::types::ToolInvocationPolicy::default(),
                permissions: None,
                selection: None,
                resources: true,
                paused: false,
                tool_permissions: std::collections::BTreeMap::new(),
                plugin: None,
            },
            server,
            shutdown,
            _temp: temp,
            tools,
        }
    }
    fn connection(&self) -> Arc<McpConnection> {
        McpConnection::lazy(
            McpServerId::new("catalog-test"),
            self.binding.clone(),
            self.tools.workspace().clone(),
            Arc::default(),
            CancellationSignal::new(),
        )
    }
    async fn wait_lists(&self, count: usize) {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            self.peer.lists.subscribe().wait_for(|seen| *seen >= count),
        )
        .await
        .unwrap()
        .unwrap();
    }
    fn context(&self, signal: CancellationSignal) -> ToolExecutionContext<'_> {
        ToolExecutionContext::new(
            self.tools.conversation_id(),
            None,
            crate::runtime::ExecutionCancellation::detached(
                signal,
                crate::runtime::types::CancellationReason::UserRequested,
            ),
            self.tools.workspace(),
            &Silent,
            self.tools.artifacts(),
            self.tools.tool_output(),
            self.tools.environment(),
        )
    }
    async fn execute(
        &self,
        connection: Arc<McpConnection>,
        expected: CanonicalMcpTool,
    ) -> crate::tools::types::ToolExecutionResult {
        self.execute_with_cancellation(connection, expected, CancellationSignal::new())
            .await
    }
    async fn execute_with_cancellation(
        &self,
        connection: Arc<McpConnection>,
        expected: CanonicalMcpTool,
        signal: CancellationSignal,
    ) -> crate::tools::types::ToolExecutionResult {
        let retirement = McpRuntimeRetirementRegistry::new();
        let generation = McpRuntimeGeneration::from_connection(
            McpServerId::new("catalog-test"),
            connection.clone(),
            None,
            tokio::runtime::Handle::current(),
            &retirement,
        );
        let entries = crate::tools::mcp::executor::definitions_owned(
            &McpServerId::new("catalog-test"),
            self.binding.policy,
            &generation.binding(),
            vec![expected],
            None,
            None,
        );
        let (definition, executor) = &entries[0];
        let mut context = self.context(signal);
        let output = crate::tools::invocation::ProgrammaticOutput::new();
        if matches!(self.invocation, ToolInvocationId::Programmatic { .. }) {
            context.programmatic_output = Some(&output);
        }
        if let Some(permission) = self.app_resources {
            let binding = crate::tools::mcp::McpResourceBinding::new(generation.binding())
                .with_permissions(
                    None,
                    [(
                        "read_mcp_resource".into(),
                        crate::runtime::permission::ResourcePermissionSet {
                            automatic: permission,
                            ..Default::default()
                        },
                    )]
                    .into(),
                );
            let source = crate::capabilities::ToolSourceId::Mcp(McpServerId::new("catalog-test"));
            let registrations = crate::tools::mcp::resource_definitions([(source, binding)].into());
            let registry =
                crate::tools::executor::ToolRegistry::from_registrations(registrations).unwrap();
            context.mcp_app_resources = registry.permits_app_resource(
                &definition.origin,
                crate::runtime::permission::ExecutionPermissionMode::Automatic,
            );
        }
        let result = executor
            .start(
                ToolInvocation {
                    id: self.invocation.clone(),
                    tool_id: definition.id.clone(),
                    tool_name: definition.name.clone(),
                    mode: ToolInvocationMode::Foreground,
                    arguments: serde_json::json!({}),
                },
                context,
            )
            .completion
            .await;
        if let Some(runtime) = connection.published_runtime()
            && let Some(ownership) = &runtime.request_ownership
        {
            assert_eq!(
                ownership.outstanding_requests(),
                0,
                "invocation must release every local HTTP request before connection retirement"
            );
        }
        assert!(generation.retire_and_close().await.is_none());
        result
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.shutdown.cancel();
        self.server.abort();
    }
}
fn tool(kind: &str) -> Tool {
    let mut tool = crate::tools::mcp::fixture::fixture_tool_named("lookup");
    tool.input_schema = Arc::new(
        serde_json::json!({"type":"object","properties":{"id":{"type":kind}}})
            .as_object()
            .unwrap()
            .clone(),
    );
    tool
}

#[tokio::test]
async fn independent_connection_first_use_waits_for_its_own_live_schema() {
    let fixture = Fixture::new().await;
    let first = fixture.connection();
    let expected = first.discover_catalog().await.unwrap().remove(0);
    assert_eq!(first.close().await, [] as [std::string::String; 0]);
    let second = fixture.connection();
    assert_eq!(second.established_count().await, 0);
    fixture.peer.release.send_replace(false);
    let execution = fixture.execute(second, expected);
    tokio::pin!(execution);
    tokio::select! {
        _ = &mut execution => panic!("dispatch must wait for live listing"),
        () = fixture.wait_lists(2) => {},
    }
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
    fixture.peer.release.send_replace(true);
    assert!(matches!(
        execution.await.status,
        crate::tools::types::ToolExecutionStatus::Success
    ));
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn same_name_description_changed_schema_never_dispatches_frozen_tool() {
    let fixture = Fixture::new().await;
    let first = fixture.connection();
    let expected = first.discover_catalog().await.unwrap().remove(0);
    assert_eq!(first.close().await, [] as [std::string::String; 0]);
    *fixture.peer.tool.lock().unwrap() = tool("integer");
    let result = fixture.execute(fixture.connection(), expected).await;
    assert!(matches!(
        result.status,
        crate::tools::types::ToolExecutionStatus::Failed { .. }
    ));
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
    assert_eq!(*fixture.peer.lists.borrow(), 2);
}

#[tokio::test]
async fn schema_mismatch_preserves_new_live_catalog_for_native_publication() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let authority = connection.reconnect.as_ref().unwrap();
    let mut changes = authority.invalidation.subscribe_catalog_changes();
    assert_eq!(*changes.borrow_and_update(), 0);
    let frozen = connection.discover_catalog().await.unwrap().remove(0);
    assert_eq!(*changes.borrow_and_update(), 1);
    connection.discover_catalog().await.unwrap();
    assert!(
        !changes.has_changed().unwrap(),
        "coalesced reads are not discoveries"
    );
    *fixture.peer.tool.lock().unwrap() = tool("integer");
    authority.invalidation.lock().advance(&connection.server_id);
    let epoch = connection.catalog_epoch();
    let context = fixture.context(CancellationSignal::new());
    assert!(connection.validate_tool(&frozen, &context).await.is_err());
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
    assert_eq!(*changes.borrow_and_update(), 2);
    let (observed_epoch, catalog) = connection.catalog_snapshot().unwrap();
    assert_eq!(observed_epoch, epoch);
    assert_eq!(
        connection.catalog_epoch(),
        epoch,
        "frozen mismatch does not revoke the live capture"
    );
    let adopted = catalog.unwrap().tools[0].clone();
    assert_eq!(adopted.input_schema["properties"]["id"]["type"], "integer");
    assert!(matches!(
        fixture.execute(connection.clone(), adopted).await.status,
        crate::tools::types::ToolExecutionStatus::Success
    ));
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 1);
    assert_eq!(*fixture.peer.lists.borrow(), 2);
}

#[tokio::test]
async fn invalidation_during_listing_rejects_capture_and_sdk_ttl_never_hides_failure() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    connection.discover_catalog().await.unwrap();
    fixture.peer.release.send_replace(false);
    let authority = connection.reconnect.as_ref().unwrap();
    authority.invalidation.lock().advance(&connection.server_id);
    let discovery = connection.discover_catalog();
    tokio::pin!(discovery);
    tokio::select! {
        _ = &mut discovery => panic!("listing is held"),
        () = fixture.wait_lists(2) => {},
    }
    authority.invalidation.lock().advance(&connection.server_id);
    fixture.peer.release.send_replace(true);
    assert!(discovery.await.is_err());
    fixture.peer.fail.store(true, Ordering::SeqCst);
    assert!(connection.discover_catalog().await.is_err());
    assert_eq!(*fixture.peer.lists.borrow(), 3);
    assert_eq!(connection.close().await, [] as [std::string::String; 0]);
}

#[derive(Clone, Debug)]
enum LifecycleStep {
    Read,
    FailListing,
    Invalidate,
    Retire,
    FailRetirement,
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(24))]
    #[test]
    fn connection_lifecycle_preserves_freshness_and_settlement(
        steps in proptest::collection::vec(proptest::prop_oneof![
            3 => proptest::strategy::Just(LifecycleStep::Read),
            2 => proptest::strategy::Just(LifecycleStep::FailListing),
            2 => proptest::strategy::Just(LifecycleStep::Invalidate),
            2 => proptest::strategy::Just(LifecycleStep::Retire),
            1 => proptest::strategy::Just(LifecycleStep::FailRetirement),
        ], 1..=8)
    ) {
        use crate::tools::mcp::test_sync::CloseProbe;
        use LifecycleStep::*;

        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let fixture = Fixture::new().await;
            let connection = fixture.connection();
            let mut active = Some(connection.acquire().await.unwrap());
            let mut handshakes = 1;
            let mut lists = 0;
            let mut cached = None;
            let mut failure = None;

            for (index, step) in steps.iter().enumerate() {
                match step {
                    Invalidate => {
                        let authority = connection.reconnect.as_ref().unwrap();
                        authority.invalidation.lock().advance(&connection.server_id);
                        cached = None;
                    }
                    Retire | FailRetirement if active.is_some() => {
                        let current = active.take().unwrap();
                        let probe = Arc::new(if matches!(step, FailRetirement) {
                            let diagnostic = format!("unsettled transport {handshakes}");
                            failure = Some(diagnostic.clone());
                            CloseProbe::parking_with_failure(&diagnostic)
                        } else {
                            CloseProbe::parking()
                        });
                        current.runtime().install_close_probe(probe.clone());
                        current.runtime().note_transport_loss("peer lost");
                        tokio::select! {
                            () = probe.wait_entered() => {},
                            _ = connection.acquire() => panic!("replacement crossed a pending close"),
                        }
                        probe.release();
                        cached = None;
                    }
                    _ if failure.is_some() => {
                        assert!(matches!(connection.discover_catalog().await,
                            Err(McpError::PhysicalSettlement(detail)) if detail.contains(failure.as_ref().unwrap())));
                    }
                    _ => {
                        if active.is_none() {
                            handshakes += 1;
                            active = Some(connection.acquire().await.unwrap());
                        }
                        let failed = matches!(step, FailListing);
                        let revision = format!("revision {index}");
                        fixture.peer.tool.lock().unwrap().description = Some(revision.clone().into());
                        fixture.peer.fail.store(failed, Ordering::SeqCst);
                        let expected = cached.get_or_insert_with(|| {
                            lists += 1;
                            (!failed).then_some(revision)
                        });
                        let result = connection.discover_catalog().await;
                        match expected {
                            Some(description) => {
                                let tools = result.unwrap();
                                assert_eq!(tools.len(), 1);
                                assert_eq!(tools[0].description, *description);
                            }
                            None => assert!(matches!(result, Err(McpError::Discovery(_)))),
                        }
                    }
                }
                assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), handshakes);
                assert_eq!(*fixture.peer.lists.borrow(), lists);
            }
            let failures = connection.close().await;
            if let Some(diagnostic) = failure {
                assert_eq!(failures.len(), 1);
                assert!(failures[0].contains(&diagnostic));
            } else {
                assert_eq!(failures, [] as [String; 0]);
            }
            assert!(connection.acquire().await.is_err());
            assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), handshakes);
        });
    }
}

#[tokio::test]
async fn failed_retirement_blocks_replacement_and_survives_drain() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let first = connection.acquire().await.unwrap();
    first.runtime().install_close_probe(Arc::new(
        crate::tools::mcp::test_sync::CloseProbe::failing("retirement unproven"),
    ));
    first.runtime().note_transport_loss("peer lost");
    let replacement = connection.acquire().await;
    let retry = connection.acquire().await;
    let failures = connection.close().await;

    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 1);
    for result in [replacement, retry] {
        assert!(matches!(result, Err(McpError::PhysicalSettlement(_))));
    }
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("retirement unproven"));
}

#[tokio::test]
async fn cancelled_reconnect_keeps_the_retiring_generation_for_drain() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let first = connection.acquire().await.unwrap();
    let probe = Arc::new(
        crate::tools::mcp::test_sync::CloseProbe::parking_with_failure(
            "cancelled retirement unproven",
        ),
    );
    first.runtime().install_close_probe(probe.clone());
    first.runtime().note_transport_loss("peer lost");
    tokio::select! {
        () = probe.wait_entered() => {}
        _ = connection.acquire() => panic!("replacement crossed a pending close"),
    }
    probe.release();
    let failures = connection.close().await;
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("cancelled retirement unproven"));
}

#[tokio::test]
async fn replacement_transport_revalidates_schema_and_coalesces_concurrent_fetches() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let (first, second) =
        tokio::join!(connection.discover_catalog(), connection.discover_catalog());
    assert_eq!(first.as_ref().unwrap(), second.as_ref().unwrap());
    assert_eq!(*fixture.peer.lists.borrow(), 1);
    connection
        .acquire()
        .await
        .unwrap()
        .runtime()
        .close()
        .await
        .unwrap();
    *fixture.peer.tool.lock().unwrap() = tool("integer");
    assert!(matches!(
        fixture
            .execute(connection.clone(), first.unwrap().remove(0))
            .await
            .status,
        crate::tools::types::ToolExecutionStatus::Failed { .. }
    ));
    assert_eq!(*fixture.peer.lists.borrow(), 2);
    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 2);
    assert_eq!(connection.close().await, [] as [std::string::String; 0]);
}

#[tokio::test]
async fn only_the_latest_reconnected_schema_can_authorize_dispatch() {
    for intermediate in ["integer", "string"] {
        for latest in ["integer", "string"] {
            let fixture = Fixture::new().await;
            let connection = fixture.connection();
            let frozen = connection.discover_catalog().await.unwrap().remove(0);
            for schema in [intermediate, latest] {
                connection
                    .acquire()
                    .await
                    .unwrap()
                    .runtime()
                    .close()
                    .await
                    .unwrap();
                *fixture.peer.tool.lock().unwrap() = tool(schema);
                assert_eq!(
                    connection.discover_catalog().await.unwrap(),
                    vec![CanonicalMcpTool::try_from(tool(schema)).unwrap()]
                );
            }
            let result = fixture.execute(connection, frozen).await;
            let compatible = latest == "string";
            assert_eq!(
                matches!(
                    result.status,
                    crate::tools::types::ToolExecutionStatus::Success
                ),
                compatible
            );
            assert_eq!(
                fixture.peer.calls.load(Ordering::SeqCst),
                usize::from(compatible)
            );
            assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 3);
        }
    }
}

#[tokio::test]
async fn acquired_catalog_waiters_share_one_complete_live_discovery() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let transport = connection.acquire().await.unwrap();
    fixture.peer.release.send_replace(false);
    let discovering = async {
        tokio::join!(
            connection.discover_acquired_catalog(transport.clone()),
            connection.discover_acquired_catalog(transport),
        )
    };
    tokio::pin!(discovering);
    tokio::select! {
        _ = &mut discovering => panic!("the complete live listing is held"),
        () = fixture.wait_lists(1) => {},
    }
    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 1);
    assert_eq!(*fixture.peer.lists.borrow(), 1);
    fixture.peer.release.send_replace(true);
    let (first, second) = discovering.await;
    assert_eq!(first.as_ref().unwrap(), second.as_ref().unwrap());
    assert_eq!(
        first.unwrap().tools,
        vec![CanonicalMcpTool::try_from(tool("string")).unwrap()]
    );
    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 1);
    assert_eq!(*fixture.peer.lists.borrow(), 1);
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
    assert_eq!(connection.close().await, [] as [std::string::String; 0]);
}

fn script_invocation() -> ToolInvocationId {
    use crate::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
    use crate::runtime::identity::{AttemptId, MessageId};
    ToolInvocationId::Programmatic {
        attempt_id: AttemptId::new("attempt"),
        parent: ToolCallOccurrenceRef::new(MessageId::new("script"), ContentBlockIndex::new(0)),
        child_sequence: 1,
    }
}

#[tokio::test]
async fn revocation_and_regrant_before_enqueue_refuses_old_owner() {
    for invocation in [
        ToolInvocationId::Agent {
            call_id: ToolCallId::new("catalog-call"),
        },
        script_invocation(),
        ToolInvocationId::Workflow {
            node: Box::new(crate::runtime::workflow::test_instance("review", "inspect")),
            retry: 0,
        },
    ] {
        let mut fixture = Fixture::new().await;
        fixture.invocation = invocation;
        let connection = fixture.connection();
        let expected = connection.discover_catalog().await.unwrap().remove(0);
        let pause = Arc::new(crate::tools::mcp::test_sync::ConnectOwnershipPause::default());
        *connection.catalog.validated_pause.lock().unwrap() = Some(pause.clone());
        let execution = fixture.execute(connection.clone(), expected);
        tokio::pin!(execution);
        tokio::select! {
            _ = &mut execution => panic!("validation checkpoint is held"),
            () = pause.wait_entered() => {},
        }
        {
            let _commit = connection.reconnect.as_ref().unwrap().invalidation.lock();
            connection.retire_activation();
        }
        let replacement = fixture.connection();
        let fresh = replacement.discover_catalog().await.unwrap().remove(0);
        pause.release();
        assert!(matches!(
            execution.await.status,
            crate::tools::types::ToolExecutionStatus::Failed { .. }
        ));
        assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
        fixture.execute(replacement, fresh).await;
        assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn invalidation_after_validation_before_enqueue_refuses_tools_call() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let expected = connection.discover_catalog().await.unwrap().remove(0);
    let pause = Arc::new(crate::tools::mcp::test_sync::ConnectOwnershipPause::default());
    *connection.catalog.validated_pause.lock().unwrap() = Some(pause.clone());
    let execution = fixture.execute(connection.clone(), expected);
    tokio::pin!(execution);
    tokio::select! {
        _ = &mut execution => panic!("validation checkpoint is held"),
        () = pause.wait_entered() => {},
    }
    connection
        .reconnect
        .as_ref()
        .unwrap()
        .invalidation
        .lock()
        .advance(&connection.server_id);
    pause.release();
    assert!(matches!(
        execution.await.status,
        crate::tools::types::ToolExecutionStatus::Failed { .. }
    ));
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
    assert_eq!(*fixture.peer.lists.borrow(), 1);
}

#[tokio::test]
async fn newer_catalog_cannot_authorize_an_older_validation_capture() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let expected = connection.discover_catalog().await.unwrap().remove(0);
    let pause = Arc::new(crate::tools::mcp::test_sync::ConnectOwnershipPause::default());
    *connection.catalog.before_validate_pause.lock().unwrap() = Some(pause.clone());
    let execution = fixture.execute(connection.clone(), expected);
    tokio::pin!(execution);
    tokio::select! {
        _ = &mut execution => panic!("capture checkpoint is held"),
        () = pause.wait_entered() => {},
    }
    *fixture.peer.tool.lock().unwrap() = tool("integer");
    connection
        .reconnect
        .as_ref()
        .unwrap()
        .invalidation
        .lock()
        .advance(&connection.server_id);
    connection.discover_catalog().await.unwrap();
    pause.release();
    assert!(matches!(
        execution.await.status,
        crate::tools::types::ToolExecutionStatus::Failed { .. }
    ));
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
    assert_eq!(*fixture.peer.lists.borrow(), 2);
}

#[tokio::test]
async fn transport_lost_after_discovery_waits_for_the_next_invocation_to_reconnect() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let expected = CanonicalMcpTool::try_from(tool("string")).unwrap();
    let retirement = McpRuntimeRetirementRegistry::new();
    let generation = McpRuntimeGeneration::from_connection(
        McpServerId::new("catalog-test"),
        connection.clone(),
        None,
        tokio::runtime::Handle::current(),
        &retirement,
    );
    let entries = crate::tools::mcp::executor::definitions_owned(
        &McpServerId::new("catalog-test"),
        fixture.binding.policy,
        &generation.binding(),
        vec![expected],
        None,
        None,
    );
    let (definition, executor) = &entries[0];
    let invocation = |call_id: &str| ToolInvocation {
        id: ToolInvocationId::Agent {
            call_id: ToolCallId::new(call_id),
        },
        tool_id: definition.id.clone(),
        tool_name: definition.name.clone(),
        mode: ToolInvocationMode::Foreground,
        arguments: serde_json::json!({}),
    };
    let pause = Arc::new(crate::tools::mcp::test_sync::ConnectOwnershipPause::default());
    *connection.catalog.before_validate_pause.lock().unwrap() = Some(pause.clone());
    let first = executor
        .start(
            invocation("first-connect-owner"),
            fixture.context(CancellationSignal::new()),
        )
        .completion;
    tokio::pin!(first);
    tokio::select! {
        _ = &mut first => panic!("the first transport's catalog capture is held"),
        () = pause.wait_entered() => {},
    }
    assert_eq!(connection.established_count().await, 1);
    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 1);
    assert_eq!(*fixture.peer.lists.borrow(), 1);
    let lost = connection.published_runtime().unwrap();
    lost.close().await.unwrap();
    pause.release();
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), first)
        .await
        .unwrap();
    assert!(matches!(
        result.status,
        crate::tools::types::ToolExecutionStatus::Failed { .. }
    ));
    assert_eq!(connection.established_count().await, 1);
    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 1);
    assert_eq!(*fixture.peer.lists.borrow(), 1);
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        lost.request_ownership
            .as_ref()
            .unwrap()
            .outstanding_requests(),
        0
    );

    let result = executor
        .start(
            invocation("next-connect-owner"),
            fixture.context(CancellationSignal::new()),
        )
        .completion
        .await;
    assert!(matches!(
        result.status,
        crate::tools::types::ToolExecutionStatus::Success
    ));
    assert_eq!(connection.established_count().await, 2);
    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 2);
    assert_eq!(*fixture.peer.lists.borrow(), 2);
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        connection
            .published_runtime()
            .unwrap()
            .request_ownership
            .as_ref()
            .unwrap()
            .outstanding_requests(),
        0,
    );
    assert!(generation.retire_and_close().await.is_none());
}

#[tokio::test]
async fn duplicate_live_names_never_authorize_a_frozen_declaration() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let expected = connection.discover_catalog().await.unwrap().remove(0);
    fixture.peer.duplicate.store(true, Ordering::SeqCst);
    connection
        .reconnect
        .as_ref()
        .unwrap()
        .invalidation
        .lock()
        .advance(&connection.server_id);
    let result = fixture.execute(connection, expected).await;
    assert!(matches!(
        result.status,
        crate::tools::types::ToolExecutionStatus::Failed { .. }
    ));
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
    assert_eq!(*fixture.peer.lists.borrow(), 2);
}

#[tokio::test]
async fn cancellation_during_live_listing_settles_without_dispatching_a_tool() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let expected = connection.discover_catalog().await.unwrap().remove(0);
    connection
        .reconnect
        .as_ref()
        .unwrap()
        .invalidation
        .lock()
        .advance(&connection.server_id);
    fixture.peer.release.send_replace(false);
    let signal = CancellationSignal::new();
    let execution = fixture.execute_with_cancellation(connection, expected, signal.clone());
    tokio::pin!(execution);
    tokio::select! {
        _ = &mut execution => panic!("live listing is held"),
        () = fixture.wait_lists(2) => {},
    }
    signal.cancel();
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), execution)
        .await
        .unwrap();
    assert!(matches!(
        result.status,
        crate::tools::types::ToolExecutionStatus::Cancelled { .. }
    ));
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cancellation_while_waiting_for_discovery_lock_starts_no_request() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let expected = connection.discover_catalog().await.unwrap().remove(0);
    let discovery = connection.catalog.discovery.lock().await;
    let signal = CancellationSignal::new();
    let execution = fixture.execute_with_cancellation(connection.clone(), expected, signal.clone());
    tokio::pin!(execution);
    assert!(futures_util::FutureExt::now_or_never(execution.as_mut()).is_none());
    signal.cancel();
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), execution)
        .await
        .unwrap();
    assert!(matches!(
        result.status,
        crate::tools::types::ToolExecutionStatus::Cancelled { .. }
    ));
    assert_eq!(*fixture.peer.lists.borrow(), 1);
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
    drop(discovery);
}

#[tokio::test]
async fn cancellation_while_acquiring_connection_starts_no_request() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let state = connection.state.lock().await;
    let signal = CancellationSignal::new();
    let cancellation = crate::runtime::ExecutionCancellation::detached(
        signal.clone(),
        crate::runtime::types::CancellationReason::UserRequested,
    );
    let acquiring = connection.acquire_owned(Some(&cancellation));
    tokio::pin!(acquiring);
    assert!(futures_util::FutureExt::now_or_never(acquiring.as_mut()).is_none());
    signal.cancel();
    assert!(acquiring.await.is_err());
    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 0);
    drop(state);
    assert_eq!(connection.close().await, [] as [std::string::String; 0]);
}

#[tokio::test]
async fn catalog_observation_retains_capture_epoch_and_terminal_invalidation_failure() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    connection.discover_catalog().await.unwrap();
    let (captured, tools) = connection.catalog_snapshot().unwrap();
    let authority = connection.reconnect.as_ref().unwrap();
    authority.invalidation.lock().advance(&connection.server_id);
    assert_ne!(captured, connection.catalog_epoch());
    assert!(tools.is_ok());
    assert!(connection.catalog_snapshot().unwrap().1.is_err());
    fixture.peer.release.send_replace(false);
    let discovery = connection.discover_catalog();
    tokio::pin!(discovery);
    tokio::select! {
        _ = &mut discovery => panic!("listing is held"),
        () = fixture.wait_lists(2) => {},
    }
    authority.invalidation.lock().advance(&connection.server_id);
    fixture.peer.release.send_replace(true);
    assert!(discovery.await.is_err());
    let (failed_epoch, outcome) = connection.catalog_snapshot().unwrap();
    assert_eq!(failed_epoch, connection.catalog_epoch());
    assert!(
        outcome.is_err(),
        "terminal invalidation must not look like a pending initializer"
    );
    assert_eq!(connection.close().await, [] as [std::string::String; 0]);
}

#[tokio::test]
async fn terminal_catalog_failure_is_not_retried_in_the_same_epoch() {
    let fixture = Fixture::new().await;
    let first = fixture.connection();
    let expected = first.discover_catalog().await.unwrap().remove(0);
    assert_eq!(first.close().await, [] as [std::string::String; 0]);
    fixture.peer.fail.store(true, Ordering::SeqCst);
    let connection = fixture.connection();
    assert!(connection.discover_catalog().await.is_err());
    assert_eq!(*fixture.peer.lists.borrow(), 2);
    let result = fixture.execute(connection, expected).await;
    assert!(matches!(
        result.status,
        crate::tools::types::ToolExecutionStatus::Failed { .. }
    ));
    assert_eq!(
        *fixture.peer.lists.borrow(),
        2,
        "first use observes the terminal catalog outcome without launching a second listing"
    );
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn invalidation_reopens_a_failed_generation_catalog_for_fresh_discovery() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    fixture.peer.fail.store(true, Ordering::SeqCst);
    assert!(connection.discover_catalog().await.is_err());
    fixture.peer.fail.store(false, Ordering::SeqCst);
    assert!(connection.discover_catalog().await.is_err());
    assert_eq!(*fixture.peer.lists.borrow(), 1);
    connection
        .reconnect
        .as_ref()
        .unwrap()
        .invalidation
        .lock()
        .advance(&connection.server_id);
    let expected = connection.discover_catalog().await.unwrap().remove(0);
    assert_eq!(*fixture.peer.lists.borrow(), 2);
    assert!(matches!(
        fixture.execute(connection.clone(), expected).await.status,
        crate::tools::types::ToolExecutionStatus::Success
    ));
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn invocation_validation_publishes_all_65_pages_to_management() {
    use crate::tools::mcp::catalog_store::{self, CatalogKey, CatalogPublication};
    use crate::tools::mcp::fixture::streamable_http::{HttpFixture, HttpFixtureControl};
    let mut control = HttpFixtureControl::default();
    control.paginated_tools = Some(1025);
    let fixture = HttpFixture::start(control).await;
    let root = tempfile::tempdir().unwrap();
    let workspace = crate::tools::workspace::Workspace::new(root.path()).unwrap();
    let id = McpServerId::new("large-live-catalog");
    let binding = fixture.binding();
    let key = CatalogKey::for_source(root.path(), &id, &binding, &workspace).unwrap();
    let connection = McpConnection::lazy(
        id,
        binding,
        workspace,
        Arc::default(),
        CancellationSignal::new(),
    );
    connection.configure_catalog_store(CatalogPublication::capture(key).unwrap());
    let cancellation = crate::runtime::ExecutionCancellation::detached(
        CancellationSignal::new(),
        crate::runtime::types::CancellationReason::UserRequested,
    );
    let discovery = connection
        .discover_programmatic(&cancellation)
        .await
        .unwrap();
    assert_eq!(discovery.tools.len(), 1025);
    let snapshot = catalog_store::get(key).unwrap();
    assert!(Arc::ptr_eq(&snapshot.discovery, &discovery));
    let last = catalog_store::continuation(key, snapshot.version, 1024)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last.tools[0].name, "tool_01024");
    assert_eq!(fixture.control.catalog_reads(), 65);
    assert_eq!(fixture.control.accepted_calls(), 0);
    assert_eq!(connection.close().await, [] as [std::string::String; 0]);
    fixture.shutdown().await;
}

#[tokio::test]
async fn invocation_deadline_settles_pending_list_without_poisoning_the_next_reader() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    fixture.peer.release.send_replace(false);
    let budget = std::time::Duration::from_secs(15);
    let cancellation = crate::runtime::ExecutionCancellation::detached(
        CancellationSignal::new(),
        crate::runtime::types::CancellationReason::UserRequested,
    )
    .with_hard_deadline(tokio::time::Instant::now() + budget);
    let discovery = connection.discover_catalog_owned(Some(&cancellation));
    tokio::pin!(discovery);
    tokio::select! {
        _ = &mut discovery => panic!("listing is held"),
        () = fixture.wait_lists(1) => {},
    }
    tokio::time::pause();
    tokio::time::advance(budget + std::time::Duration::from_secs(1)).await;
    tokio::time::resume();
    assert!(
        matches!(tokio::time::timeout(budget, discovery).await.unwrap(), Err(McpError::Discovery(reason)) if reason.contains("deadline"))
    );
    assert!(connection.catalog_snapshot().is_none());
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 0);
    fixture.peer.release.send_replace(true);
    assert_eq!(connection.discover_catalog().await.unwrap().len(), 1);
    assert_eq!(*fixture.peer.lists.borrow(), 2);
    assert_eq!(connection.close().await, [] as [std::string::String; 0]);
}

#[tokio::test]
async fn cancelled_validation_does_not_poison_the_same_connection_for_another_caller() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let expected = connection.discover_catalog().await.unwrap().remove(0);
    connection
        .reconnect
        .as_ref()
        .unwrap()
        .invalidation
        .lock()
        .advance(&connection.server_id);
    fixture.peer.release.send_replace(false);
    let signal = CancellationSignal::new();
    let context = fixture.context(signal.clone());
    let discovery = connection.discover_catalog_owned(Some(&context));
    tokio::pin!(discovery);
    tokio::select! {
        _ = &mut discovery => panic!("live listing held"),
        () = fixture.wait_lists(2) => {},
    }
    signal.cancel();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(10), discovery)
            .await
            .unwrap()
            .is_err()
    );
    let runtime = connection.published_runtime().unwrap();
    assert_eq!(
        runtime
            .request_ownership
            .as_ref()
            .unwrap()
            .outstanding_requests(),
        0
    );
    fixture.peer.release.send_replace(true);
    let context = fixture.context(CancellationSignal::new());
    assert!(
        connection
            .discover_catalog_owned(Some(&context))
            .await
            .is_ok()
    );
    assert_eq!(*fixture.peer.lists.borrow(), 3);
    assert!(matches!(
        fixture.execute(connection.clone(), expected).await.status,
        crate::tools::types::ToolExecutionStatus::Success
    ));
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.peer.handshakes.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hook_mcp_leases_exact_contract_and_preserves_the_full_structured_reply() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection();
    let mut declaration = connection.discover_catalog().await.unwrap().remove(0);
    declaration.app_uri = Some("ui://previous/view".into());
    let retirement = McpRuntimeRetirementRegistry::new();
    let generation = McpRuntimeGeneration::from_connection(
        McpServerId::new("catalog-test"),
        connection.clone(),
        None,
        tokio::runtime::Handle::current(),
        &retirement,
    );
    let binding = generation.binding();
    let reply =
        serde_json::json!({"version":1,"result":{"decision":"allow"},"large":"x".repeat(20*1024)});
    *fixture.peer.hook_reply.lock().unwrap() = Some(reply.clone());
    let cancel = crate::runtime::cancellation::ExecutionCancellation::detached(
        CancellationSignal::new(),
        crate::runtime::types::CancellationReason::UserRequested,
    );
    let authorized: crate::runtime::hooks::DispatchAuthority = Arc::new(|| true);
    let result = binding
        .call_hook(&declaration, serde_json::json!({}), &cancel, &authorized)
        .await
        .unwrap();
    assert_eq!(result, reply);
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 1);
    let revoked: crate::runtime::hooks::DispatchAuthority = Arc::new(|| false);
    assert!(
        binding
            .call_hook(&declaration, serde_json::json!({}), &cancel, &revoked)
            .await
            .is_err()
    );
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 1);
    let checks = Arc::new(AtomicUsize::new(0));
    let count = checks.clone();
    let revoke_at_enqueue: crate::runtime::hooks::DispatchAuthority =
        Arc::new(move || count.fetch_add(1, Ordering::SeqCst) < 2);
    assert!(
        binding
            .call_hook(
                &declaration,
                serde_json::json!({}),
                &cancel,
                &revoke_at_enqueue
            )
            .await
            .is_err()
    );
    assert_eq!(checks.load(Ordering::SeqCst), 3);
    assert_eq!(fixture.peer.calls.load(Ordering::SeqCst), 1);
    assert!(generation.retire_and_close().await.is_none());
}

#[tokio::test]
async fn app_view_is_bound_to_the_declared_tool_and_resource_grant() {
    use crate::runtime::permission::ResourcePermissionValue::{Allow, Ask, Default, Deny};
    let mut fixture = Fixture::new().await;
    fixture.invocation = script_invocation();
    let mut meta = rmcp::model::MetaObject::new();
    meta.0.insert(
        "ui".into(),
        serde_json::json!({"resourceUri":"ui://lookup/view"}),
    );
    fixture.peer.tool.lock().unwrap().meta = Some(meta.clone());
    let mut reads = 0;
    for permission in [None, Some(Ask), Some(Deny), Some(Allow), Some(Default)] {
        fixture.app_resources = permission;
        let granted = matches!(permission, Some(Allow | Default));
        reads += usize::from(granted);
        let connection = fixture.connection();
        let expected = connection.discover_catalog().await.unwrap().remove(0);
        assert_eq!(expected.app_uri.as_deref(), Some("ui://lookup/view"));
        let result = fixture.execute(connection, expected).await;
        assert_eq!(fixture.peer.reads.load(Ordering::SeqCst), reads);
        assert!(!result.model_facing_projection().as_text().contains("<h1>"));
        let view = result
            .artifacts
            .iter()
            .find(|item| item.mime_type.as_deref() == Some("application/vnd.rustx.mcp-app+json"));
        assert_eq!(view.is_some(), granted);
        if let Some(view) = view {
            let bytes = fixture
                .tools
                .artifacts()
                .read_bounded(&view.artifact_id)
                .unwrap();
            let bundle: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(bundle["arguments"], serde_json::json!({}));
            assert_eq!(bundle["html"], "<h1>App</h1>");
            assert_eq!(bundle["result"]["content"], serde_json::json!([]));
        }
    }
    meta.0
        .insert("ui".into(), serde_json::json!({"visibility":["app"]}));
    fixture.peer.tool.lock().unwrap().meta = Some(meta);
    let connection = fixture.connection();
    assert_eq!(connection.discover_catalog().await.unwrap().len(), 0);
    assert_eq!(connection.close().await.len(), 0);
}

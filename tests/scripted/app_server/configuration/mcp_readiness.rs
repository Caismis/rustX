use super::*;
use crate::runtime::identity::McpServerId;
use rmcp::RoleServer;
use rmcp::ServerHandler;
use rmcp::model::{
    DiscoverResult, ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::RequestContext;
use std::sync::atomic::AtomicBool;

mod first_submission;
mod profile_controls;

const TOOL: &str = "startup_echo";
const OLD_CREDENTIAL: &str = "Bearer fixture-original-credential";
const NEW_CREDENTIAL: &str = "Bearer fixture-rotated-credential";

fn rotation_credential(headers: &http::HeaderMap) -> Option<&'static str> {
    match headers.get(http::header::AUTHORIZATION)?.to_str().ok()? {
        OLD_CREDENTIAL => Some(OLD_CREDENTIAL),
        NEW_CREDENTIAL => Some(NEW_CREDENTIAL),
        _ => None,
    }
}

pub(crate) async fn reconcile_waiting_for_client_does_not_retain_the_unloaded_writer() {
    use super::super::protocol::{call, initialize};
    use crate::app_server::protocol::{Method, MethodResult};
    use crate::local_runtime::configuration::settings::SourceTarget;
    use crate::local_runtime::session::deletion::SessionDeleteResult;

    let mcp = McpFixture::start().await;
    let mut fixture = Fixture::with_session_count(None, 0).await;
    configure(&fixture, &[("late", &mcp)]);
    let session = create(&fixture).await;
    fixture.sessions.push(session.clone());
    let managed = fixture.load(0).await.unwrap().unwrap();
    let conversation = managed.conversation_id().clone();
    let runtime = managed.inspect_runtime().unwrap();
    runtime
        .capability()
        .mcp_invalidation()
        .lock()
        .advance(&McpServerId::new("late"));
    assert!(runtime.needs_mcp_refresh());
    let old = runtime.weak_inner();
    drop(runtime);
    let discovery_count = mcp.control.lists.load(Ordering::SeqCst);
    assert_eq!(discovery_count, 1);
    let revision = super::super::deletion::deletion_revision(&fixture, 0).await;

    let (reached, reading) = tokio::sync::oneshot::channel();
    let (resume, parked) = std::sync::mpsc::channel();
    fixture
        .manager
        .configuration
        .test_hooks
        .insert("before_bound_source_read", move || {
            let _ = reached.send(());
            let _ = parked.recv();
        });
    let connection = crate::app_server::connection::AppServerConnection::new(fixture.host.clone());
    initialize(&connection).await;
    let target = SourceTarget::Workspace {
        directory: fixture.workspaces[0].clone(),
    };
    let reconciliation = tokio::spawn(async move {
        call(&connection, 1, Method::ConfigurationReconcile { target }).await
    });
    bounded(reading).await.unwrap();
    bounded(fixture.manager.unload(&conversation))
        .await
        .unwrap();
    assert!(
        old.upgrade().is_none(),
        "unload returned before releasing the old writer"
    );
    assert!(!reconciliation.is_finished());
    assert!(matches!(
        bounded(fixture.manager.delete_session(&session.id, &revision))
            .await
            .unwrap(),
        SessionDeleteResult::Deleted { .. }
    ));
    resume.send(()).unwrap();
    assert!(matches!(
        bounded(reconciliation).await.unwrap(),
        MethodResult::ConfigurationReceipt { .. }
    ));
    assert_eq!(mcp.control.lists.load(Ordering::SeqCst), discovery_count);
    fixture.close().await;
    mcp.close().await;
}

#[derive(Clone)]
struct StartupServer {
    legacy: bool,
    gate: Arc<super::super::AsyncGate>,
    schema_kind: Arc<std::sync::Mutex<&'static str>>,
    lists: Arc<AtomicUsize>,
    discovers: Arc<AtomicUsize>,
    completed: tokio::sync::watch::Sender<usize>,
    fail: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
    credentials: Arc<std::sync::Mutex<Vec<&'static str>>>,
    closed: tokio::sync::watch::Sender<Vec<&'static str>>,
    name: Arc<std::sync::Mutex<&'static str>>,
    paginate: Arc<AtomicBool>,
    cancelled: tokio::sync::watch::Sender<usize>,
}

impl ServerHandler for StartupServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    fn supported_protocol_versions(&self) -> std::borrow::Cow<'static, [ProtocolVersion]> {
        std::borrow::Cow::Owned(vec![if self.legacy {
            ProtocolVersion::V_2025_11_25
        } else {
            ProtocolVersion::V_2026_07_28
        }])
    }

    fn discover(
        &self,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<DiscoverResult, rmcp::ErrorData>> {
        self.discovers.fetch_add(1, Ordering::SeqCst);
        std::future::ready(if self.legacy {
            Err(rmcp::ErrorData::new(
                rmcp::model::ErrorCode::METHOD_NOT_FOUND,
                "legacy fixture requires initialize",
                None,
            ))
        } else {
            Ok(DiscoverResult::from_server_info(
                vec![ProtocolVersion::V_2026_07_28],
                self.get_info(),
            ))
        })
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        let paginate = self.paginate.load(Ordering::SeqCst);
        let second = request.and_then(|request| request.cursor).is_some();
        if paginate && second {
            tokio::select! {
                () = self.gate.park() => {},
                () = context.ct.cancelled() => {
                    self.cancelled.send_modify(|count| *count += 1);
                    return Err(rmcp::ErrorData::internal_error("cancelled", None));
                }
            }
        } else if !paginate {
            self.gate.park().await;
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(rmcp::ErrorData::internal_error(
                "startup fixture unavailable",
                None,
            ));
        }
        let mut tool = crate::tools::mcp::fixture::fixture_tool_named(if second {
            "startup_second"
        } else {
            *self.name.lock().unwrap()
        });
        let kind = *self.schema_kind.lock().unwrap();
        Arc::make_mut(&mut tool.input_schema)
            .insert("properties".into(), serde_json::json!({"id":{"type":kind}}));
        self.completed.send_modify(|completed| *completed += 1);
        Ok(ListToolsResult {
            tools: vec![tool],
            next_cursor: (paginate && !second).then(|| "second-page".to_owned()),
            ..Default::default()
        })
    }

    fn call_tool(
        &self,
        _request: rmcp::model::CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<rmcp::model::CallToolResponse, rmcp::ErrorData>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let credential = context
            .extensions
            .get::<http::request::Parts>()
            .and_then(|request| rotation_credential(&request.headers));
        let blocks = credential.map_or_else(Vec::new, |credential| {
            self.credentials.lock().unwrap().push(credential);
            let response = if credential == OLD_CREDENTIAL {
                "original binding business result"
            } else {
                "rotated binding business result"
            };
            vec![rmcp::model::ContentBlock::text(response)]
        });
        std::future::ready(Ok(rmcp::model::CallToolResult::success(blocks).into()))
    }
}

struct McpFixture {
    endpoint: String,
    personal_endpoint: String,
    control: StartupServer,
    task: tokio::task::JoinHandle<()>,
}

impl McpFixture {
    async fn start() -> Self {
        Self::named(TOOL).await
    }

    async fn named(name: &'static str) -> Self {
        Self::with_lifecycle(name, false).await
    }

    async fn with_lifecycle(name: &'static str, legacy: bool) -> Self {
        use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService,
        };
        let control = StartupServer {
            legacy,
            gate: Arc::new(super::super::AsyncGate::default()),
            schema_kind: Arc::new(std::sync::Mutex::new("string")),
            lists: Arc::new(AtomicUsize::new(0)),
            discovers: Arc::new(AtomicUsize::new(0)),
            completed: tokio::sync::watch::channel(0).0,
            fail: Arc::new(AtomicBool::new(false)),
            calls: Arc::new(AtomicUsize::new(0)),
            credentials: Arc::default(),
            closed: tokio::sync::watch::channel(Vec::new()).0,
            name: Arc::new(std::sync::Mutex::new(name)),
            paginate: Arc::new(AtomicBool::new(false)),
            cancelled: tokio::sync::watch::channel(0).0,
        };
        // Workspace HTTP definitions are not allowed to reach loopback. Bind a
        // controlled Workspace fixture host so this suite needs no external NIC.
        let (listener, guard) =
            crate::tools::mcp::streamable_http::WorkspaceFixtureGuard::bind().await;
        let authority = guard.authority();
        let handler = control.clone();
        let mut config = StreamableHttpServerConfig::default();
        config.sse_keep_alive = None;
        let personal = listener.local_addr().unwrap().to_string();
        config.allowed_hosts = vec![authority.clone(), personal.clone()];
        let service = StreamableHttpService::<StartupServer, LocalSessionManager>::new(
            move || Ok(handler.clone()),
            Arc::default(),
            config,
        );
        let endpoint = format!("http://{authority}/mcp");
        let closed = control.closed.clone();
        let app =
            axum::Router::new()
                .nest_service("/mcp", service)
                .layer(axum::middleware::from_fn(
                    move |request: axum::extract::Request, next: axum::middleware::Next| {
                        let closed = closed.clone();
                        async move {
                            let credential = (request.method() == http::Method::DELETE)
                                .then(|| rotation_credential(request.headers()))
                                .flatten();
                            let response = next.run(request).await;
                            if let Some(credential) = credential
                                && response.status().is_success()
                            {
                                closed.send_modify(|settled| settled.push(credential));
                            }
                            response
                        }
                    },
                ));
        let task = tokio::spawn(async move {
            let _guard = guard;
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            endpoint,
            personal_endpoint: format!("http://{personal}/mcp"),
            control,
            task,
        }
    }

    async fn close(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

async fn create(fixture: &Fixture) -> SessionSnapshot {
    let created = fixture
        .manager
        .create_session(SessionPersistentState {
            session_config: None,
            session_resources: None,
            cwd: fixture.workspaces[0].clone(),
            model: None,
        })
        .await
        .unwrap();
    fixture
        .manager
        .sessions
        .rename_session(&created.session.id, "MCP readiness fixture")
        .await
        .unwrap()
}

fn assert_script_contract(runtime: &crate::runtime::ConversationRuntime, body: &str, kind: &str) {
    assert_script_entry(body);
    let resources = runtime.runtime_resources();
    let echo = resources
        .capability()
        .script_definitions()
        .find(|tool| tool.name == TOOL)
        .unwrap();
    assert_eq!(echo.input_schema["properties"]["id"]["type"], kind);
}

fn assert_script_entry(body: &str) {
    let request: serde_json::Value = serde_json::from_str(body).unwrap();
    let tools = request["tools"].as_array().unwrap();
    assert!(tools.iter().all(|tool| tool["function"]["name"] != TOOL));
    assert!(
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "codemode")
    );
}

async fn execute_current_tool(
    runtime: &crate::runtime::ConversationRuntime,
    arguments: serde_json::Value,
) -> crate::tools::types::ToolExecutionResult {
    use crate::tools::executor::{ProgressReporter, ToolExecutionContext};
    use crate::tools::types::{ToolInvocation, ToolInvocationId, ToolInvocationMode};

    struct Silent;
    impl ProgressReporter for Silent {
        fn report(&self, _: crate::tools::types::ToolProgress) {}
    }
    let resources = runtime.runtime_resources();
    let registration = resources
        .capability()
        .script_registrations()
        .find(|entry| entry.definition.name == TOOL)
        .unwrap();
    let tools = runtime.tool_runtime();
    let context = ToolExecutionContext::new(
        tools.conversation_id(),
        None,
        crate::runtime::ExecutionCancellation::detached(
            crate::runtime::cancellation::CancellationSignal::new(),
            crate::runtime::types::CancellationReason::UserRequested,
        ),
        tools.workspace(),
        &Silent,
        tools.artifacts(),
        tools.tool_output(),
        tools.environment(),
    );
    registration
        .executor
        .start(
            ToolInvocation {
                id: ToolInvocationId::Agent {
                    call_id: crate::runtime::identity::ToolCallId::new("recovery-call"),
                },
                tool_id: registration.definition.id,
                tool_name: registration.definition.name,
                mode: ToolInvocationMode::Foreground,
                arguments,
            },
            context,
        )
        .completion
        .await
}

fn user_root(fixture: &Fixture) -> std::path::PathBuf {
    fixture
        .manager
        .configuration
        .source_bindings()
        .home_directory
        .join("rustx")
}

fn configure(fixture: &Fixture, sources: &[(&str, &McpFixture)]) {
    use std::fmt::Write as _;
    let workspace = &fixture.workspaces[0];
    let user = user_root(fixture);
    std::fs::create_dir_all(user.join(".agents")).unwrap();
    let mut servers = String::new();
    for (id, server) in sources {
        writeln!(
            servers,
            "[mcp_servers.{id}]\nresources = true\nurl = {:?}",
            server.personal_endpoint
        )
        .unwrap();
        crate::launch_fixture::require_mcp_hook(&user, id, *server.control.name.lock().unwrap());
    }
    std::fs::write(user.join(".agents/mcp.toml"), servers).unwrap();
    for (id, server) in sources {
        crate::launch_fixture::require_mcp_leaf(
            workspace,
            &format!("inspect_{id}"),
            id,
            *server.control.name.lock().unwrap(),
        );
    }
}

fn restrict_source(fixture: &Fixture, source: &str, methods: &[&str]) {
    let path = user_root(fixture).join(".agents/mcp.toml");
    let mut document: toml::Value = std::fs::read_to_string(&path).unwrap().parse().unwrap();
    document["mcp_servers"][source]
        .as_table_mut()
        .unwrap()
        .insert("selection".into(), toml::Value::try_from(methods).unwrap());
    std::fs::write(path, toml::to_string(&document).unwrap()).unwrap();
}

fn require_source_in_workflow_only(fixture: &Fixture, source: &str, tool: &str) {
    restrict_source(fixture, source, &[]);
    crate::launch_fixture::require_mcp_leaf(&fixture.workspaces[0], "inspect_source", source, tool);
}

fn replace_late_catalog(fixture: &Fixture, mcp: &McpFixture, name: &'static str) {
    *mcp.control.name.lock().unwrap() = name;
    fixture.manager.configuration.invalidate_mcp_catalog(
        &crate::local_runtime::configuration::settings::SourceTarget::User,
        &McpServerId::new("late"),
    );
}

async fn wait_runtime_catalog(
    runtime: &crate::runtime::ConversationRuntime,
    publications: &mut tokio::sync::watch::Receiver<u64>,
    before: u64,
) {
    publications
        .wait_for(|revision| *revision > before)
        .await
        .unwrap();
    assert!(runtime.runtime_resources().revision().get() > 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bound_credential_rotation_fences_the_admitted_attempt_and_closes_after_last_lease() {
    bounded(async {
        let mcp = McpFixture::with_lifecycle(TOOL, true).await;
        let mut fixture = Fixture::with_session_count(Some(TOOL), 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let config = user_root(&fixture).join(".agents/mcp.toml");
        let write_binding = |credential| {
            std::fs::write(
                &config,
                format!("[mcp_servers.late]\nurl = {:?}\nheaders = {{ Authorization = {credential:?} }}\n", mcp.personal_endpoint),
            )
            .unwrap();
        };
        write_binding(OLD_CREDENTIAL);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.load(0).await.unwrap().unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let old = runtime.runtime_resources();
        let retained = old.capability().acquire_mcp_leases().unwrap();
        let mut closed = mcp.control.closed.subscribe();
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);

        runtime.submit_inbound(input("request-A: use the original MCP binding")).await.unwrap();
        fixture.gates[0].wait_entered().await;
        let admitted = runtime.configuration_cut().admitted_attempt.unwrap();
        write_binding(NEW_CREDENTIAL);
        let target = crate::local_runtime::configuration::settings::SourceTarget::User;
        fixture.manager.reconcile_configuration(&target).await.unwrap();
        let staged = settled(&fixture, 0).await;
        assert_eq!(staged.units.get(&ApplyUnit::Capabilities), Some(&UnitApplication::Ready));
        assert_eq!(runtime.runtime_resources().revision(), old.revision());
        assert_eq!(runtime.configuration_cut().admitted_attempt, Some(admitted));
        assert!(closed.borrow().is_empty());
        assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0);

        fixture.gates[0].release();
        settlement.wait().await;
        applied(&fixture, 0).await;
        let current = runtime.runtime_resources();
        assert_ne!(current.revision(), old.revision());
        assert_eq!(current.capability().tool_registry().definitions(), old.capability().tool_registry().definitions());
        assert!(mcp.control.credentials.lock().unwrap().is_empty());
        assert!(closed.borrow().is_empty(), "the independent old execution lease still owns close");

        runtime.submit_inbound(input("request-B: use the rotated MCP binding")).await.unwrap();
        fixture.gates[1].wait_entered().await;
        fixture.gates[1].release();
        settlement.wait().await;
        let requests = fixture.provider.request_bodies();
        assert_eq!(requests.len(), 4);
        assert!(!requests[1].contains("original binding business result"));
        assert!(requests[3].contains("rotated binding business result"));
        assert!(requests.iter().all(|request| !request.contains(OLD_CREDENTIAL) && !request.contains(NEW_CREDENTIAL)));
        assert_eq!(*mcp.control.credentials.lock().unwrap(), [NEW_CREDENTIAL]);
        assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 1);
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);

        drop(retained);
        closed.wait_for(|receipts| receipts.contains(&OLD_CREDENTIAL)).await.unwrap();
        runtime.capability().settle_ready_mcp_runtimes().await.unwrap();
        assert_eq!(*closed.borrow(), [OLD_CREDENTIAL]);
        fixture.close().await;
        assert_eq!(fixture.host.drain().await, [] as [String; 0]);
        assert_eq!(*closed.borrow(), [OLD_CREDENTIAL, NEW_CREDENTIAL]);
        mcp.close().await;
    }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn external_mcp_pause_and_regrant_never_revives_a_pinned_script() {
    use crate::local_runtime::configuration::settings::SourceTarget;
    for personal in [false, true] {
        bounded(async {
            let mcp = McpFixture::start().await;
            let mut fixture = Fixture::with_session_count(Some(TOOL), 0).await;
            let workspace = fixture.workspaces[0].clone();
            let (target, root) = if personal {
                (
                    SourceTarget::User,
                    fixture
                        .manager
                        .configuration
                        .source_bindings()
                        .home_directory
                        .join("rustx"),
                )
            } else {
                (
                    SourceTarget::Workspace {
                        directory: workspace.clone(),
                    },
                    workspace.clone(),
                )
            };
            let document = root.join(".agents/mcp.toml");
            std::fs::create_dir_all(document.parent().unwrap()).unwrap();
            let write = |paused| {
                std::fs::write(
                    &document,
                    format!(
                        "[mcp_servers.late]\nurl = {:?}\npaused = {paused}\n",
                        if personal {
                            &mcp.personal_endpoint
                        } else {
                            &mcp.endpoint
                        }
                    ),
                )
                .unwrap();
            };
            write(false);
            let session = create(&fixture).await;
            fixture.sessions.push(session.clone());
            fixture.load(0).await.unwrap().unwrap();
            let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
            let mut settlement = SettlementReceiptWait::capture(&runtime);
            runtime
                .submit_inbound(input("request-A: stale binding"))
                .await
                .unwrap();
            fixture.gates[0].wait_entered().await;
            for paused in [true, false] {
                write(paused);
                fixture
                    .manager
                    .reconcile_configuration(&target)
                    .await
                    .unwrap();
            }
            fixture.gates[0].release();
            settlement.wait().await;
            assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0, "{target:?}");
            applied(&fixture, 0).await;
            runtime
                .submit_inbound(input("request-B: renewed binding"))
                .await
                .unwrap();
            fixture.gates[1].wait_entered().await;
            fixture.gates[1].release();
            settlement.wait().await;
            assert_eq!(
                mcp.control.calls.load(Ordering::SeqCst),
                1,
                "{target:?}, discoveries={}, lists={}, requests={}",
                mcp.control.discovers.load(Ordering::SeqCst),
                mcp.control.lists.load(Ordering::SeqCst),
                fixture.provider.request_bodies().len()
            );
            fixture.close().await;
            mcp.close().await;
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn live_schema_recovery_preserves_whole_attempt_and_commits_authored_intent_after_it() {
    Box::pin(bounded(async {
        let mcp = McpFixture::start().await;
        let replacement = McpFixture::named("unadopted_tool").await;
        let mut fixture = Fixture::with_session_count(Some("read"), 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let frozen = runtime.runtime_resources();
        let mut publications = runtime.runtime_catalog_publications();
        let before = *publications.borrow();
        runtime
            .submit_inbound(input("request-A: frozen multi-step Attempt"))
            .await
            .unwrap();
        fixture.gates[0].wait_entered().await;
        let admitted = runtime.configuration_cut().admitted_attempt.unwrap();
        assert_script_contract(&runtime, &fixture.provider.request_bodies()[0], "string");

        *mcp.control.schema_kind.lock().unwrap() = "integer";
        runtime
            .capability()
            .mcp_invalidation()
            .lock()
            .advance(&McpServerId::new("late"));
        assert!(matches!(
            execute_current_tool(&runtime, serde_json::json!({"id":"old"}))
                .await
                .status,
            crate::tools::types::ToolExecutionStatus::Failed { .. }
        ));
        assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0);
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
        assert_eq!(runtime.runtime_resources().revision(), frozen.revision());
        assert_eq!(
            runtime.configuration_cut().admitted_attempt.unwrap(),
            admitted
        );

        std::fs::write(
            user_root(&fixture).join(".agents/mcp.toml"),
            format!(
                "[mcp_servers.late]\nurl = {:?}\n",
                replacement.personal_endpoint
            ),
        )
        .unwrap();
        write_guidance(&fixture, "unadopted instructions".into()).await;
        let pending = settled(&fixture, 0).await;
        assert!(
            pending
                .units
                .values()
                .any(|unit| *unit == UnitApplication::Ready)
        );
        let selected = crate::model::session::SessionModelConfig::of(
            crate::model::catalog::ModelRef::parse("local/b").unwrap(),
        );
        fixture
            .manager
            .set_model(&session.id, selected.clone())
            .await
            .unwrap();
        let pending = settled(&fixture, 0).await;
        assert!(
            pending
                .units
                .values()
                .any(|unit| *unit == UnitApplication::Ready)
        );
        assert_eq!(
            runtime.configuration_cut().admitted_attempt.unwrap(),
            admitted
        );

        let mut settlement = SettlementReceiptWait::capture(&runtime);
        fixture.gates[0].release();
        settlement.wait().await;
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        applied(&fixture, 0).await;
        let requests = fixture.provider.request_bodies();
        assert_eq!(
            requests.len(),
            2,
            "tool proposal and continuation belong to one frozen Attempt"
        );
        for request in &requests {
            assert_script_entry(request);
            assert!(!request.contains("unadopted instructions"));
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(request).unwrap()["model"],
                "a"
            );
        }
        assert_eq!(runtime.model_view().configured, selected);
        assert_ne!(runtime.runtime_resources().revision(), frozen.revision());
        assert_eq!(
            guidance(runtime.runtime_resources().project_context_files()),
            "unadopted instructions"
        );
        assert!(
            runtime
                .runtime_resources()
                .capability()
                .script_definitions()
                .any(|tool| tool.name == "unadopted_tool")
        );

        runtime
            .submit_inbound(input("request-B: committed authored intent"))
            .await
            .unwrap();
        fixture.gates[1].wait_entered().await;
        let requests = fixture.provider.request_bodies();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&requests[2]).unwrap()["model"],
            "b"
        );
        assert!(requests[2].contains("unadopted instructions"));
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        fixture.gates[1].release();
        settlement.wait().await;
        assert_eq!(
            mcp.control.lists.load(Ordering::SeqCst),
            2,
            "automatic publication never restarts completed live discovery"
        );
        fixture.close().await;
        mcp.close().await;
        replacement.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_runtime_catalog_publishes_before_the_next_attempt_without_input() {
    bounded(async {
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let mut publications = runtime.runtime_catalog_publications();
        let before = *publications.borrow();
        let history = runtime
            .tool_runtime()
            .durable_store()
            .read_events(None, 256)
            .unwrap()
            .events
            .len();
        *mcp.control.schema_kind.lock().unwrap() = "integer";
        runtime
            .capability()
            .mcp_invalidation()
            .lock()
            .advance(&McpServerId::new("late"));
        assert!(matches!(
            execute_current_tool(&runtime, serde_json::json!({"id":"old"}))
                .await
                .status,
            crate::tools::types::ToolExecutionStatus::Failed { .. }
        ));
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        assert_eq!(
            runtime
                .tool_runtime()
                .durable_store()
                .read_events(None, 256)
                .unwrap()
                .events
                .len(),
            history
        );
        assert!(matches!(
            execute_current_tool(&runtime, serde_json::json!({"id":42}))
                .await
                .status,
            crate::tools::types::ToolExecutionStatus::Success
        ));
        assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 1);
        runtime
            .submit_inbound(input("request-B: first request after live update"))
            .await
            .unwrap();
        fixture.gates[1].wait_entered().await;
        assert_script_contract(&runtime, &fixture.provider.request_bodies()[0], "integer");
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        fixture.gates[1].release();
        settlement.wait().await;
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unchanged_live_catalog_consumes_epoch_without_semantic_publication() {
    bounded(async {
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let original = runtime.configuration_cut();
        let publications = runtime.runtime_catalog_publications();
        let published = *publications.borrow();
        let mut observed = runtime.runtime_catalog_observations();
        let previous_observation = *observed.borrow();
        let history = runtime
            .tool_runtime()
            .durable_store()
            .read_events(None, 256)
            .unwrap()
            .events
            .len();
        runtime
            .capability()
            .mcp_invalidation()
            .lock()
            .advance(&McpServerId::new("late"));
        assert!(matches!(
            execute_current_tool(&runtime, serde_json::json!({"id":"unchanged"}))
                .await
                .status,
            crate::tools::types::ToolExecutionStatus::Success
        ));
        let discovered = runtime.capability().catalog_revision();
        assert!(
            discovered > previous_observation,
            "successful discovery has a new observation"
        );
        observed
            .wait_for(|revision| *revision >= discovered)
            .await
            .unwrap();
        let current = runtime.configuration_cut();
        assert_eq!(
            current.resources.capability().revision(),
            original.resources.capability().revision()
        );
        assert_eq!(current.resources.revision(), original.resources.revision());
        assert_eq!(current.binding_revision, original.binding_revision);
        assert_eq!(*publications.borrow(), published);
        assert!(!publications.has_changed().unwrap());
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        assert_eq!(
            runtime
                .tool_runtime()
                .durable_store()
                .read_events(None, 256)
                .unwrap()
                .events
                .len(),
            history
        );
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
        assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 1);
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_explicit_runtime_refresh_retains_last_good_without_automatic_retry() {
    bounded(async {
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let original = runtime.runtime_resources();
        mcp.control.fail.store(true, Ordering::SeqCst);
        assert!(runtime.refresh_runtime_catalogs().await.is_err());
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
        assert_eq!(
            runtime.runtime_resources().capability().revision(),
            original.capability().revision()
        );
        assert!(
            runtime
                .runtime_resources()
                .inspection()
                .resource_diagnostics
                .iter()
                .any(|diagnostic| diagnostic.field == "runtime.catalog")
        );
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        write_guidance(&fixture, "new authored instructions".into()).await;
        applied(&fixture, 0).await;
        let adopted = runtime.runtime_resources();
        assert_eq!(
            adopted.capability().tool_registry().definitions(),
            original.capability().tool_registry().definitions()
        );
        assert_eq!(
            adopted.capability().revision(),
            original.capability().revision()
        );
        let executor = |resources: &crate::runtime::resources::RuntimeResourceSnapshot| {
            resources
                .capability()
                .script_registrations()
                .find(|registration| registration.definition.name == TOOL)
                .unwrap()
                .executor
        };
        assert!(Arc::ptr_eq(&executor(&adopted), &executor(&original)));
        assert!(
            adopted
                .inspection()
                .resource_diagnostics
                .iter()
                .any(|diagnostic| diagnostic.field == "runtime.catalog")
        );
        assert_eq!(
            mcp.control.lists.load(Ordering::SeqCst),
            2,
            "context preparation and adoption cannot retry discovery"
        );
        assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0);
        mcp.control.fail.store(false, Ordering::SeqCst);
        *mcp.control.schema_kind.lock().unwrap() = "integer";
        let mut publications = runtime.runtime_catalog_publications();
        let before = *publications.borrow();
        runtime.refresh_runtime_catalogs().await.unwrap();
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 3);
        assert!(
            !runtime
                .runtime_resources()
                .inspection()
                .resource_diagnostics
                .iter()
                .any(|diagnostic| diagnostic.field == "runtime.catalog")
        );
        assert_eq!(
            guidance(runtime.runtime_resources().project_context_files()),
            "new authored instructions"
        );
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[tokio::test]
async fn first_submission_joins_unarmed_early_preparation_with_one_native_budget() {
    let mcp = McpFixture::start().await;
    let mut fixture = Fixture::with_session_count(None, 0).await;
    configure(&fixture, &[("late", &mcp)]);
    mcp.control.gate.arm();
    let session = create(&fixture).await;
    fixture.sessions.push(session.clone());
    let loading = fixture.load(0);
    tokio::time::timeout(
        std::time::Duration::from_secs(15),
        mcp.control.gate.entered(),
    )
    .await
    .unwrap();
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    tokio::task::yield_now().await;
    assert!(
        !loading.is_finished(),
        "early preparation has no elapsed-time deadline"
    );
    assert_eq!(
        fixture.provider.request_bodies(),
        [] as [std::string::String; 0]
    );
    tokio::time::resume();

    let connection = crate::app_server::connection::AppServerConnection::new(fixture.host.clone());
    super::super::protocol::initialize(&connection).await;
    assert!(matches!(
        super::super::protocol::call(
            &connection,
            700,
            crate::app_server::protocol::Method::SessionSubmissionIntent {
                session_id: session.id.clone(),
                node_id: session.active_node.clone(),
            }
        )
        .await,
        crate::app_server::protocol::MethodResult::SubmissionIntentAccepted {}
    ));
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    tokio::task::yield_now().await;
    assert!(
        !loading.is_finished(),
        "the first native receipt still allows its remaining budget"
    );
    tokio::time::resume();
    mcp.control.gate.release();
    bounded(loading).await.unwrap().unwrap();
    let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
    runtime
        .submit_inbound(input("request-B: first submission after preparation"))
        .await
        .unwrap();
    fixture.gates[1].wait_entered().await;
    assert_eq!(fixture.provider.request_bodies().len(), 1);
    assert_script_contract(&runtime, &fixture.provider.request_bodies()[0], "string");
    let mut settlement = SettlementReceiptWait::capture(&runtime);
    fixture.gates[1].release();
    settlement.wait().await;
    fixture.close().await;
    mcp.close().await;
}

#[tokio::test]
async fn submission_clock_survives_unload_handoff_and_competing_attach_claims() {
    let mcp = McpFixture::start().await;
    let mut fixture = Fixture::with_session_count(None, 0).await;
    configure(&fixture, &[("late", &mcp)]);
    let session = create(&fixture).await;
    fixture.sessions.push(session.clone());
    fixture.manager.load(&session.id, None).await.unwrap();
    fixture
        .manager
        .configuration_runtime(&session.id)
        .unwrap()
        .capability()
        .forget_cached_declarations();
    let id = session.active_conversation_id.clone();
    let probe = fixture.manager.probe(&id);
    probe.before_shutdown.arm();
    let unload = super::super::unload_task(&fixture, id.clone());
    probe.before_shutdown.entered().await;
    let received = crate::local_runtime::composition::SubmissionIntent::now();
    let latest_original_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    let received = fixture
        .manager
        .accept_submission_intent(&session.id, &session.active_node, received)
        .unwrap();
    fixture
        .manager
        .record_submission_intent(received)
        .await
        .unwrap();
    let competing = fixture.load(0);
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    tokio::task::yield_now().await;
    tokio::time::resume();
    mcp.control.gate.arm();
    probe.before_shutdown.release();
    bounded(mcp.control.gate.entered()).await;
    let deadline = {
        let registry = fixture.manager.registry.0.lock().unwrap();
        let super::super::super::Entry::Loading(flight) = &registry.entries[&id] else {
            panic!("the handoff retains one loading owner");
        };
        flight.startup.deadline().deadline().unwrap()
    };
    assert!(
        deadline <= latest_original_deadline,
        "handoff cannot restart the first submission budget"
    );
    let next = fixture
        .manager
        .accept_submission_intent(
            &session.id,
            &session.active_node,
            crate::local_runtime::composition::SubmissionIntent::now(),
        )
        .unwrap();
    fixture
        .manager
        .record_submission_intent(next)
        .await
        .unwrap();
    let second = fixture.load(0);
    {
        let registry = fixture.manager.registry.0.lock().unwrap();
        let super::super::super::Entry::Loading(flight) = &registry.entries[&id] else {
            panic!("loading");
        };
        assert_eq!(
            flight.startup.deadline().deadline(),
            Some(deadline),
            "another waiter cannot reset the clock"
        );
    }
    mcp.control.gate.release();
    bounded(unload).await.unwrap().unwrap();
    let competing = bounded(competing).await.unwrap().unwrap();
    let second = bounded(second).await.unwrap().unwrap();
    assert_eq!(competing.incarnation_id(), second.incarnation_id());
    assert_eq!(probe.compositions.load(Ordering::SeqCst), 2);
    assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
    fixture.close().await;
    mcp.close().await;
}

/// Both manager retirement paths cancel the real unarmed HTTP preparation;
/// its late server answer cannot publish a resident or start a provider request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unload_and_drain_cancel_unarmed_loading_and_retire_bound_receipts() {
    bounded(async {
        for (drain, with_receipt) in [(false, false), (true, false), (false, true), (true, true)] {
            let mcp = McpFixture::start().await;
            let mut fixture = Fixture::with_session_count(None, 0).await;
            configure(&fixture, &[("late", &mcp)]);
            mcp.control.gate.arm();
            let session = create(&fixture).await;
            fixture.sessions.push(session.clone());
            let loading = fixture.load(0);
            mcp.control.gate.entered().await;
            assert!(!loading.is_finished());
            assert_eq!(
                fixture.provider.request_bodies(),
                [] as [std::string::String; 0]
            );
            let probe = fixture.manager.probe(&session.active_conversation_id);
            let receipt = if with_receipt {
                probe.before_submission_registration.arm();
                let connection =
                    crate::app_server::connection::AppServerConnection::new(fixture.host.clone());
                super::super::protocol::initialize(&connection).await;
                let receipt =
                    connection.admitted_request_for_test(crate::app_server::protocol::Request {
                        jsonrpc: crate::app_server::protocol::JsonRpcVersion::V2,
                        id: crate::app_server::protocol::RequestId::Integer(731),
                        call: crate::app_server::protocol::Method::SessionSubmissionIntent {
                            session_id: session.id.clone(),
                            node_id: session.active_node.clone(),
                        },
                    });
                probe.before_submission_registration.entered().await;
                Some(receipt)
            } else {
                None
            };
            if drain {
                assert_eq!(
                    fixture.manager.drain_all_runtimes().await,
                    [] as [std::string::String; 0]
                );
            } else {
                fixture
                    .manager
                    .unload(&session.active_conversation_id)
                    .await
                    .unwrap();
            }
            assert!(matches!(loading.await.unwrap(), Err(
                crate::local_runtime::session_runtime_manager::RuntimeManagerError::LoadingCancelled
            )));
            assert!(fixture.manager.is_empty());
            if let Some(receipt) = receipt {
                probe.before_submission_registration.release();
                assert!(matches!(
                    receipt.await.produced(),
                    crate::app_server::protocol::Response::Failure(_)
                ));
            }
            assert!(
                fixture.manager.is_empty(),
                "an old bound receipt cannot resurrect cancelled initialization"
            );
            assert_eq!(probe.compositions.load(Ordering::SeqCst), 1);
            assert!(fixture.manager.configuration_runtime(&session.id).is_none());
            let mut completed = mcp.control.completed.subscribe();
            mcp.control.gate.release();
            completed
                .wait_for(|completed| *completed == 1)
                .await
                .unwrap();
            assert!(
                fixture.manager.is_empty(),
                "late live result cannot activate a retired load"
            );
            assert_eq!(
                fixture.provider.request_bodies(),
                [] as [std::string::String; 0]
            );
            assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);
            fixture.close().await;
            mcp.close().await;
        }
    })
    .await;
}

#[tokio::test]
async fn first_unpolled_submission_receipt_keeps_its_absolute_deadline() {
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::{
        JsonRpcVersion, Method, MethodResult, Request, RequestId, Response,
    };

    let mcp = McpFixture::start().await;
    let mut fixture = Fixture::with_session_count(None, 0).await;
    configure(&fixture, &[("late", &mcp)]);
    mcp.control.gate.arm();
    let session = create(&fixture).await;
    fixture.sessions.push(session.clone());
    let loading = fixture.load(0);
    bounded(mcp.control.gate.entered()).await;
    let connection = AppServerConnection::new(fixture.host.clone());
    super::super::protocol::initialize(&connection).await;
    tokio::time::pause();
    let accepted = tokio::time::Instant::now();
    let first = connection.admitted_request_for_test(Request {
        jsonrpc: JsonRpcVersion::V2,
        id: RequestId::Integer(701),
        call: Method::SessionSubmissionIntent {
            session_id: session.id.clone(),
            node_id: session.active_node.clone(),
        },
    });
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    let second = connection.admitted_request_for_test(Request {
        jsonrpc: JsonRpcVersion::V2,
        id: RequestId::Integer(702),
        call: Method::SessionSubmissionIntent {
            session_id: session.id.clone(),
            node_id: session.active_node.clone(),
        },
    });
    let later = second.await;
    assert!(matches!(later.produced(), Response::Success(success)
        if matches!(success.result, MethodResult::SubmissionIntentAccepted {})));
    let earlier = first.await;
    assert!(matches!(earlier.produced(), Response::Success(success)
        if matches!(success.result, MethodResult::SubmissionIntentAccepted {})));
    {
        let registry = fixture.manager.registry.0.lock().unwrap();
        let super::super::super::Entry::Loading(flight) =
            &registry.entries[&session.active_conversation_id]
        else {
            panic!("held discovery remains loading");
        };
        assert_eq!(
            flight.startup.deadline().deadline(),
            Some(
                accepted
                    .checked_add(std::time::Duration::from_secs(15))
                    .unwrap()
            )
        );
    }
    tokio::time::advance(std::time::Duration::from_secs(4)).await;
    tokio::task::yield_now().await;
    assert!(!loading.is_finished());
    assert_eq!(
        fixture.provider.request_bodies(),
        [] as [std::string::String; 0]
    );
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    tokio::time::resume();
    bounded(loading).await.unwrap().unwrap();
    assert_eq!(fixture.manager.diagnostics().loaded, 1);
    let mut completed = mcp.control.completed.subscribe();
    mcp.control.gate.release();
    bounded(completed.wait_for(|completed| *completed == 1))
        .await
        .unwrap();
    fixture.manager.load(&session.id, None).await.unwrap();
    assert_eq!(fixture.provider.request_bodies(), [] as [String; 0]);
    fixture.close().await;
    mcp.close().await;
}

#[tokio::test]
async fn accepted_exact_node_clock_precedes_blocked_catalog_lookup() {
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::{
        JsonRpcVersion, Method, MethodResult, Request, RequestId, Response,
    };

    let mcp = McpFixture::start().await;
    let mut fixture = Fixture::with_session_count(None, 0).await;
    configure(&fixture, &[("late", &mcp)]);
    mcp.control.gate.arm();
    let session = create(&fixture).await;
    fixture.sessions.push(session.clone());
    let loading = fixture.load(0);
    bounded(mcp.control.gate.entered()).await;
    let connection = AppServerConnection::new(fixture.host.clone());
    super::super::protocol::initialize(&connection).await;
    let catalog = fixture.manager.sessions.catalog.lock().await;
    let wrong_node = crate::local_runtime::session::SessionNodeId::new(
        "node_0199c989-03a0-7000-8000-000000000099",
    );
    let wrong = connection.admitted_request_for_test(Request {
        jsonrpc: JsonRpcVersion::V2,
        id: RequestId::Integer(711),
        call: Method::SessionSubmissionIntent {
            session_id: session.id.clone(),
            node_id: wrong_node,
        },
    });
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    {
        let registry = fixture.manager.registry.0.lock().unwrap();
        let super::super::super::Entry::Loading(flight) =
            &registry.entries[&session.active_conversation_id]
        else {
            panic!("unarmed selected source remains loading");
        };
        assert_eq!(flight.startup.deadline().deadline(), None);
    }
    assert!(!loading.is_finished());
    tokio::time::resume();
    drop(catalog);
    assert!(matches!(
        bounded(wrong).await.produced(),
        Response::Failure(_)
    ));

    let catalog = fixture.manager.sessions.catalog.lock().await;
    let flight = {
        let registry = fixture.manager.registry.0.lock().unwrap();
        let super::super::super::Entry::Loading(flight) =
            &registry.entries[&session.active_conversation_id]
        else {
            panic!("the exact-node receipt must join the held preparation");
        };
        flight.clone()
    };
    let first = connection.admitted_request_for_test(Request {
        jsonrpc: JsonRpcVersion::V2,
        id: RequestId::Integer(712),
        call: Method::SessionSubmissionIntent {
            session_id: session.id.clone(),
            node_id: session.active_node.clone(),
        },
    });
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(20)).await;
    tokio::task::yield_now().await;
    assert!(flight.startup.deadline().has_expired());
    assert_eq!(
        fixture.provider.request_bodies(),
        [] as [std::string::String; 0]
    );
    tokio::time::resume();
    let mut completed = mcp.control.completed.subscribe();
    mcp.control.gate.release();
    bounded(completed.wait_for(|completed| *completed == 1))
        .await
        .unwrap();
    drop(catalog);
    bounded(flight.wait()).await.operation_result().unwrap();
    assert!(
        matches!(bounded(first).await.produced(), Response::Success(success)
        if matches!(success.result, MethodResult::SubmissionIntentAccepted {}))
    );
    bounded(loading).await.unwrap().unwrap();
    assert_eq!(fixture.manager.diagnostics().loaded, 1);
    assert_eq!(fixture.provider.request_bodies(), [] as [String; 0]);
    fixture.close().await;
    mcp.close().await;
}

#[tokio::test]
async fn cold_attach_consumes_an_accepted_receipt_before_starting_mcp() {
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::{JsonRpcVersion, Method, Request, RequestId, Response};

    let mcp = McpFixture::start().await;
    let mut fixture = Fixture::with_session_count(None, 0).await;
    configure(&fixture, &[("late", &mcp)]);
    mcp.control.gate.arm();
    let session = create(&fixture).await;
    fixture.sessions.push(session.clone());
    let probe = fixture.manager.probe(&session.active_conversation_id);
    probe.before_submission_registration.arm();
    let connection = AppServerConnection::new(fixture.host.clone());
    super::super::protocol::initialize(&connection).await;
    tokio::time::pause();
    let accepted = tokio::time::Instant::now();
    let receipt = connection.admitted_request_for_test(Request {
        jsonrpc: JsonRpcVersion::V2,
        id: RequestId::Integer(721),
        call: Method::SessionSubmissionIntent {
            session_id: session.id.clone(),
            node_id: session.active_node.clone(),
        },
    });
    tokio::time::resume();
    bounded(probe.before_submission_registration.entered()).await;
    let loading = fixture.load(0);
    bounded(mcp.control.gate.entered()).await;
    {
        let registry = fixture.manager.registry.0.lock().unwrap();
        let super::super::super::Entry::Loading(flight) =
            &registry.entries[&session.active_conversation_id]
        else {
            panic!("held MCP preparation");
        };
        assert_eq!(
            flight.startup.deadline().deadline(),
            Some(
                accepted
                    .checked_add(std::time::Duration::from_secs(15))
                    .unwrap()
            )
        );
    }
    probe.before_submission_registration.release();
    assert!(matches!(
        bounded(receipt).await.produced(),
        Response::Success(_)
    ));
    mcp.control.gate.release();
    bounded(loading).await.unwrap().unwrap();
    assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture.provider.request_bodies(),
        [] as [std::string::String; 0]
    );
    assert!(
        fixture
            .manager
            .registry
            .0
            .lock()
            .unwrap()
            .submission_receipts
            .is_empty()
    );
    fixture.close().await;
    mcp.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_drain_fences_accepted_cold_and_loading_submission_receipts() {
    bounded(async {
        for already_loading in [false, true] {
            let mcp = McpFixture::start().await;
            let mut fixture = Fixture::with_session_count(None, 0).await;
            configure(&fixture, &[("late", &mcp)]);
            mcp.control.gate.arm();
            let session = create(&fixture).await;
            fixture.sessions.push(session.clone());
            let loading = if already_loading {
                let loading = fixture.load(0);
                mcp.control.gate.entered().await;
                Some(loading)
            } else { None };
            let probe = fixture.manager.probe(&session.active_conversation_id);
            probe.before_submission_registration.arm();
            let connection = crate::app_server::connection::AppServerConnection::new(fixture.host.clone());
            super::super::protocol::initialize(&connection).await;
            let receipt = connection.admitted_request_for_test(crate::app_server::protocol::Request {
                jsonrpc:crate::app_server::protocol::JsonRpcVersion::V2,
                id:crate::app_server::protocol::RequestId::Integer(741),
                call:crate::app_server::protocol::Method::SessionSubmissionIntent {
                    session_id:session.id.clone(), node_id:session.active_node.clone(),
                },
            });
            probe.before_submission_registration.entered().await;
            let compositions = probe.compositions.load(Ordering::SeqCst);
            let second_owner = fixture.host.admit_request(
                crate::app_server::RequestLane::Control, std::convert::identity,
            ).unwrap();
            fixture.host.begin_drain();
            let host = fixture.host.clone();
            let draining = tokio::spawn(async move {host.drain().await});
            if let Some(loading) = loading {
                assert!(matches!(loading.await.unwrap(), Err(
                    crate::local_runtime::session_runtime_manager::RuntimeManagerError::LoadingCancelled
                )));
            }
            assert!(fixture.manager.is_empty());
            probe.before_submission_registration.release();
            assert!(matches!(receipt.await.produced(), crate::app_server::protocol::Response::Failure(_)));
            assert!(fixture.manager.is_empty());
            assert_eq!(probe.compositions.load(Ordering::SeqCst), compositions);
            assert_eq!(fixture.provider.request_bodies(), [] as [std::string::String; 0]);
            assert!(!draining.is_finished(), "the second native request still prevents the final inventory");
            if already_loading {
                let mut completed = mcp.control.completed.subscribe();
                mcp.control.gate.release();
                completed.wait_for(|completed| *completed == 1).await.unwrap();
            }
            assert_eq!(fixture.provider.request_bodies(), [] as [std::string::String; 0]);
            drop(second_owner);
            assert_eq!(draining.await.unwrap(), [] as [std::string::String; 0]);
            assert!(fixture.manager.is_empty());
            assert!(fixture.manager.registry.0.lock().unwrap().submission_receipts.is_empty());
            fixture.close().await;
            mcp.close().await;
        }
    }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_initialization_receipt_cannot_follow_retry_and_resurrect_after_unload() {
    bounded(async {
        let mcp = McpFixture::named("not_the_selected_tool").await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let config_path = fixture.workspaces[0].join("rustx.toml");
        let mut config: toml::Value = std::fs::read_to_string(&config_path)
            .unwrap()
            .parse()
            .unwrap();
        restrict_source(&fixture, "late", &[TOOL]);
        config.as_table_mut().unwrap().insert(
            "mcp_startup_policy".into(),
            toml::toml! { wait_timeout_seconds = 60 }.into(),
        );
        std::fs::write(config_path, toml::to_string_pretty(&config).unwrap()).unwrap();
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        let probe = fixture.manager.probe(&session.active_conversation_id);
        probe.before_submission_registration.arm();
        let connection =
            crate::app_server::connection::AppServerConnection::new(fixture.host.clone());
        super::super::protocol::initialize(&connection).await;
        let receipt = connection.admitted_request_for_test(crate::app_server::protocol::Request {
            jsonrpc: crate::app_server::protocol::JsonRpcVersion::V2,
            id: crate::app_server::protocol::RequestId::Integer(751),
            call: crate::app_server::protocol::Method::SessionSubmissionIntent {
                session_id: session.id.clone(),
                node_id: session.active_node.clone(),
            },
        });
        probe.before_submission_registration.entered().await;
        assert!(
            fixture.load(0).await.unwrap().is_err(),
            "complete live absence rejects the exact selection"
        );
        assert!(
            fixture
                .manager
                .registry
                .0
                .lock()
                .unwrap()
                .failed_submissions
                .contains_key(&session.active_conversation_id)
        );
        fixture
            .manager
            .unload(&session.active_conversation_id)
            .await
            .unwrap();
        assert!(fixture.manager.is_empty());
        replace_late_catalog(&fixture, &mcp, TOOL);
        fixture.load(0).await.unwrap().unwrap();
        fixture
            .manager
            .unload(&session.active_conversation_id)
            .await
            .unwrap();
        assert!(fixture.manager.is_empty());
        probe.before_submission_registration.release();
        assert!(matches!(
            receipt.await.produced(),
            crate::app_server::protocol::Response::Failure(_)
        ));
        assert!(fixture.manager.is_empty());
        assert_eq!(probe.compositions.load(Ordering::SeqCst), 2);
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        assert!(
            fixture
                .manager
                .registry
                .0
                .lock()
                .unwrap()
                .submission_receipts
                .is_empty()
        );
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[test]
#[allow(clippy::too_many_lines)]
fn durable_recovery_receipt_precedes_later_send_and_bounds_initial_mcp() {
    use crate::app_server::connection::AppServerConnection;
    use crate::app_server::protocol::{Method, MethodResult};
    use crate::durable::InboxStore;

    let exercise = |adopted| async move {
        let late = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &late)]);
        late.control.gate.arm();
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        {
            let access = fixture
                .manager
                .sessions
                .acquire_session(&session.id, None)
                .await
                .unwrap();
            let store = crate::durable::SqliteConversationStore::open(
                session.active_conversation_id.clone(),
                &access.database_path,
            )
            .unwrap();
            let accepted = store
                .accept_inbound(crate::durable::InboundDraft {
                    message_id: None,
                    source: crate::message::types::UserSource::Human,
                    kind: crate::message::types::InboundKind::Message,
                    content: input("request-B: accepted work awaiting native recovery"),
                    timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                    correlation: None,
                })
                .unwrap();
            if adopted {
                store.adopt_pending_batch(accepted.sequence, None).unwrap();
                assert_eq!(
                    store.load_pending().unwrap(),
                    [] as [crate::durable::inbox::PendingInboundItem; 0]
                );
            }
        }
        let connection = AppServerConnection::new(fixture.host.clone());
        super::super::protocol::initialize(&connection).await;
        let probe = fixture.manager.probe(&session.active_conversation_id);
        probe.before_recovery_inspection.arm();
        tokio::time::pause();
        let received = tokio::time::Instant::now();
        let loading = fixture.load(0);
        probe.before_recovery_inspection.entered().await;
        tokio::time::advance(std::time::Duration::from_secs(10)).await;
        assert!(matches!(
            super::super::protocol::call(
                &connection,
                790,
                Method::SessionSubmissionIntent {
                    session_id: session.id.clone(),
                    node_id: session.active_node.clone(),
                }
            )
            .await,
            MethodResult::SubmissionIntentAccepted {}
        ));
        let startup = {
            let registry = fixture.manager.registry.0.lock().unwrap();
            let super::super::super::Entry::Loading(flight) =
                &registry.entries[&session.active_conversation_id]
            else {
                panic!("recovery inspection remains held");
            };
            flight.startup.clone()
        };
        assert_eq!(
            startup.deadline().deadline(),
            received.checked_add(std::time::Duration::from_secs(25))
        );
        probe.before_recovery_inspection.release();
        let transport_started = std::time::Instant::now();
        while !*late.control.gate.entered.borrow() {
            assert!(transport_started.elapsed() < std::time::Duration::from_secs(15));
            tokio::task::yield_now().await;
        }
        let deadline = received
            .checked_add(std::time::Duration::from_secs(15))
            .unwrap();
        assert_eq!(startup.deadline().deadline(), Some(deadline));
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        let remaining = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .unwrap();
        tokio::time::advance(
            remaining
                .checked_sub(std::time::Duration::from_millis(1))
                .unwrap(),
        )
        .await;
        tokio::task::yield_now().await;
        assert!(!loading.is_finished());
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        tokio::time::advance(std::time::Duration::from_millis(1)).await;
        tokio::time::resume();
        bounded(loading).await.unwrap().unwrap();
        assert_eq!(fixture.manager.diagnostics().loaded, 1);
        let mut completed = late.control.completed.subscribe();
        late.control.gate.release();
        bounded(completed.wait_for(|completed| *completed == 1))
            .await
            .unwrap();
        fixture.manager.load(&session.id, None).await.unwrap();
        bounded(fixture.gates[1].wait_entered()).await;
        fixture.gates[1].release();
        fixture.close().await;
        late.close().await;
    };
    for adopted in [false, true] {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(exercise(adopted));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn live_catalog_publication_never_parks_on_background_ownership() {
    bounded(async {
        struct ReleaseCommit(Arc<crate::tools::background::test_sync::CommitBoundaryHook>);
        impl Drop for ReleaseCommit {
            fn drop(&mut self) {
                self.0.proceed();
            }
        }
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        let probe = fixture.manager.probe(&session.active_conversation_id);
        probe.status_before_wait.arm();
        fixture.manager.load(&session.id, None).await.unwrap();
        probe.status_before_wait.entered().await;
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let mut status_changes = fixture.manager.status_notifications();
        let mut publications = runtime.runtime_catalog_publications();
        let before = *publications.borrow();
        let background = runtime.tool_runtime().background().clone();
        let hook = Arc::new(crate::tools::background::test_sync::CommitBoundaryHook::default());
        background.install_commit_boundary_hook(hook.clone());
        let _release_commit = ReleaseCommit(hook.clone());
        let (executor, mut started, release) =
            super::automatic_commit::GatedBackgroundExecutor::new();
        let executor: Arc<dyn crate::tools::executor::ToolExecutor> = Arc::new(executor);
        let invocation = crate::tools::types::ToolInvocation {
            id: crate::tools::types::ToolInvocationId::Agent {
                call_id: crate::runtime::identity::ToolCallId::new("catalog-background-owner"),
            },
            tool_id: crate::runtime::identity::ToolId::new("tool-bash"),
            tool_name: "bash".into(),
            mode: crate::tools::types::ToolInvocationMode::Background,
            arguments: serde_json::json!({}),
        };
        let prepared = background
            .prepare_dispatch(
                &invocation,
                &executor,
                crate::tools::environment::ToolEnvironment::new(),
            )
            .unwrap();
        let committing = background.clone();
        let commit = tokio::task::spawn_blocking(move || {
            committing.commit_dispatch(prepared, &crate::runtime::CancellationSignal::new())
        });
        let entered = hook.clone();
        tokio::task::spawn_blocking(move || entered.wait_entered())
            .await
            .unwrap();
        assert!(fixture.manager.thread_statuses(vec![session.active_conversation_id.clone()]).await.is_err(),"a long native source lock makes reads unavailable without parking Coordinator");
        loop {if matches!(status_changes.recv().await.unwrap(),crate::local_runtime::session_runtime_manager::status::ThreadStatusEvent::ResyncRequired){break;}}
        probe.status_before_wait.release();
        *mcp.control.schema_kind.lock().unwrap() = "integer";
        runtime
            .capability()
            .mcp_invalidation()
            .lock()
            .advance(&McpServerId::new("late"));
        assert!(matches!(
            execute_current_tool(&runtime, serde_json::json!({"id":"old"}))
                .await
                .status,
            crate::tools::types::ToolExecutionStatus::Failed { .. }
        ));
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        assert!(
            !commit.is_finished(),
            "the background ownership mutex remains parked"
        );
        assert!(runtime.configuration_cut().admitted_attempt.is_none());
        assert_eq!(fixture.provider.request_bodies(), [] as [std::string::String; 0]);
        hook.proceed();
        let crate::tools::background::BackgroundDispatchOutcome::Accepted { execution_id, .. } =
            commit.await.unwrap().unwrap()
        else {
            panic!("background ownership commits once released");
        };
        started.wait_for(|started| *started).await.unwrap();
        release.send_replace(true);
        background.wait_until_settled(&execution_id).await;
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);
        assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0);
        assert_eq!(fixture.provider.request_bodies(), [] as [std::string::String; 0]);
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)]
async fn live_catalog_busy_frontier_defers_existing_admission_without_parking_controls() {
    bounded(async {
        use crate::runtime::conversation_runtime::Gate;
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let mut publications = runtime.runtime_catalog_publications();
        let before = *publications.borrow();
        let admission = Arc::new(Gate::default());
        let release_admission = admission.arm_scoped();
        runtime.install_admission_gate(admission.clone());
        let submitting = runtime.clone();
        let submit = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(
                submitting.submit_inbound(input("request-B: pending before catalog publication")),
            )
        });
        super::super::gate_entered(&admission).await;
        let frontier = Arc::new(Gate::default());
        let release_frontier = frontier.arm_scoped();
        let lifecycle = runtime.lifecycle();
        let holding = frontier.clone();
        let held =
            tokio::task::spawn_blocking(move || lifecycle.with_running_commit(|| holding.enter()));
        super::super::gate_entered(&frontier).await;
        *mcp.control.schema_kind.lock().unwrap() = "integer";
        runtime
            .capability()
            .mcp_invalidation()
            .lock()
            .advance(&McpServerId::new("late"));
        assert!(matches!(
            execute_current_tool(&runtime, serde_json::json!({"id":"old"}))
                .await
                .status,
            crate::tools::types::ToolExecutionStatus::Failed { .. }
        ));
        drop(release_admission);
        runtime.runtime_catalog_blocked().await;
        assert_eq!(*publications.borrow(), before);
        assert!(runtime.has_pending_runtime_catalog());
        *mcp.control.schema_kind.lock().unwrap() = "number";
        runtime
            .capability()
            .mcp_invalidation()
            .lock()
            .advance(&McpServerId::new("late"));
        assert!(matches!(
            execute_current_tool(&runtime, serde_json::json!({"id":"old"}))
                .await
                .status,
            crate::tools::types::ToolExecutionStatus::Failed { .. }
        ));
        submit.await.unwrap().unwrap();
        assert!(runtime.configuration_cut().admitted_attempt.is_none());
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 3);
        drop(release_frontier);
        held.await.unwrap().unwrap();
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        fixture.gates[1].wait_entered().await;
        assert_eq!(fixture.provider.request_bodies().len(), 1);
        assert_script_contract(&runtime, &fixture.provider.request_bodies()[0], "number");
        assert!(!runtime.has_pending_runtime_catalog());
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        fixture.gates[1].release();
        settlement.wait().await;
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 3);
        assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0);
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_retires_successful_refresh_queued_behind_an_active_attempt() {
    bounded(async {
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        runtime
            .submit_inbound(input("request-B: active while refresh completes"))
            .await
            .unwrap();
        fixture.gates[1].wait_entered().await;
        let admitted = runtime.configuration_cut().admitted_attempt.unwrap();
        let revision = runtime.runtime_resources().revision();
        runtime.refresh_runtime_catalogs().await.unwrap();
        assert!(runtime.has_pending_runtime_catalog());
        assert_eq!(runtime.runtime_resources().revision(), revision);
        assert_eq!(
            runtime.configuration_cut().admitted_attempt.as_ref(),
            Some(&admitted)
        );
        assert_eq!(
            mcp.control.lists.load(Ordering::SeqCst),
            2,
            "startup and one distinct refreshed generation completed"
        );
        let drained = Arc::new(tokio::sync::Notify::new());
        runtime.install_drain_signals(Arc::new(tokio::sync::Notify::new()), drained.clone());
        let shutting = runtime.clone();
        let shutdown = tokio::spawn(async move { shutting.shutdown().await });
        drained.notified().await;
        fixture.gates[1].release();
        shutdown.await.unwrap().unwrap();
        assert!(!runtime.has_pending_runtime_catalog());
        assert_eq!(runtime.capability().pending_mcp_retirements(), 0);
        assert_eq!(runtime.runtime_resources().revision(), revision);
        assert_eq!(fixture.provider.request_bodies().len(), 1);
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn superseded_refresh_completion_cannot_publish_into_authored_source_binding() {
    bounded(async {
        use crate::runtime::conversation_runtime::Gate;
        for fails in [false, true] {
            let original = McpFixture::start().await;
            let replacement = McpFixture::named("replacement_echo").await;
            let mut fixture = Fixture::with_session_count(None, 0).await;
            configure(&fixture, &[("late", &original)]);
            let session = create(&fixture).await;
            fixture.sessions.push(session.clone());
            fixture.manager.load(&session.id, None).await.unwrap();
            let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
            let completed = Arc::new(Gate::default());
            let release = completed.arm_scoped();
            runtime.install_runtime_refresh_completed_gate(completed.clone());
            original.control.fail.store(fails, Ordering::SeqCst);
            let refreshing = runtime.clone();
            let refresh = tokio::spawn(async move { refreshing.refresh_runtime_catalogs().await });
            super::super::gate_entered(&completed).await;
            std::fs::write(
                user_root(&fixture).join(".agents/mcp.toml"),
                format!(
                    "[mcp_servers.late]\nurl = {:?}\n",
                    replacement.personal_endpoint
                ),
            )
            .unwrap();
            write_guidance(&fixture, "adopted replacement instructions".into()).await;
            applied(&fixture, 0).await;
            let adopted = runtime.configuration_cut();
            assert!(
                adopted
                    .resources
                    .capability()
                    .script_definitions()
                    .any(|tool| tool.name == "replacement_echo")
            );
            drop(release);
            assert!(refresh.await.unwrap().is_err());
            let current = runtime.configuration_cut();
            assert_eq!(current.binding_revision, adopted.binding_revision);
            assert_eq!(current.resources.revision(), adopted.resources.revision());
            assert_eq!(
                current.resources.capability().revision(),
                adopted.resources.capability().revision()
            );
            assert!(
                current
                    .resources
                    .inspection()
                    .resource_diagnostics
                    .iter()
                    .all(|diagnostic| diagnostic.field != "runtime.catalog")
            );
            assert_eq!(
                fixture.provider.request_bodies(),
                [] as [std::string::String; 0]
            );
            assert_eq!(original.control.lists.load(Ordering::SeqCst), 2);
            assert_eq!(replacement.control.lists.load(Ordering::SeqCst), 1);
            fixture.close().await;
            original.close().await;
            replacement.close().await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pending_success_publishes_without_erasing_newer_explicit_refresh_failure() {
    bounded(async {
        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        runtime
            .submit_inbound(input("request-B: hold the publication cut"))
            .await
            .unwrap();
        fixture.gates[1].wait_entered().await;
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        let mut publications = runtime.runtime_catalog_publications();
        let before = *publications.borrow();
        runtime.refresh_runtime_catalogs().await.unwrap();
        assert!(runtime.has_pending_runtime_catalog());
        mcp.control.fail.store(true, Ordering::SeqCst);
        assert!(runtime.refresh_runtime_catalogs().await.is_err());
        let failure = catalog_failure(&runtime).unwrap();
        assert!(failure.starts_with("last explicit MCP refresh failed:"));
        assert!(runtime.has_pending_runtime_catalog());
        fixture.gates[1].release();
        settlement.wait().await;
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        assert!(!runtime.has_pending_runtime_catalog());
        assert_eq!(catalog_failure(&runtime).as_ref(), Some(&failure));
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 3);
        assert_eq!(fixture.provider.request_bodies().len(), 1);
        write_guidance(&fixture, "context after retained success".into()).await;
        applied(&fixture, 0).await;
        assert_eq!(catalog_failure(&runtime).as_ref(), Some(&failure));
        mcp.control.fail.store(false, Ordering::SeqCst);
        let before = *publications.borrow();
        runtime.refresh_runtime_catalogs().await.unwrap();
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        assert!(catalog_failure(&runtime).is_none());
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 4);
        assert_eq!(fixture.provider.request_bodies().len(), 1);
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

async fn reconcile_mcp_catalog(
    connection: &crate::app_server::connection::AppServerConnection,
    target: &crate::local_runtime::configuration::settings::SourceTarget,
    request_id: i64,
) {
    use crate::app_server::protocol::{Method, MethodResult};
    assert!(matches!(
        super::super::protocol::call(
            connection,
            request_id,
            Method::ConfigurationReconcile {
                target: target.clone(),
            },
        )
        .await,
        MethodResult::ConfigurationReceipt { .. }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn public_reconcile_retries_retained_failure_after_older_success_publication() {
    bounded(async {
        use crate::app_server::connection::AppServerConnection;
        use crate::local_runtime::configuration::settings::SourceTarget;
        use crate::runtime::conversation_runtime::Gate;

        let mcp = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("late", &mcp)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let connection = AppServerConnection::new(fixture.host.clone());
        super::super::protocol::initialize(&connection).await;
        let target = SourceTarget::Workspace {
            directory: fixture.workspaces[0].clone(),
        };
        runtime
            .submit_inbound(input("request-B: hold the public refresh publication cut"))
            .await
            .unwrap();
        fixture.gates[1].wait_entered().await;
        let admitted = runtime.configuration_cut().admitted_attempt.unwrap();
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        let mut publications = runtime.runtime_catalog_publications();
        let before = *publications.borrow();

        runtime
            .capability()
            .mcp_invalidation()
            .lock()
            .advance(&McpServerId::new("late"));
        let completed = Arc::new(Gate::default());
        let release = completed.arm_scoped();
        runtime.install_runtime_refresh_completed_gate(completed.clone());
        reconcile_mcp_catalog(&connection, &target, 100).await;
        super::super::gate_entered(&completed).await;
        drop(release);
        while !runtime.has_pending_runtime_catalog() {
            tokio::task::yield_now().await;
        }
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 2);

        mcp.control.fail.store(true, Ordering::SeqCst);
        reconcile_mcp_catalog(&connection, &target, 101).await;
        let failure = loop {
            if let Some(failure) = catalog_failure(&runtime) {
                break failure;
            }
            tokio::task::yield_now().await;
        };
        assert!(failure.starts_with("last explicit MCP refresh failed:"));
        assert!(runtime.has_pending_runtime_catalog());
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 3);
        assert_eq!(runtime.configuration_cut().admitted_attempt, Some(admitted));
        fixture.gates[1].release();
        settlement.wait().await;
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        assert!(!runtime.has_pending_runtime_catalog());
        assert_eq!(catalog_failure(&runtime).as_ref(), Some(&failure));
        assert!(!runtime.capability().needs_mcp_refresh());
        assert!(
            runtime
                .runtime_resources()
                .capability_availability()
                .iter()
                .any(|(source, state)| matches!(source,
                crate::capabilities::ToolSourceId::Mcp(id) if id == &McpServerId::new("late"))
                    && matches!(state, crate::capabilities::CapabilitySourceState::Ready))
        );
        assert_eq!(fixture.provider.request_bodies().len(), 1);

        mcp.control.fail.store(false, Ordering::SeqCst);
        mcp.control.gate.arm();
        let before = *publications.borrow();
        reconcile_mcp_catalog(&connection, &target, 102).await;
        let reached = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            mcp.control.gate.entered(),
        )
        .await;
        if reached.is_err() {
            let listings = mcp.control.lists.load(Ordering::SeqCst);
            mcp.control.gate.release();
            fixture.close().await;
            mcp.close().await;
            panic!("public R3 must retry the retained current failure; listings={listings}");
        }
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 4);
        assert_eq!(catalog_failure(&runtime).as_ref(), Some(&failure));
        mcp.control.gate.release();
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        assert!(catalog_failure(&runtime).is_none());
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 4);
        assert_eq!(mcp.control.calls.load(Ordering::SeqCst), 0);
        assert_eq!(fixture.provider.request_bodies().len(), 1);
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

fn catalog_failure(runtime: &crate::runtime::ConversationRuntime) -> Option<String> {
    runtime
        .runtime_resources()
        .inspection()
        .resource_diagnostics
        .iter()
        .find(|diagnostic| diagnostic.field == "runtime.catalog")
        .map(|diagnostic| diagnostic.reason.clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sibling_live_catalog_success_preserves_failed_source_refresh_diagnostic() {
    bounded(async {
        let failed = McpFixture::named("other_echo").await;
        let healthy = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("failed", &failed), ("healthy", &healthy)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        failed.control.fail.store(true, Ordering::SeqCst);
        assert!(runtime.refresh_runtime_catalogs().await.is_err());
        let failure = catalog_failure(&runtime).unwrap();
        *healthy.control.schema_kind.lock().unwrap() = "integer";
        let mut publications = runtime.runtime_catalog_publications();
        let before = *publications.borrow();
        runtime
            .capability()
            .mcp_invalidation()
            .lock()
            .advance(&McpServerId::new("healthy"));
        assert!(matches!(
            execute_current_tool(&runtime, serde_json::json!({"id":"old"}))
                .await
                .status,
            crate::tools::types::ToolExecutionStatus::Failed { .. }
        ));
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        assert_eq!(catalog_failure(&runtime).as_ref(), Some(&failure));
        assert_eq!(failed.control.lists.load(Ordering::SeqCst), 2);
        assert_eq!(healthy.control.lists.load(Ordering::SeqCst), 3);
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        failed.control.fail.store(false, Ordering::SeqCst);
        let before = *publications.borrow();
        runtime.refresh_runtime_catalogs().await.unwrap();
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        assert!(catalog_failure(&runtime).is_none());
        assert_eq!(failed.control.lists.load(Ordering::SeqCst), 3);
        assert_eq!(healthy.control.lists.load(Ordering::SeqCst), 4);
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        fixture.close().await;
        failed.close().await;
        healthy.close().await;
    })
    .await;
}

async fn remove_duplicate_workflow(fixture: &Fixture) {
    std::fs::remove_file(fixture.workspaces[0].join(".agents/workflows/inspect_recovering.yaml"))
        .unwrap();
    write_guidance(fixture, "Rebase over removed workflow".into()).await;
    let adoption = applied(fixture, 0).await;
    assert_eq!(
        adoption.units.get(&ApplyUnit::Capabilities),
        Some(&UnitApplication::Applied)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completed_recovery_rebases_over_workflow_edit_and_sibling_replacement() {
    bounded(async {
        use crate::runtime::conversation_runtime::Gate;
        let recovering = McpFixture::named("recovered_echo").await;
        recovering.control.fail.store(true, Ordering::SeqCst);
        let sibling = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(
            &fixture,
            &[("recovering", &recovering), ("sibling", &sibling)],
        );
        require_source_in_workflow_only(&fixture, "recovering", "recovered_echo");
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        assert!(
            runtime
                .runtime_resources()
                .capability()
                .tool_registry()
                .definitions()
                .iter()
                .all(|tool| tool.name != "recovered_echo")
        );
        recovering.control.fail.store(false, Ordering::SeqCst);
        let completed = Arc::new(Gate::default());
        let release = completed.arm_scoped();
        runtime.install_runtime_refresh_completed_gate(completed.clone());
        let refreshing = runtime.clone();
        let refresh = tokio::spawn(async move { refreshing.refresh_runtime_catalogs().await });
        super::super::gate_entered(&completed).await;
        recovering.control.fail.store(true, Ordering::SeqCst);
        *sibling.control.schema_kind.lock().unwrap() = "integer";
        remove_duplicate_workflow(&fixture).await;
        assert_eq!(recovering.control.lists.load(Ordering::SeqCst), 3);
        assert_eq!(sibling.control.lists.load(Ordering::SeqCst), 3);
        let before = *runtime.runtime_catalog_publications().borrow();
        let mut publications = runtime.runtime_catalog_publications();
        drop(release);
        refresh.await.unwrap().unwrap();
        assert!(
            runtime.has_pending_runtime_catalog() || *publications.borrow() > before,
            "refresh settled without publication: {:?}",
            catalog_failure(&runtime)
        );
        wait_runtime_catalog(&runtime, &mut publications, before).await;
        let definitions = runtime
            .runtime_resources()
            .capability()
            .script_definitions()
            .cloned()
            .collect::<Vec<_>>();
        assert!(definitions.iter().any(|tool| tool.name == "inspect_source"));
        assert!(
            definitions
                .iter()
                .all(|tool| tool.name != "inspect_recovering")
        );
        assert!(definitions.iter().all(|tool| tool.name != "recovered_echo"));
        assert!(definitions.iter().any(|tool| tool.name == "todo_write"));
        assert!(definitions.iter().any(|tool| tool.name == TOOL));
        assert_eq!(
            fixture.provider.request_bodies(),
            [] as [std::string::String; 0]
        );
        runtime
            .submit_inbound(input("request-B: rebased complete source inventory"))
            .await
            .unwrap();
        fixture.gates[1].wait_entered().await;
        let requests = fixture.provider.request_bodies();
        assert_eq!(requests.len(), 1);
        let request: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
        assert_script_contract(&runtime, &requests[0], "integer");
        let tools = request["tools"].as_array().unwrap();
        for name in ["inspect_source", "todo_write", TOOL] {
            assert!(tools.iter().all(|tool| tool["function"]["name"] != name));
        }
        assert!(
            tools
                .iter()
                .all(|tool| tool["function"]["name"] != "recovered_echo")
        );
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        fixture.gates[1].release();
        settlement.wait().await;
        assert_eq!(recovering.control.lists.load(Ordering::SeqCst), 3);
        assert_eq!(sibling.control.lists.load(Ordering::SeqCst), 3);
        fixture.close().await;
        recovering.close().await;
        sibling.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines, clippy::large_futures)]
async fn scheduler85_review_cold_targets_bound_held_mcp_pagination() {
    use crate::runtime::workflow::scheduled::lifecycle::{
        ScheduledWorkflowOutcome, ScheduledWorkflowState,
    };
    use crate::scheduler::*;
    enum Target {
        Message,
        AcceptedWorkflow,
        ClaimedWorkflow,
    }
    #[derive(Debug)]
    struct Due;
    impl crate::runtime::types::RuntimeClock for Due {
        fn now(&self) -> chrono::DateTime<chrono::Utc> {
            chrono::Utc::now() + chrono::Duration::seconds(120)
        }
    }
    for (target, ordinary_load_first) in [
        (Target::AcceptedWorkflow, true),
        (Target::Message, true),
        (Target::AcceptedWorkflow, false),
        (Target::Message, false),
        (Target::ClaimedWorkflow, true),
    ] {
        let workflow = !matches!(target, Target::Message);
        let claimed = matches!(target, Target::ClaimedWorkflow);
        let mcp = McpFixture::start().await;
        mcp.control.paginate.store(true, Ordering::SeqCst);
        let mut f = Fixture::with_session_count(None, 1).await;
        if workflow {
            f.install_scheduled_workflow("Cold deadline");
        }
        configure(&f, &[("late", &mcp)]);
        if workflow {
            require_source_in_workflow_only(&f, "late", TOOL);
        }
        let config = f.workspaces[0].join("rustx.toml");
        let mut document = std::fs::read_to_string(&config).unwrap();
        document.push_str("\n[mcp_startup_policy]\nwait_timeout_seconds = 5\n");
        std::fs::write(config, document).unwrap();
        let session = f.sessions[0].clone();
        f.load(0).await.unwrap().unwrap();
        f.manager
            .configuration_runtime(&session.id)
            .unwrap()
            .capability()
            .forget_cached_declarations();
        let due = f.manager.schedule_clock.now() + chrono::Duration::seconds(60);
        let mutation = ScheduleMutation::Create(ScheduleCreate {
            title: "Cold target".into(),
            target: SessionTarget::ThisSession,
            rrule: format!(
                "DTSTART:{}\nRRULE:FREQ=DAILY;COUNT=1",
                due.format("%Y%m%dT%H%M%SZ")
            ),
            prompt: (!workflow).then(|| "request-B: scheduled".into()),
            workflow_id: workflow
                .then(|| crate::runtime::workflow::WorkflowId::parse("scheduled").unwrap()),
            workflow_arguments: None,
        });
        let ScheduleCommandResult::Applied { receipt } = f
            .manager
            .schedule_command(
                &session.id,
                &session.active_node,
                ScheduleCommand {
                    command_id: "cold-deadline".into(),
                    mutation,
                },
            )
            .await
            .unwrap()
        else {
            panic!("created")
        };
        f.manager
            .unload(&session.active_conversation_id)
            .await
            .unwrap();
        f.manager.schedule_clock = Arc::new(Due);
        let claim = f
            .manager
            .scheduler
            .claim_due(f.manager.schedule_clock.now(), || false)
            .unwrap()
            .unwrap();
        assert_eq!(claim.trigger.schedule_id, receipt.id);
        let admission = f
            .manager
            .schedule_operation(
                &session.id,
                &session.active_node,
                ScheduleOperation::Admit {
                    claim: Box::new(claim),
                },
            )
            .await
            .unwrap();
        let (snapshot, start) = match admission {
            ScheduleOperationResult::Admission(ScheduleAdmission::Admitted {
                receipt: snapshot,
                ..
            }) => (snapshot, None),
            ScheduleOperationResult::Admission(ScheduleAdmission::WorkflowAdmitted {
                receipt: snapshot,
                start,
            }) => (snapshot, Some(start)),
            other => panic!("{other:?}"),
        };
        if claimed {
            let access = f
                .manager
                .sessions
                .acquire_session(&session.id, Some(&session.active_node))
                .await
                .unwrap();
            let controller = f
                .manager
                .sessions
                .catalog
                .lock()
                .await
                .controller()
                .unwrap();
            let store = crate::durable::SqliteConversationStore::recover_existing(
                session.active_conversation_id.clone(),
                &access.database_path,
                std::sync::Arc::new(
                    crate::runtime::local_storage::ConversationAccess::existing_for_controller(
                        controller.clone(),
                        &access.allocation_path,
                    )
                    .unwrap(),
                ),
            )
            .unwrap();
            let id = &start.as_ref().unwrap().id;
            let accepted = store.scheduled_workflow_get(id).unwrap().unwrap();
            store
                .scheduled_workflow_claim(
                    id,
                    accepted.contract.as_ref().unwrap(),
                    "interrupted-native-owner",
                    f.manager.schedule_clock.now(),
                )
                .unwrap()
                .unwrap();
        }
        mcp.control.gate.arm();
        let ordinary_load = if ordinary_load_first {
            let probe = f.manager.probe(&session.active_conversation_id);
            probe.before_recovery_inspection.arm();
            let earliest = tokio::time::Instant::now();
            let loading = f.load(0);
            bounded(probe.before_recovery_inspection.entered()).await;
            let latest = tokio::time::Instant::now();
            probe.before_recovery_inspection.release();
            bounded(mcp.control.gate.entered()).await;
            Some((loading, earliest, latest))
        } else {
            None
        };
        let manager = f.manager.clone();
        let trigger = snapshot.trigger;
        let mut activations = f
            .manager
            .registry
            .0
            .lock()
            .unwrap()
            .schedule_activation_started
            .subscribe();
        let activation = tokio::spawn({
            let trigger = trigger.clone();
            let binding = snapshot.binding.clone();
            async move { manager.activate_scheduled_target(&binding, &trigger).await }
        });
        bounded(activations.wait_for(|id| id.as_ref() == Some(&session.active_conversation_id)))
            .await
            .unwrap();
        bounded(mcp.control.gate.entered()).await;
        let deadline = {
            let registry = f.manager.registry.0.lock().unwrap();
            let Entry::Loading(flight) = &registry.entries[&session.active_conversation_id] else {
                panic!("loading")
            };
            flight.startup.deadline().deadline()
        };
        if claimed {
            assert_eq!(deadline, None, "a recovered Claim cannot execute again");
            mcp.control.gate.release();
        } else if deadline.is_none() {
            f.manager
                .unload(&session.active_conversation_id)
                .await
                .unwrap();
            let _ = activation.await;
            if let Some((loading, _, _)) = ordinary_load {
                let _ = loading.await;
            }
            mcp.control.gate.release();
            f.close().await;
            mcp.close().await;
            panic!("Accepted cold Workflow must arm its shared startup budget");
        }
        if let Some((_, earliest, latest)) = &ordinary_load
            && !claimed
        {
            let budget = std::time::Duration::from_secs(5);
            assert!(((*earliest + budget)..=(*latest + budget)).contains(&deadline.unwrap()));
        }
        let activation = bounded(activation).await.unwrap();
        let ordinary_load = match ordinary_load {
            Some((loading, _, _)) => Some(bounded(loading).await.unwrap()),
            None => None,
        };
        if let Some(deadline) = deadline {
            assert!(tokio::time::Instant::now() >= deadline);
        }
        assert_eq!(mcp.control.lists.load(Ordering::SeqCst), 4);
        if !claimed {
            let mut cancelled = mcp.control.cancelled.subscribe();
            bounded(cancelled.wait_for(|count| *count == 1))
                .await
                .unwrap();
        }
        activation.unwrap();
        if let Some(loading) = ordinary_load {
            loading.unwrap();
        }
        let runtime = f.manager.configuration_runtime(&session.id).unwrap();
        assert_eq!(runtime.capability().pending_mcp_retirements(), 0);
        if let Some(start) = start {
            loop {
                let notification = runtime.settlement_signal();
                let done = notification.notified();
                tokio::pin!(done);
                done.as_mut().enable();
                let view = f
                    .manager
                    .scheduled_workflow_recovery(
                        &session.id,
                        &session.active_node,
                        start.id.clone(),
                        0,
                        100,
                    )
                    .await
                    .unwrap()
                    .unwrap();
                if let ScheduledWorkflowState::Settled { outcome, .. } = view.start.state {
                    if claimed {
                        assert!(matches!(
                            outcome,
                            ScheduledWorkflowOutcome::OutcomeUnknown { .. }
                        ));
                        assert_eq!(view.effects, [] as [crate::runtime::workflow::scheduled::lifecycle::ScheduledWorkflowEffect; 0]);
                        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
                    } else {
                        assert_eq!(outcome, ScheduledWorkflowOutcome::Completed);
                    }
                    break;
                }
                bounded(done).await;
            }
        } else {
            bounded(f.gates[1].wait_entered()).await;
        }
        mcp.control.gate.release();
        f.close().await;
        mcp.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn implementation_change_records_one_fact_for_the_leaf_and_its_workflow() {
    bounded(async {
        let first = McpFixture::start().await;
        let second = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        configure(&fixture, &[("moved", &first)]);
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let declarations = runtime
            .runtime_resources()
            .capability()
            .tool_registry()
            .model_definitions();
        std::fs::write(
            user_root(&fixture).join(".agents/mcp.toml"),
            format!(
                "[mcp_servers.moved]\nresources = true\nurl = {:?}\n",
                second.personal_endpoint
            ),
        )
        .unwrap();
        fixture
            .manager
            .reconcile_configuration(
                &crate::local_runtime::configuration::settings::SourceTarget::User,
            )
            .await
            .unwrap();
        applied(&fixture, 0).await;
        assert_eq!(
            runtime
                .runtime_resources()
                .capability()
                .tool_registry()
                .model_definitions(),
            declarations,
            "the model-visible declarations are unchanged"
        );
        let changes = configuration_changes(&runtime);
        assert_eq!(changes.len(), 1, "{changes:?}");
        assert!(changes[0].tools.added.is_empty() && changes[0].tools.removed.is_empty());
        assert_eq!(
            changes[0].tools.changed.names,
            ["agent__spawn", "inspect_moved", "moved/startup_echo"],
            "{changes:?}"
        );
        let catalog = configuration_catalogs(&runtime.tool_runtime().durable_store())
            .pop()
            .unwrap();
        let tool = catalog["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["after"]["definition"]["name"] == TOOL)
            .unwrap();
        assert_eq!(tool["change"], "changed");
        assert!(
            tool["after"]["definition"]["input_schema"].is_object(),
            "{tool}"
        );
        for state in ["before", "after"] {
            assert!(
                tool[state]["server_binding_digest"]
                    .as_str()
                    .is_some_and(|digest| digest.starts_with("sha256:")),
                "{tool}"
            );
        }
        assert_ne!(
            tool["before"]["server_binding_digest"],
            tool["after"]["server_binding_digest"]
        );
        assert!(!catalog.to_string().contains("credentials"), "{catalog}");
        fixture.close().await;
        first.close().await;
        second.close().await;
    })
    .await;
}

async fn reconcile_workspace(fixture: &Fixture) {
    fixture
        .manager
        .reconcile_configuration(
            &crate::local_runtime::configuration::settings::SourceTarget::Workspace {
                directory: fixture.workspaces[0].clone(),
            },
        )
        .await
        .unwrap();
    applied(fixture, 0).await;
}

fn servers(fixture: &Fixture, sources: &[(&str, &McpFixture)]) {
    use std::fmt::Write as _;
    let mut document = String::new();
    for (id, server) in sources {
        writeln!(
            document,
            "[mcp_servers.{id}]\nresources = true\nurl = {:?}",
            server.endpoint
        )
        .unwrap();
    }
    let agents = fixture.workspaces[0].join(".agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("mcp.toml"), document).unwrap();
}

fn reviewer(fixture: &Fixture) {
    let agents = fixture.workspaces[0].join(".agents/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("reviewer.md"),
        "---\ndescription: Review\ncapabilities: [extensions]\n---\nReview",
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inherited_extensions_freeze_their_skills_and_source_bindings() {
    bounded(async {
        let first = McpFixture::start().await;
        let second = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        let workspace = fixture.workspaces[0].clone();
        servers(&fixture, &[("moved", &first)]);
        reviewer(&fixture);
        let skill = |body: &str| {
            let guide = workspace.join(".agents/skills/guide");
            std::fs::create_dir_all(&guide).unwrap();
            std::fs::write(
                guide.join("SKILL.md"),
                format!("---\nname: guide\ndescription: Guide\nlicense: {body}\n---\nbody\n"),
            )
            .unwrap();
        };
        skill("body A");
        std::fs::write(workspace.join("rustx.toml"), "[agent]\n").unwrap();
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let unprepared = |runtime: &crate::runtime::ConversationRuntime| {
            runtime
                .runtime_resources()
                .capability()
                .tool_registry()
                .definitions()
                .iter()
                .all(|definition| definition.name != TOOL)
        };
        assert!(
            unprepared(&runtime),
            "Code Mode sources remain off the direct menu"
        );
        let reviewer_states = || {
            let catalog = configuration_catalogs(&runtime.tool_runtime().durable_store())
                .pop()
                .unwrap();
            let [tool] = catalog["tools"].as_array().unwrap().as_slice() else {
                panic!("one affected Tool: {catalog}");
            };
            assert_eq!(tool["name"], "agent__spawn", "{tool}");
            (
                tool["before"]["agents"]["reviewer"].clone(),
                tool["after"]["agents"]["reviewer"].clone(),
            )
        };
        let facts = configuration_changes(&runtime).len();
        skill("body B");
        reconcile_workspace(&fixture).await;
        assert!(unprepared(&runtime));
        let changes = configuration_changes(&runtime);
        assert_eq!(changes.len(), facts + 1, "{changes:?}");
        assert_eq!(changes[facts].tools.changed.names, ["agent__spawn"]);
        let (before, after) = reviewer_states();
        assert_ne!(before["skills"]["guide"], after["skills"]["guide"]);
        assert!(
            after["runs"]["sources"]["moved"].as_str().is_some(),
            "{after}"
        );
        assert_eq!(before["runs"], after["runs"]);
        let endpoint = |runtime: &crate::runtime::ConversationRuntime| {
            serde_json::to_value(
                &runtime
                    .runtime_resources()
                    .capability()
                    .mcp_servers()
                    .get(&McpServerId::new("moved"))
                    .unwrap()
                    .transport,
            )
            .unwrap()["endpoint"]
                .clone()
        };
        assert_eq!(endpoint(&runtime), first.endpoint.as_str());
        servers(&fixture, &[("moved", &second)]);
        reconcile_workspace(&fixture).await;
        assert_eq!(
            endpoint(&runtime),
            second.endpoint.as_str(),
            "the child runs on B"
        );
        assert!(unprepared(&runtime));
        let changes = configuration_changes(&runtime);
        assert_eq!(changes.len(), facts + 2, "{changes:?}");
        assert_eq!(changes[facts + 1].tools.changed.names, ["agent__spawn"]);
        let (before, after) = reviewer_states();
        assert_ne!(
            before["runs"]["sources"]["moved"],
            after["runs"]["sources"]["moved"]
        );
        assert_eq!(before["skills"], after["skills"]);
        fixture.close().await;
        first.close().await;
        second.close().await;
    })
    .await;
}

async fn a_moved_source_beneath_a_workflow_changes_it(node: serde_json::Value, agent: bool) {
    bounded(async {
        let first = McpFixture::start().await;
        let second = McpFixture::start().await;
        let idle = McpFixture::start().await;
        let elsewhere = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        let workspace = fixture.workspaces[0].clone();
        servers(&fixture, &[("moved", &first), ("idle", &idle)]);
        if agent { reviewer(&fixture); }
        let schema = serde_json::json!({"type":"object","properties":{},"required":[],"additionalProperties":false});
        let workflow = workspace.join(".agents/workflows/review.yaml");
        std::fs::create_dir_all(workflow.parent().unwrap()).unwrap();
        std::fs::write(&workflow, serde_json::to_string(&serde_json::json!({
            "description": "Review",
            "block": {"input": schema, "nodes": {"workflow_start": {"type": "start"}, "work": node,
                "done": {"type": "return", "outputs": []}},
                "edges": [{"from": "workflow_start", "to": "work"}, {"from": "work", "to": "done"}]}
        })).unwrap()).unwrap();
        std::fs::write(
            workspace.join("rustx.toml"),
            "",
        )
        .unwrap();
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let resources = runtime.runtime_resources();
        let registry = resources.capability().script_registry();
        assert!(registry.definitions().iter().any(|definition| definition.name == "review"));

        let facts = configuration_changes(&runtime).len();
        servers(&fixture, &[("moved", &first), ("idle", &elsewhere)]);
        reconcile_workspace(&fixture).await;
        let changes = configuration_changes(&runtime);
        if agent {
            assert!(changes[facts].tools.changed.names.contains(&"review".to_owned()));
        } else {
            assert!(!changes[facts].tools.changed.names.contains(&"review".to_owned()));
        }
        let facts = changes.len();
        servers(&fixture, &[("moved", &second), ("idle", &elsewhere)]);
        reconcile_workspace(&fixture).await;
        let changes = configuration_changes(&runtime);
        assert_eq!(changes.len(), facts + 1, "{changes:?}");
        assert!(changes[facts].tools.changed.names.contains(&"review".to_owned()), "{changes:?}");
        let catalog = configuration_catalogs(&runtime.tool_runtime().durable_store())
            .pop()
            .unwrap();
        let tool = catalog["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "review")
            .unwrap();
        let moved = |state: &str| {
            if agent {
                tool[state]["agents"]["reviewer"]["runs"]["sources"]["moved"].clone()
            } else {
                tool[state]["runs"]["sources"]["moved"].clone()
            }
        };
        assert!(moved("before").as_str().is_some(), "{tool}");
        assert_ne!(moved("before"), moved("after"), "{tool}");
        assert!(!catalog.to_string().contains(&second.endpoint), "{catalog}");
        fixture.close().await;
        for server in [first, second, idle, elsewhere] {
            server.close().await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_moved_source_beneath_a_workflow_agent_changes_the_workflow() {
    let schema = serde_json::json!({"type":"object","properties":{},"required":[],"additionalProperties":false});
    a_moved_source_beneath_a_workflow_changes_it(
        serde_json::json!({"type": "agent", "profile": "reviewer", "task": [{"type": "literal", "value": "Review"}], "output": {"type": "json_schema", "schema": schema}}),
        true,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_moved_source_beneath_a_workflow_tool_node_changes_the_workflow() {
    a_moved_source_beneath_a_workflow_changes_it(
        serde_json::json!({"type": "tool", "selector": {"origin": "source", "source_id": "moved", "name": TOOL}, "arguments": {"type": "literal", "value": {}}, "result": {"type": "text"}}),
        false,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hidden_source_credential_switch_changes_the_tool_that_runs_it() {
    bounded(async {
        let server = McpFixture::start().await;
        let mut fixture = Fixture::with_session_count(None, 0).await;
        let workspace = fixture.workspaces[0].clone();
        let credential = |reference: &str| {
            std::fs::create_dir_all(workspace.join(".agents")).unwrap();
            std::fs::write(
                workspace.join(".agents/mcp.toml"),
                format!(
                    "[mcp_servers.moved]\nurl = {:?}\n[mcp_servers.moved.sensitive_headers]\nAuthorization = '{reference}'\n",
                    server.endpoint
                ),
            )
            .unwrap();
        };
        credential("$TOKEN_ALPHA");
        reviewer(&fixture);
        std::fs::write(workspace.join("rustx.toml"), "[agent]\n").unwrap();
        let session = create(&fixture).await;
        fixture.sessions.push(session.clone());
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let facts = configuration_changes(&runtime).len();
        credential("$TOKEN_BRAVO");
        reconcile_workspace(&fixture).await;
        let changes = configuration_changes(&runtime);
        assert_eq!(changes.len(), facts + 1, "{changes:?}");
        assert_eq!(changes[facts].tools.changed.names, ["agent__spawn"]);
        let catalog = configuration_catalogs(&runtime.tool_runtime().durable_store())
            .pop()
            .unwrap();
        let tool = &catalog["tools"][0];
        let digest = |state: &str| tool[state]["agents"]["reviewer"]["runs"]["sources"]["moved"].clone();
        assert!(digest("after").as_str().is_some(), "{tool}");
        assert_eq!(digest("before"), digest("after"), "the digest never covers credentials");
        let text = catalog.to_string();
        assert!(!text.contains("TOKEN_ALPHA") && !text.contains("TOKEN_BRAVO"), "{text}");
        fixture.close().await;
        server.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resource_toggle_preserves_request_prefix_until_compaction() {
    bounded(async {
        let mcp = McpFixture::start().await;
        let fixture = Fixture::with_summary_gate().await;
        configure(&fixture, &[("docs", &mcp)]);
        let path = user_root(&fixture).join(".agents/mcp.toml");
        let enabled = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            enabled.replace("resources = true", "resources = false"),
        )
        .unwrap();
        let session = create(&fixture).await;
        fixture.manager.load(&session.id, None).await.unwrap();
        let runtime = fixture.manager.configuration_runtime(&session.id).unwrap();
        let mut settlement = SettlementReceiptWait::capture(&runtime);
        fixture.gates[0].release();
        fixture.gates[1].release();
        runtime
            .submit_inbound(input(&"request-A history ".repeat(1024)))
            .await
            .unwrap();
        settlement.wait().await;
        std::fs::write(&path, enabled).unwrap();
        fixture
            .manager
            .reconcile_configuration(
                &crate::local_runtime::configuration::settings::SourceTarget::User,
            )
            .await
            .unwrap();
        session_applied(&fixture, &session.id).await;
        runtime.submit_inbound(input("request-B")).await.unwrap();
        settlement.wait().await;
        runtime.submit_inbound(input("request-C")).await.unwrap();
        settlement.wait().await;
        let bodies = fixture.provider.request_bodies();
        let requests: Vec<serde_json::Value> = bodies
            .iter()
            .map(|body| serde_json::from_str(body).unwrap())
            .collect();
        assert_eq!(requests.len(), 3);
        let first = &requests[0];
        assert!(!first["messages"][0].to_string().contains("mcp_resources"));
        for pair in requests.windows(2) {
            let [previous, next] = pair else {
                unreachable!()
            };
            assert_eq!(previous["tools"], next["tools"]);
            assert!(
                next["messages"]
                    .as_array()
                    .unwrap()
                    .starts_with(previous["messages"].as_array().unwrap())
            );
            assert_eq!(
                next["messages"]
                    .to_string()
                    .matches("Added namespace mcp_resources")
                    .count(),
                1
            );
        }
        let changes = configuration_changes(&runtime);
        assert!(changes.iter().any(|change| {
            change
                .tools
                .added
                .names
                .iter()
                .any(|name| name == "read_mcp_resource")
        }));
        assert!(
            changes.iter().all(|change| !change.domains.contains(
                &crate::runtime::configuration_commit::ConfigurationDomain::Instructions
            )),
            "{changes:?}"
        );
        runtime.compact_context(None, None).await.unwrap();
        runtime.submit_inbound(input("request-D")).await.unwrap();
        settlement.wait().await;
        let bodies = fixture.provider.request_bodies();
        let refreshed: serde_json::Value = serde_json::from_str(bodies.last().unwrap()).unwrap();
        assert!(
            refreshed["messages"][0]
                .to_string()
                .contains("mcp_resources")
        );
        assert!(
            !refreshed["messages"]
                .to_string()
                .contains("Added namespace mcp_resources")
        );
        fixture.close().await;
        mcp.close().await;
    })
    .await;
}

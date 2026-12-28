use super::*;
use rmcp::{RoleServer, ServerHandler, model::*, service::RequestContext};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Default)]
pub(super) struct Git {
    repeated: bool,
    catalogs: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
}

impl ServerHandler for Git {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, rmcp::ErrorData>> {
        self.catalogs.fetch_add(1, Ordering::SeqCst);
        let mut tool = rustx::tools::mcp::fixture::fixture_tool_named("get_pull_request");
        let schema = Arc::make_mut(&mut tool.input_schema);
        schema.insert("properties".into(), json!({"pr":{"type":"string"}}));
        schema.insert("required".into(), json!(["pr"]));
        std::future::ready(Ok(ListToolsResult {
            tools: vec![tool],
            ..Default::default()
        }))
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CallToolResponse, rmcp::ErrorData>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(request.name, "get_pull_request");
        assert_eq!(request.arguments.unwrap()["pr"], "42");
        std::future::ready(Ok(CallToolResult::success(vec![ContentBlock::text(
            "Remove the rollback guard.",
        )])
        .into()))
    }
}

impl Git {
    pub(super) async fn install(
        self,
        home: &std::path::Path,
        workspace: &std::path::Path,
    ) -> AbortOnDropHandle<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let repeated = self.repeated;
        let service = StreamableHttpService::<Self, LocalSessionManager>::new(
            move || Ok(self.clone()),
            Arc::default(),
            StreamableHttpServerConfig::default().with_json_response(true),
        );
        let workflows = workspace.join(".agents/workflows");
        let agents = workspace.join(".agents/agents");
        fs::create_dir_all(&agents).unwrap();
        fs::create_dir_all(&workflows).unwrap();
        fs::create_dir_all(home.join(".agents")).unwrap();
        let yaml = include_str!("release_check.yaml");
        let file = workflows.join("release_check.yaml");
        if repeated {
            let mut document: serde_json::Value = serde_yaml_ng::from_str(yaml).unwrap();
            let block = &mut document["block"];
            block["nodes"]["review"]["profile"] = json!("explore");
            block["nodes"]["repeat"] = block["nodes"]["changes"].clone();
            block["edges"][1]["to"] = json!("repeat");
            block["edges"]
                .as_array_mut()
                .unwrap()
                .push(json!({"from":"repeat","to":"plan"}));
            fs::write(file, serde_yaml_ng::to_string(&document).unwrap()).unwrap();
        } else {
            fs::write(file, yaml).unwrap();
            fs::write(
                agents.join("reviewer.md"),
                "---\ndescription: Review releases\ncapabilities: [read]\n---\nCheck the release.\n",
            ).unwrap();
        }
        fs::write(home.join(".agents/mcp.toml"), format!(
            "[mcp_servers.git]\nurl='http://{address}/mcp'\nselection=[]\n[mcp_servers.docs]\ncommand='unused-offline-service'\n"
        )).unwrap();
        AbortOnDropHandle::new(tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().nest_service("/mcp", service))
                .await
                .unwrap();
        }))
    }
}

#[tokio::test]
#[ignore = "requires extracted release archives and the process harness"]
async fn release_review_prepares_only_git_and_passes_evidence_to_the_child() {
    bounded(Box::pin(async {
        for repeated in [false, true] {
            let git = Git {
                repeated,
                ..Git::default()
            };
            let mut run =
                Run::start(ApprovalMode::FullAccess, Scenario::Release(git.clone())).await;
            assert_eq!(git.catalogs.load(Ordering::SeqCst), 0);
            assert_eq!(git.calls.load(Ordering::SeqCst), 0);
            let turn = run
                .begin(
                    "Review release 42",
                    [
                        script(
                            "release",
                            "return await tools.workflow__release_check({pr:'42'});",
                            None,
                        ),
                        review("Check rollback and failure handling."),
                        review("Missing rollback tests."),
                    ],
                )
                .await;
            let requests = run.settle(turn, false).await;
            assert_eq!(git.catalogs.load(Ordering::SeqCst), 1);
            assert_eq!(
                git.calls.load(Ordering::SeqCst),
                if repeated { 2 } else { 1 }
            );
            assert_eq!(requests.len(), 4);
            assert!(
                requests[1]["messages"]
                    .to_string()
                    .contains("Remove the rollback guard.")
            );
            let task = requests[2]["messages"].to_string();
            assert!(
                task.contains("Remove the rollback guard.")
                    && task.contains("Check rollback and failure handling.")
            );
            assert!(
                !requests[2]["tools"]
                    .to_string()
                    .contains("get_pull_request")
            );
            let result = tool_result(&requests[3], "release");
            assert!(
                result.contains("summary") && result.contains("Missing rollback tests."),
                "{result}"
            );
            run.shutdown().await;
        }
    }))
    .await;
}

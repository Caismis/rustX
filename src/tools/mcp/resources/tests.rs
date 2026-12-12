//! Real transport tests count requests and order cancellation using channels.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::runtime::CancellationSignal;
use crate::runtime::identity::McpServerId;
use crate::tools::mcp::fixture::{self, FixtureServer};
use crate::tools::mcp::test_context::{NoProgress, context, runtime};
use crate::tools::mcp::{McpInvalidationState, McpServerBinding, McpTransportConfig};

use super::*;

fn translate_resource_contents(
    contents: Vec<ResourceContents>,
    context: &ToolExecutionContext<'_>,
    started: Instant,
) -> Result<ToolExecutionResult, String> {
    translate_resource_page(
        &rmcp::model::ReadResourceResult::new(contents),
        context,
        started,
    )
}

struct HttpPeer {
    fixture: FixtureServer,
    resources_enabled: Arc<AtomicBool>,
    binding: McpServerBinding,
    server: tokio::task::JoinHandle<()>,
    shutdown: tokio_util::sync::CancellationToken,
}

impl HttpPeer {
    async fn start(fixture: FixtureServer) -> Self {
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };
        let resources_enabled = Arc::new(AtomicBool::new(fixture.resources_supported));
        let enabled = resources_enabled.clone();
        let handler = fixture.clone();
        let shutdown = tokio_util::sync::CancellationToken::new();
        let mut config = StreamableHttpServerConfig::default();
        config.cancellation_token = shutdown.child_token();
        config.sse_keep_alive = None;
        let service = StreamableHttpService::<FixtureServer, LocalSessionManager>::new(
            move || {
                let mut handler = handler.clone();
                handler.resources_supported = enabled.load(Ordering::SeqCst);
                Ok(handler)
            },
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
        Self {
            fixture,
            resources_enabled,
            server,
            shutdown,
            binding: McpServerBinding {
                credentials: crate::credentials::SourceCredentials::default(),
                policy: crate::tools::types::ToolInvocationPolicy::default(),
                permissions: None,
                tool_permissions: std::collections::BTreeMap::new(),
                transport: McpTransportConfig::StreamableHttp {
                    endpoint: format!("http://{address}/mcp"),
                    headers: BTreeMap::new(),
                },
                plugin: None,
            },
        }
    }

    async fn connect(
        &self,
        tools: &crate::tools::runtime::ConversationToolRuntime,
    ) -> Arc<McpConnection> {
        self.connect_as(tools, "resources").await
    }

    async fn connect_as(
        &self,
        tools: &crate::tools::runtime::ConversationToolRuntime,
        name: &str,
    ) -> Arc<McpConnection> {
        let invalidation = Arc::new(McpInvalidationState::default());
        let connected = McpServerRuntime::connect_fixture(
            &McpServerId::new(name),
            &self.binding,
            tools.workspace(),
            invalidation.clone(),
        )
        .await
        .unwrap();
        McpConnection::reconnectable(
            connected,
            self.binding.clone(),
            tools.workspace().clone(),
            invalidation,
            CancellationSignal::new(),
        )
    }

    async fn close(self, connection: &McpConnection) {
        assert_eq!(connection.close().await, [] as [std::string::String; 0]);
        self.shutdown.cancel();
        self.server.abort();
        let _ = self.server.await;
    }
}

fn json(result: &ToolExecutionResult) -> &serde_json::Value {
    assert_eq!(result.status, ToolExecutionStatus::Success, "{result:?}");
    let ToolResultContent::Json { value } = result
        .content
        .iter()
        .find(|block| matches!(block, ToolResultContent::Json { .. }))
        .unwrap()
    else {
        panic!("structured page: {result:?}");
    };
    value
}

#[tokio::test]
async fn negotiated_matrix_skips_unsupported_tool_lists_and_never_enumerates_at_startup() {
    for (tools, resources, empty) in [
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (false, true, true),
    ] {
        let peer = HttpPeer::start(FixtureServer {
            resources_supported: resources,
            tools_disabled: !tools,
            tools_empty: true,
            resources_empty: empty,
            ..FixtureServer::default()
        })
        .await;
        let (_directory, tools_runtime) = runtime("conv_a38e2514-9865-7ead-bb93-e0051a6b54db");
        let connection = peer.connect(&tools_runtime).await;
        let transport = connection.acquire().await.unwrap();
        let discovered = connection
            .discover_acquired_catalog(transport.clone())
            .await
            .unwrap();
        assert_eq!(
            discovered.capabilities,
            crate::tools::mcp::McpNegotiatedCapabilities { tools, resources }
        );
        assert_eq!(
            discovered.tools,
            [] as [crate::tools::mcp::executor::CanonicalMcpTool; 0]
        );
        assert_eq!(
            peer.fixture.list_tools_calls.load(Ordering::SeqCst),
            usize::from(tools)
        );
        assert_eq!(peer.fixture.resource_state.lists.load(Ordering::SeqCst), 0);
        assert_eq!(
            peer.fixture.resource_state.templates.load(Ordering::SeqCst),
            0
        );
        assert_eq!(peer.fixture.resource_state.reads.load(Ordering::SeqCst), 0);
        let progress = NoProgress;
        let listed = connection
            .resource_request(
                McpResourceOperation::List { cursor: None },
                &context(&tools_runtime, None, &progress),
            )
            .await;
        if empty {
            assert_eq!(json(&listed)["resources"], serde_json::json!([]));
            let templates = connection
                .resource_request(
                    McpResourceOperation::Templates { cursor: None },
                    &context(&tools_runtime, None, &progress),
                )
                .await;
            assert_eq!(
                json(&templates)["resourceTemplates"][0]["uriTemplate"],
                "fixture://{name}"
            );
        } else if resources {
            assert_eq!(json(&listed)["nextCursor"], "page-2");
        } else {
            assert!(
                matches!(listed.status, ToolExecutionStatus::Failed { error } if error.contains("unsupported"))
            );
            assert_eq!(peer.fixture.resource_state.lists.load(Ordering::SeqCst), 0);
        }
        assert_eq!(
            peer.fixture.list_tools_calls.load(Ordering::SeqCst),
            usize::from(tools),
            "a Resource call does not discover ordinary tools"
        );
        assert_eq!(transport.runtime().outstanding_http_requests(), 0);
        assert_eq!(transport.runtime().tracked_progress_requests(), 0);
        peer.close(&connection).await;
    }
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "one live peer exercises bounded pages and content translation end to end"
)]
async fn resource_http_pages_templates_direct_uris_blobs_and_errors_are_bounded() {
    let peer = HttpPeer::start(FixtureServer {
        resources_supported: true,
        tools_disabled: true,
        ..FixtureServer::default()
    })
    .await;
    let (_directory, tools) = runtime("conv_38be7f4e-622a-78f9-9cbb-f977a65e70f6");
    let connection = peer.connect(&tools).await;
    let progress = NoProgress;
    let context = context(&tools, None, &progress);
    let page = connection
        .resource_request(
            McpResourceOperation::List {
                cursor: Some("page-2".into()),
            },
            &context,
        )
        .await;
    assert_eq!(json(&page)["resources"][0]["uri"], "fixture://blob");
    assert!(json(&page).get("nextCursor").is_none());
    let template = connection
        .resource_request(McpResourceOperation::Templates { cursor: None }, &context)
        .await;
    assert_eq!(
        json(&template)["resourceTemplates"][0]["uriTemplate"],
        "fixture://{name}"
    );
    assert_eq!(json(&template)["nextCursor"], "templates-2");
    let end = connection
        .resource_request(
            McpResourceOperation::Templates {
                cursor: Some("templates-2".into()),
            },
            &context,
        )
        .await;
    assert_eq!(json(&end)["resourceTemplates"], serde_json::json!([]));
    for cursor in ["cycle", "oversized", "unknown"] {
        let failed = connection
            .resource_request(
                McpResourceOperation::List {
                    cursor: Some(cursor.into()),
                },
                &context,
            )
            .await;
        assert!(
            matches!(failed.status, ToolExecutionStatus::Failed { .. }),
            "{failed:?}"
        );
    }
    let counts = peer.fixture.resource_state.lists.load(Ordering::SeqCst);
    let invalid = connection
        .resource_request(
            McpResourceOperation::List {
                cursor: Some("x".repeat(MAX_CURSOR_BYTES + 1)),
            },
            &context,
        )
        .await;
    assert!(matches!(invalid.status, ToolExecutionStatus::Failed { .. }));
    assert_eq!(
        counts,
        peer.fixture.resource_state.lists.load(Ordering::SeqCst)
    );
    // No local file API is ever given this opaque URI; only this peer can answer it.
    let local_looking = connection
        .resource_request(
            McpResourceOperation::Read {
                uri: "file:///etc/passwd".into(),
            },
            &context,
        )
        .await;
    let body = json(&local_looking);
    assert_eq!(
        body["contents"][0]["text"],
        "peer content for file:///etc/passwd"
    );
    assert_eq!(body["contents"][1]["mimeType"], "text/markdown");
    let blob = connection
        .resource_request(
            McpResourceOperation::Read {
                uri: "fixture://blob".into(),
            },
            &context,
        )
        .await;
    assert!(json(&blob)["contents"][0].get("blob").is_none());
    assert!(json(&blob)["contents"][0].get("artifactId").is_none());
    assert_eq!(blob.artifacts.len(), 1);
    assert_eq!(blob.artifacts[0].name.as_deref(), Some("fixture://blob"));
    assert_eq!(
        tools
            .artifacts()
            .read_bounded(&blob.artifacts[0].artifact_id)
            .unwrap(),
        b"fixture binary"
    );
    let large = connection
        .resource_request(
            McpResourceOperation::Read {
                uri: "fixture://large".into(),
            },
            &context,
        )
        .await;
    assert_eq!(large.status, ToolExecutionStatus::Success);
    assert_eq!(
        large.artifacts[0].name.as_deref(),
        Some("mcp-resource.json")
    );
    assert!(large.truncation.is_some());
    for uri in ["fixture://invalid-blob", "fixture://error"] {
        let result = connection
            .resource_request(McpResourceOperation::Read { uri: uri.into() }, &context)
            .await;
        assert!(matches!(result.status, ToolExecutionStatus::Failed { .. }));
    }
    assert_eq!(peer.fixture.list_tools_calls.load(Ordering::SeqCst), 0);
    peer.close(&connection).await;
}

#[tokio::test]
async fn resource_cancellation_before_and_after_http_dispatch_settles_ownership_without_replay() {
    let peer = HttpPeer::start(FixtureServer {
        resources_supported: true,
        tools_disabled: true,
        ..FixtureServer::default()
    })
    .await;
    let (_directory, tools) = runtime("conv_495d4851-1410-7cce-a04d-a5be0f225ce6");
    let connection = peer.connect(&tools).await;
    let transport = connection.acquire().await.unwrap();
    let progress = NoProgress;
    let mut context = context(&tools, None, &progress);
    let signal = CancellationSignal::new();
    context.cancellation = crate::runtime::ExecutionCancellation::detached(
        signal.clone(),
        crate::runtime::types::CancellationReason::UserRequested,
    );
    signal.cancel();
    let cancelled = connection
        .resource_request(
            McpResourceOperation::Read {
                uri: "fixture://text".into(),
            },
            &context,
        )
        .await;
    assert!(matches!(
        cancelled.status,
        ToolExecutionStatus::Cancelled { .. }
    ));
    assert_eq!(peer.fixture.resource_state.reads.load(Ordering::SeqCst), 0);
    let signal = CancellationSignal::new();
    context.cancellation = crate::runtime::ExecutionCancellation::detached(
        signal.clone(),
        crate::runtime::types::CancellationReason::UserRequested,
    );
    let pending = connection.resource_request(
        McpResourceOperation::Read {
            uri: "fixture://withhold".into(),
        },
        &context,
    );
    tokio::pin!(pending);
    tokio::select! {
        result = &mut pending => panic!("withheld read finished before cancellation: {result:?}"),
        () = peer.fixture.resource_state.read_entered.notified() => {}
    }
    assert_eq!(peer.fixture.resource_state.reads.load(Ordering::SeqCst), 1);
    signal.cancel();
    let result = pending.await;
    assert!(
        matches!(result.status, ToolExecutionStatus::OutcomeUnknown { .. }),
        "{result:?}"
    );
    assert_eq!(transport.runtime().outstanding_http_requests(), 0);
    assert_eq!(transport.runtime().tracked_progress_requests(), 0);
    assert_eq!(peer.fixture.resource_state.reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        connection.acquire().await.unwrap().generation(),
        transport.generation(),
        "local HTTP cancellation does not kill a live generation"
    );
    peer.close(&connection).await;
}

#[tokio::test]
async fn live_capability_removal_refuses_resource_dispatch_without_listing_tools() {
    let peer = HttpPeer::start(FixtureServer {
        resources_supported: true,
        tools_empty: true,
        ..FixtureServer::default()
    })
    .await;
    let (_directory, tools) = runtime("conv_45911ff7-d835-751f-bf83-c87f4a154f89");
    let connection = peer.connect(&tools).await;
    let progress = NoProgress;
    let context = context(&tools, None, &progress);
    let first = connection
        .resource_request(McpResourceOperation::List { cursor: None }, &context)
        .await;
    assert_eq!(first.status, ToolExecutionStatus::Success);
    let old = connection.acquire().await.unwrap();
    peer.resources_enabled.store(false, Ordering::SeqCst);
    old.runtime()
        .note_transport_loss("deterministic replacement barrier");
    let refused = connection
        .resource_request(
            McpResourceOperation::Read {
                uri: "fixture://text".into(),
            },
            &context,
        )
        .await;
    assert!(
        matches!(&refused.status, ToolExecutionStatus::Failed { error } if error.contains("unsupported"))
    );
    assert!(matches!(
        refused.content.as_slice(),
        [ToolResultContent::Json { value }] if value["error"]["code"] == "unsupported"
    ));
    assert_eq!(peer.fixture.resource_state.reads.load(Ordering::SeqCst), 0);
    assert!(connection.acquire().await.unwrap().generation() > old.generation());
    assert_eq!(peer.fixture.list_tools_calls.load(Ordering::SeqCst), 0);
    peer.close(&connection).await;
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "one transport matrix checks protocol negotiation and all three resource operations"
)]
async fn resource_only_stdio_negotiates_modern_and_legacy_without_tools_list() {
    if fixture::legacy::serve_if_legacy_fixture_mode(fixture::legacy::LEGACY_FIXTURE_REVISION).await
        || fixture::serve_if_fixture_mode(FixtureServer::from_env()).await
    {
        return;
    }
    for legacy in [false, true] {
        let (directory, tools) = runtime("conv_7cdd269a-94f2-7f17-8ce2-513008f35978");
        let journal = directory.path().join("wire.jsonl");
        let mut environment = BTreeMap::from([
            (fixture::RESOURCES_ENV.into(), "1".into()),
            (fixture::TOOLS_DISABLED_ENV.into(), "1".into()),
            (
                fixture::resources::RESOURCE_OBSERVATION_FILE_ENV.into(),
                journal.to_string_lossy().into_owned(),
            ),
        ]);
        environment.insert(
            if legacy {
                fixture::legacy::LEGACY_FIXTURE_MODE_ENV
            } else {
                fixture::FIXTURE_MODE_ENV
            }
            .into(),
            "1".into(),
        );
        let wire = directory.path().join("legacy-wire.txt");
        if legacy {
            environment.insert(
                fixture::legacy::LEGACY_JOURNAL_ENV.into(),
                wire.to_string_lossy().into_owned(),
            );
        }
        let binding = McpServerBinding {
            credentials: crate::credentials::SourceCredentials::default(),
            policy: crate::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            tool_permissions: std::collections::BTreeMap::new(),
            transport: McpTransportConfig::Stdio {
                program: std::env::current_exe()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                args: fixture::fixture_spawn_args(
                    "tools::mcp::resources::tests::resource_only_stdio_negotiates_modern_and_legacy_without_tools_list",
                ),
                cwd: None,
                environment,
            },
            plugin: None,
        };
        let connected = McpServerRuntime::connect_fixture(
            &McpServerId::new("resource-stdio"),
            &binding,
            tools.workspace(),
            Arc::default(),
        )
        .await
        .unwrap();
        let discovery = connected.discover().await.unwrap();
        assert!(discovery.capabilities.resources);
        assert!(!discovery.capabilities.tools);
        assert_eq!(
            discovery.tools,
            [] as [crate::tools::mcp::executor::CanonicalMcpTool; 0]
        );
        if legacy {
            assert_eq!(
                connected.protocol_version(),
                &fixture::legacy::LEGACY_FIXTURE_REVISION
            );
        }
        let connection = McpConnection::fixed(connected.clone());
        let progress = NoProgress;
        let context = context(&tools, None, &progress);
        assert_eq!(
            connection
                .resource_request(McpResourceOperation::List { cursor: None }, &context)
                .await
                .status,
            ToolExecutionStatus::Success
        );
        let result = connection
            .resource_request(
                McpResourceOperation::Read {
                    uri: "fixture://text".into(),
                },
                &context,
            )
            .await;
        assert_eq!(result.status, ToolExecutionStatus::Success, "{result:?}");
        let templates = connection
            .resource_request(McpResourceOperation::Templates { cursor: None }, &context)
            .await;
        assert_eq!(templates.status, ToolExecutionStatus::Success);
        let blob = connection
            .resource_request(
                McpResourceOperation::Read {
                    uri: "fixture://blob".into(),
                },
                &context,
            )
            .await;
        assert_eq!(blob.status, ToolExecutionStatus::Success);
        assert_eq!(
            tools
                .artifacts()
                .read_bounded(&blob.artifacts[0].artifact_id)
                .unwrap(),
            b"fixture binary"
        );
        assert_eq!(std::fs::read_to_string(journal).unwrap().lines().count(), 4);
        connected.close().await.unwrap();
        if legacy {
            assert!(
                !fixture::legacy::read_journal(&wire)
                    .iter()
                    .any(|method| method == "tools/list")
            );
        }
    }
}

#[test]
fn resource_decoding_and_metadata_limits_reject_excess_without_allocating_decoded_blobs() {
    let (_directory, tools) = runtime("conv_25301e25-e6b7-70e0-8cbb-ef362d48d277");
    let progress = NoProgress;
    let context = context(&tools, None, &progress);
    let oversized = ResourceContents::blob(
        "A".repeat(MAX_BLOB_BYTES.div_ceil(3) * 4 + 1),
        "fixture://blob",
    );
    assert!(
        translate_resource_contents(vec![oversized], &context, Instant::now())
            .unwrap_err()
            .contains("decoded byte limit")
    );
    let mut contents = vec![ResourceContents::text("a", "fixture://text"); RESOURCE_PREVIEW_BLOCKS];
    contents.push(ResourceContents::blob("YQ==", "fixture://last-blob"));
    contents.push(ResourceContents::text("尾", "fixture://last-text"));
    let page = rmcp::model::ReadResourceResult::new(contents).with_ttl_ms(1234);
    let expected = serde_json::to_value(&page).unwrap();
    let result = translate_resource_page(&page, &context, Instant::now()).unwrap();
    assert_eq!(result.status, ToolExecutionStatus::Success);
    assert_eq!(
        json(&result)["contents"].as_array().unwrap().len(),
        RESOURCE_PREVIEW_BLOCKS
    );
    assert!(result.truncation.as_ref().unwrap().truncated);
    assert_eq!(result.artifacts.len(), 1);
    let bytes = tools
        .artifacts()
        .read_bounded(&result.artifacts[0].artifact_id)
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        expected
    );
    let mut excess = vec![ResourceContents::text("", "fixture://text"); RESOURCE_PREVIEW_BLOCKS];
    excess.push(ResourceContents::text(
        "a".repeat(MAX_RESOURCE_BYTES),
        "fixture://full",
    ));
    excess.push(ResourceContents::blob("YQ==", "fixture://over"));
    assert!(
        translate_resource_contents(excess, &context, Instant::now())
            .unwrap_err()
            .contains("aggregate byte limit")
    );
}

async fn run_helper(
    entry: &crate::tools::executor::ToolRegistration,
    arguments: serde_json::Value,
    tools: &crate::tools::runtime::ConversationToolRuntime,
) -> ToolExecutionResult {
    use crate::tools::types::{ToolInvocation, ToolInvocationId, ToolInvocationMode};
    let progress = NoProgress;
    entry
        .executor
        .start(
            ToolInvocation {
                id: ToolInvocationId::Agent {
                    call_id: crate::runtime::identity::ToolCallId::new("resource-helper"),
                },
                tool_id: entry.definition.id.clone(),
                tool_name: entry.definition.name.clone(),
                mode: ToolInvocationMode::Foreground,
                arguments,
            },
            context(tools, None, &progress),
        )
        .completion
        .await
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "one frozen group exercises authorized and unauthorized live peers"
)]
async fn native_resource_helpers_route_only_frozen_sources_with_one_identity_ordered_group() {
    use crate::capabilities::ToolSourceId;
    use crate::tools::mcp::{McpRuntimeGeneration, McpRuntimeRetirementRegistry};
    let (_directory, tools) = runtime("conv_70c3904d-66d8-7921-b642-648830cff4af");
    let retirement = McpRuntimeRetirementRegistry::new();
    let mut peers = Vec::new();
    let mut generations = Vec::new();
    let mut authorized = BTreeMap::new();
    // Deliberately reversed creation order proves result order uses identities.
    for name in ["zulu", "alpha", "excluded"] {
        let peer = HttpPeer::start(FixtureServer {
            resources_supported: true,
            tools_disabled: true,
            ..FixtureServer::default()
        })
        .await;
        let connection = peer.connect_as(&tools, name).await;
        let generation = McpRuntimeGeneration::from_connection(
            McpServerId::new(name),
            connection.clone(),
            None,
            tokio::runtime::Handle::current(),
            &retirement,
        );
        if name != "excluded" {
            authorized.insert(
                ToolSourceId::Mcp(McpServerId::new(name)),
                crate::tools::mcp::McpResourceBinding::new(generation.binding()),
            );
        }
        generations.push(generation);
        peers.push((peer, connection));
    }
    let helpers = crate::tools::mcp::resource_definitions(authorized);
    assert_eq!(helpers.len(), 3);
    assert_eq!(
        helpers
            .iter()
            .map(|entry| entry.definition.name.as_str())
            .collect::<Vec<_>>(),
        vec![
            "list_mcp_resources",
            "list_mcp_resource_templates",
            "read_mcp_resource"
        ]
    );
    let listed = run_helper(&helpers[0], serde_json::json!({}), &tools).await;
    let aggregate = json(&listed);
    assert_eq!(aggregate["servers"][0]["server"], "alpha");
    assert_eq!(aggregate["servers"][1]["server"], "zulu");
    for page in aggregate["servers"].as_array().unwrap() {
        assert_eq!(page["content"][0]["value"]["nextCursor"], "page-2");
        assert_eq!(page["status"]["type"], "success");
    }
    for (peer, _) in &peers[..2] {
        assert_eq!(peer.fixture.resource_state.lists.load(Ordering::SeqCst), 1);
    }
    let named = run_helper(
        &helpers[2],
        serde_json::json!({"server":"alpha","uri":"fixture://text"}),
        &tools,
    )
    .await;
    assert_eq!(named.status, ToolExecutionStatus::Success);
    assert_eq!(
        peers[0]
            .0
            .fixture
            .resource_state
            .reads
            .load(Ordering::SeqCst),
        0
    );
    assert_eq!(
        peers[1]
            .0
            .fixture
            .resource_state
            .reads
            .load(Ordering::SeqCst),
        1
    );
    for server in ["excluded", "unknown"] {
        let denied = run_helper(
            &helpers[2],
            serde_json::json!({"server":server,"uri":"fixture://text"}),
            &tools,
        )
        .await;
        assert!(matches!(denied.status, ToolExecutionStatus::Failed { .. }));
    }
    let invalid_cursor =
        run_helper(&helpers[0], serde_json::json!({"cursor":"page-2"}), &tools).await;
    assert!(matches!(
        invalid_cursor.status,
        ToolExecutionStatus::Failed { .. }
    ));
    assert_eq!(
        peers[2]
            .0
            .fixture
            .resource_state
            .reads
            .load(Ordering::SeqCst),
        0
    );
    assert_eq!(
        peers[2]
            .0
            .fixture
            .resource_state
            .lists
            .load(Ordering::SeqCst),
        0
    );
    for generation in generations {
        assert!(generation.retire_and_close().await.is_none());
    }
    for (peer, connection) in peers {
        peer.close(&connection).await;
    }
}

#[tokio::test]
async fn resource_progress_is_owned_and_forwarded_through_the_normal_tool_lifecycle() {
    struct Progress(std::sync::atomic::AtomicUsize);
    impl crate::tools::executor::ProgressReporter for Progress {
        fn report(&self, _: crate::tools::types::ToolProgress) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let peer = HttpPeer::start(FixtureServer {
        resources_supported: true,
        tools_disabled: true,
        ..FixtureServer::default()
    })
    .await;
    let (_directory, tools) = runtime("conv_9df6836c-7d45-77b1-8e49-080872ee19eb");
    let connection = peer.connect(&tools).await;
    let silent = NoProgress;
    let progress = Progress(std::sync::atomic::AtomicUsize::new(0));
    let mut context = context(&tools, None, &silent);
    context.progress = &progress;
    let result = connection
        .resource_request(
            McpResourceOperation::Read {
                uri: "fixture://progress".into(),
            },
            &context,
        )
        .await;
    assert_eq!(result.status, ToolExecutionStatus::Success);
    assert_eq!(progress.0.load(Ordering::SeqCst), 1);
    let transport = connection.acquire().await.unwrap();
    assert_eq!(transport.runtime().tracked_progress_requests(), 0);
    assert_eq!(transport.runtime().outstanding_http_requests(), 0);
    peer.close(&connection).await;
}

fn credentials(secret: &str) -> crate::credentials::SourceCredentials {
    let mut credentials: crate::credentials::SourceCredentials =
        serde_json::from_value(serde_json::json!({
            "headers": {"X-Resource-Token": "$RESOURCE_TOKEN"}
        }))
        .unwrap();
    credentials.capture(crate::credentials::CredentialSnapshot::new([(
        "RESOURCE_TOKEN".into(),
        secret.into(),
    )]));
    credentials.resolve().unwrap();
    credentials
}

#[tokio::test]
async fn opaque_http_diagnostics_never_replay_debug_escaped_response_headers() {
    let secret = "PR533_HTTP_\"CONTENT\\TYPE";
    let seen = Arc::new(AtomicBool::new(false));
    let observed = seen.clone();
    let router = axum::Router::new().fallback(move |headers: http::HeaderMap| {
        let observed = observed.clone();
        async move {
            let credential = headers.get(http::header::AUTHORIZATION).unwrap().clone();
            assert_eq!(credential.to_str().unwrap(), secret);
            observed.store(true, Ordering::SeqCst);
            (
                [(http::header::CONTENT_TYPE, credential)],
                "not an MCP response",
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let (_directory, tools) = runtime("conv_35b88810-b47f-733a-8000-000000000534");
    for reference in [false, true] {
        seen.store(false, Ordering::SeqCst);
        let mut source_credentials = crate::credentials::SourceCredentials::default();
        let mut headers = BTreeMap::new();
        if reference {
            source_credentials = serde_json::from_value(
                serde_json::json!({"headers":{"Authorization":"$HTTP_ERROR_KEY"}}),
            )
            .unwrap();
            source_credentials.capture(crate::credentials::CredentialSnapshot::new([(
                "HTTP_ERROR_KEY".into(),
                secret.into(),
            )]));
        } else {
            headers.insert("Authorization".into(), secret.into());
        }
        let connection = McpConnection::lazy(
            McpServerId::new("http-error"),
            McpServerBinding {
                credentials: source_credentials,
                transport: McpTransportConfig::StreamableHttp {
                    endpoint: endpoint.clone(),
                    headers,
                },
                policy: crate::tools::types::ToolInvocationPolicy::default(),
                permissions: None,
                tool_permissions: std::collections::BTreeMap::new(),
                plugin: None,
            },
            tools.workspace().clone(),
            Arc::default(),
            crate::runtime::CancellationSignal::new(),
        );
        let error = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            connection.discover_catalog(),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(
            seen.load(Ordering::SeqCst),
            "the peer must receive the actual credential"
        );
        let crate::tools::mcp::McpError::Discovery(detail) = &error else {
            panic!("the HTTP handshake must fail discovery: {error}");
        };
        assert!(
            !error.to_string().contains("PR533_HTTP_"),
            "escaped peer header leaked: {error}"
        );
        assert!(detail.len() <= 1024);
        assert!(
            detail.contains("Transport") && detail.contains("send discover request"),
            "the native transport category and handshake phase must remain: {detail}"
        );
    }
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn repeated_redaction_keeps_tool_and_resource_final_diagnostics_bounded() {
    use crate::capabilities::ToolSourceId;
    use crate::tools::mcp::{
        McpResourceBinding, McpRuntimeGeneration, McpRuntimeRetirementRegistry,
    };
    let (_directory, tools) = runtime("conv_35b88810-b47f-733a-8000-000000000533");
    let secret = "FINAL_DIAGNOSTIC_\"SENTINEL\\533";
    let error = rmcp::ErrorData::invalid_params(
        format!("HTTP533 {secret} {}", "e".repeat(2048)),
        Some(serde_json::json!({(secret): {"nested":[secret]}})),
    );
    let mut peer = HttpPeer::start(FixtureServer {
        resources_supported: true,
        call_error: Some(error.clone()),
        resource_state: fixture::resources::ResourceFixtureState {
            error: Some(error),
            ..Default::default()
        },
        ..FixtureServer::default()
    })
    .await;
    peer.binding.credentials = credentials(secret);
    let McpTransportConfig::StreamableHttp { headers, .. } = &mut peer.binding.transport else {
        unreachable!()
    };
    // This short literal also occurs in the redaction marker. Reprocessing a
    // safe diagnostic must not grow its final status beyond the original cap.
    headers.insert("X-Short-Value".into(), "e".into());
    let connection = peer.connect_as(&tools, "bounded").await;
    let catalog = connection.discover_catalog().await.unwrap();
    let retirement = McpRuntimeRetirementRegistry::new();
    let generation = McpRuntimeGeneration::from_connection(
        McpServerId::new("bounded"),
        connection.clone(),
        None,
        tokio::runtime::Handle::current(),
        &retirement,
    );
    let ordinary = crate::tools::mcp::executor::definitions_owned(
        &McpServerId::new("bounded"),
        peer.binding.policy,
        &generation.binding(),
        catalog,
        None,
        None,
    )
    .into_iter()
    .map(|(definition, executor)| {
        crate::tools::executor::ToolRegistration::plain(definition, executor)
    })
    .collect::<Vec<_>>();
    let resource = crate::tools::mcp::resource_definitions(BTreeMap::from([(
        ToolSourceId::Mcp(McpServerId::new("bounded")),
        McpResourceBinding::new(generation.binding()),
    )]));
    for (entry, arguments) in [
        (&ordinary[0], serde_json::json!({})),
        (
            &resource[2],
            serde_json::json!({"server":"bounded", "uri":"fixture://error"}),
        ),
    ] {
        let result = run_helper(entry, arguments, &tools).await;
        let ToolExecutionStatus::Failed { error } = &result.status else {
            panic!("correlated peer error must fail: {result:?}")
        };
        assert!(
            error.len() <= 1024,
            "final diagnostic escaped its existing byte budget: {}",
            error.len()
        );
        assert!(
            error.contains("HTTP533"),
            "the correlated peer error must reach the final status"
        );
        assert_redacted(&result, secret);
    }
    assert_eq!(peer.fixture.resource_state.reads.load(Ordering::SeqCst), 1);
    assert!(generation.retire_and_close().await.is_none());
    assert_eq!(
        retirement.settle_all().await,
        [] as [std::string::String; 0]
    );
    peer.close(&connection).await;
}

fn assert_redacted(result: &ToolExecutionResult, secret: &str) {
    fn inspect(value: &serde_json::Value, secret: &str) {
        match value {
            serde_json::Value::String(text) => assert!(!text.contains(secret)),
            serde_json::Value::Array(values) => {
                for value in values {
                    inspect(value, secret);
                }
            }
            serde_json::Value::Object(values) => {
                for (key, value) in values {
                    assert!(!key.contains(secret));
                    inspect(value, secret);
                }
            }
            _ => {}
        }
    }
    inspect(&serde_json::to_value(result).unwrap(), secret);
    let escaped = serde_json::to_string(secret).unwrap();
    let escaped = &escaped[1..escaped.len() - 1];
    for rendered in [
        serde_json::to_string(result).unwrap(),
        result.model_facing_projection().as_text(),
    ] {
        assert!(
            !rendered.contains(secret),
            "credential leaked in tool result"
        );
        assert!(
            !rendered.contains(escaped),
            "JSON-escaped credential leaked in tool result"
        );
    }
    if let Some(crate::tools::types::ManagedOutputContinuation::Complete { locator }) =
        result.managed_output.as_deref()
    {
        let output = std::fs::read_to_string(locator).unwrap();
        assert!(
            !output.contains(secret),
            "credential leaked in complete spill"
        );
    }
}

#[test]
fn resource_error_redacts_nested_keys_values_and_diagnostics_before_bounding() {
    // The credential alone is larger than the metadata budget. Redaction must
    // happen first so this safe diagnostic remains available to the caller.
    let secret = format!("RESOURCE_CREDENTIAL_{}", "s".repeat(MAX_METADATA_BYTES));
    let source_credentials = credentials(&secret);
    let result = translate_resource_error(
        rmcp::ErrorData::invalid_params(
            format!("peer rejected {secret}"),
            Some(serde_json::json!({
                (format!("key-{secret}")): [
                    {"nested": format!("value-{secret}"), "safe": 42},
                    true,
                    null
                ]
            })),
        ),
        &source_credentials,
        Instant::now(),
    );
    assert_redacted(&result, &secret);
    let ToolResultContent::Json { value } = &result.content[0] else {
        panic!("structured protocol error");
    };
    assert_eq!(value["error"]["code"], -32602);
    assert_eq!(value["error"]["message"], "peer rejected <redacted>");
    assert_eq!(
        value["error"]["data"]["key-<redacted>"][0]["nested"],
        "value-<redacted>"
    );
    assert_eq!(value["error"]["data"]["key-<redacted>"][0]["safe"], 42);
    assert_eq!(value["error"]["data"]["key-<redacted>"][1], true);
    assert!(value["error"]["data"]["key-<redacted>"][2].is_null());

    let secret = "SENTINEL_CREDENTIAL_MUST_NEVER_SPLIT";
    let source_credentials = credentials(secret);
    for cutoff in [1024, crate::tools::limits::MAX_MODEL_TOOL_RESULT_BYTES] {
        // Cover both whole-result cutoffs and the head/tail diagnostic cutoff.
        for prefix in [cutoff - 12, cutoff / 2 - 48] {
            let result = translate_resource_error(
                rmcp::ErrorData::invalid_params(
                    format!("{}{secret}{}", "x".repeat(prefix), "y".repeat(cutoff)),
                    None,
                ),
                &source_credentials,
                Instant::now(),
            );
            assert_redacted(&result, "SENTINEL");
            assert_redacted(&result, "NEVER_SPLIT");
        }
    }
}

#[tokio::test]
async fn resource_error_redaction_survives_named_helpers_and_aggregate_overflow() {
    use crate::capabilities::ToolSourceId;
    use crate::tools::mcp::{
        McpResourceBinding, McpRuntimeGeneration, McpRuntimeRetirementRegistry,
    };
    let (_directory, tools) = runtime("conv_35b88810-b47f-733a-8000-000000000002");
    let secret = "RESOURCE_ERROR_SENTINEL_72c516d3";
    let retirement = McpRuntimeRetirementRegistry::new();
    let mut peers = Vec::new();
    let mut generations = Vec::new();
    let mut sources = BTreeMap::new();
    for name in ["alpha", "beta", "gamma"] {
        let mut peer = HttpPeer::start(FixtureServer {
            resources_supported: true,
            tools_disabled: true,
            resource_state: fixture::resources::ResourceFixtureState {
                error: Some(rmcp::ErrorData::invalid_params(
                    format!("peer echoed {secret}"),
                    Some(serde_json::json!({
                        (secret): [{"nested": secret, "safe": 73}],
                        "padding": "p".repeat(8 * 1024)
                    })),
                )),
                ..Default::default()
            },
            ..FixtureServer::default()
        })
        .await;
        peer.binding.credentials = credentials(secret);
        let connection = peer.connect_as(&tools, name).await;
        let generation = McpRuntimeGeneration::from_connection(
            McpServerId::new(name),
            connection.clone(),
            None,
            tokio::runtime::Handle::current(),
            &retirement,
        );
        sources.insert(
            ToolSourceId::Mcp(McpServerId::new(name)),
            McpResourceBinding::new(generation.binding()),
        );
        generations.push(generation);
        peers.push((peer, connection));
    }
    let helpers = crate::tools::mcp::resource_definitions(sources);
    let named = run_helper(
        &helpers[2],
        serde_json::json!({"server": "alpha", "uri": "fixture://error"}),
        &tools,
    )
    .await;
    assert!(matches!(named.status, ToolExecutionStatus::Failed { .. }));
    assert_redacted(&named, secret);
    assert!(
        serde_json::to_string(&named)
            .unwrap()
            .contains("<redacted>")
    );
    let aggregate = run_helper(&helpers[0], serde_json::json!({}), &tools).await;
    assert!(matches!(
        aggregate.managed_output.as_deref(),
        Some(crate::tools::types::ManagedOutputContinuation::Unavailable { .. })
    ));
    assert_redacted(&aggregate, secret);
    for generation in generations {
        assert!(generation.retire_and_close().await.is_none());
    }
    for (peer, connection) in peers {
        peer.close(&connection).await;
    }
}

#[test]
fn one_mib_resource_artifact_reopens_and_streams_the_original_digest() {
    use base64::Engine as _;
    use sha2::{Digest as _, Sha256};
    let (_directory, tools) = runtime("conv_35b88810-b47f-733a-8000-000000000005");
    let progress = NoProgress;
    let context = context(&tools, None, &progress);
    let original: Vec<_> = (0..=u8::MAX).cycle().take(1024 * 1024).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(&original);
    let result = translate_resource_contents(
        vec![ResourceContents::blob(encoded, "fixture://one-mib")],
        &context,
        Instant::now(),
    )
    .unwrap();
    assert_eq!(result.status, ToolExecutionStatus::Success);
    let reference = &result.artifacts[0];
    let file = crate::tools::ArtifactStore::open_owned_reader(
        tools.artifacts().root(),
        tools.conversation_id(),
        &reference.artifact_id,
    )
    .unwrap();
    let mut digest = Sha256::new();
    let mut total = 0;
    file.stream_verified(|chunk| {
        assert!(chunk.len() <= 65_536);
        total += chunk.len();
        digest.update(chunk);
        Ok(())
    })
    .unwrap();
    assert_eq!(total, original.len());
    assert_eq!(digest.finalize(), Sha256::digest(&original));
}

#[test]
fn malformed_late_resource_blob_consumes_no_artifact_identities() {
    let (_directory, tools) = runtime("conv_35b88810-b47f-733a-8000-000000000003");
    let progress = NoProgress;
    let context = context(&tools, None, &progress);
    let entries = || {
        std::fs::read_dir(tools.artifacts().root())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let initial_entries = entries();
    for _ in 0..5 {
        let mut contents =
            vec![ResourceContents::blob("YQ==", "fixture://good"); RESOURCE_PREVIEW_BLOCKS + 1];
        contents.push(ResourceContents::blob("%%%", "fixture://bad"));
        let error = translate_resource_contents(contents, &context, Instant::now()).unwrap_err();
        assert!(error.contains("invalid MCP resource blob"));
        assert_eq!(entries(), initial_entries);
    }
    let valid = translate_fixture_resource("fixture://blob", &context);
    assert_eq!(valid.status, ToolExecutionStatus::Success);
    assert_eq!(valid.artifacts[0].artifact_id.as_str(), "artifact_1");
}

#[test]
fn later_resource_storage_failure_preserves_completed_refs_and_consumed_identities() {
    let (_directory, tools) = runtime("conv_35b88810-b47f-733a-8000-000000000004");
    let progress = NoProgress;
    let context = context(&tools, None, &progress);
    let collision = tools.artifacts().root().join("artifact_2.bin");
    std::fs::create_dir(&collision).unwrap();
    let result = translate_resource_contents(
        vec![
            ResourceContents::blob("YQ==", "fixture://first"),
            ResourceContents::blob("Yg==", "fixture://second"),
        ],
        &context,
        Instant::now(),
    )
    .unwrap();
    assert!(
        matches!(&result.status, ToolExecutionStatus::Failed { error }
        if error.contains("artifact storage failed"))
    );
    assert_eq!(result.artifacts.len(), 1);
    let first = &result.artifacts[0];
    assert_eq!(first.artifact_id.as_str(), "artifact_1");
    assert_eq!(first.name.as_deref(), Some("fixture://first"));
    assert_eq!(
        tools.artifacts().read_bounded(&first.artifact_id).unwrap(),
        b"a"
    );
    assert!(
        result
            .model_facing_projection()
            .as_text()
            .contains("artifact_1")
    );
    assert!(
        tools
            .artifacts()
            .root()
            .join("artifact_2.reserved")
            .exists()
    );
    std::fs::remove_dir(collision).unwrap();
    // Reopening must retain the consumed failed reservation, not reuse it.
    let reopened = crate::tools::artifacts::ArtifactStore::new(
        tools.conversation_id().clone(),
        tools.artifacts().root(),
    )
    .unwrap();
    assert_eq!(reopened.create_artifact().unwrap().as_str(), "artifact_3");
}

#[test]
fn resource_blob_identity_is_typed_and_remote_artifact_id_metadata_is_ordinary_data() {
    let (_directory, tools) = runtime("conv_35b88810-b47f-733a-8000-000000000005");
    let progress = NoProgress;
    let result =
        translate_fixture_resource("fixture://ten-blobs", &context(&tools, None, &progress));
    let body = json(&result);
    assert_eq!(result.artifacts.len(), 10);
    for (index, reference) in result.artifacts.iter().enumerate() {
        assert_eq!(
            reference.artifact_id.as_str(),
            format!("artifact_{}", index + 1)
        );
        assert_eq!(
            reference.name.as_deref(),
            Some(format!("fixture://blob-{index}").as_str())
        );
        assert_eq!(
            reference.mime_type.as_deref(),
            Some("application/octet-stream")
        );
        let descriptor = &body["contents"][index];
        assert!(descriptor.get("artifactId").is_none());
        assert_eq!(
            descriptor["_meta"]["artifactId"],
            format!("remote-artifact-{index}")
        );
        assert_eq!(
            tools
                .artifacts()
                .read_bounded(&reference.artifact_id)
                .unwrap(),
            format!("resource-blob-{index}").into_bytes()
        );
    }
}

#[tokio::test]
async fn management_catalog_reads_bounded_pages_without_business_calls() {
    let peer = HttpPeer::start(FixtureServer {
        resources_supported: true,
        tools_empty: true,
        ..FixtureServer::default()
    })
    .await;
    let (_directory, tools) = runtime("conv_01900000-0000-7000-8000-000000000533");
    let connection = peer.connect(&tools).await;
    let transport = connection.acquire().await.unwrap();
    let page = transport
        .runtime()
        .catalog_inventory(crate::tools::mcp::catalog::CatalogKind::Resources, None)
        .await
        .unwrap()
        .first;
    assert!(page.capabilities.resources);
    assert_ne!(
        page.resources,
        [] as [crate::tools::mcp::catalog::ResourceDescriptor; 0]
    );
    assert_eq!(peer.fixture.resource_state.lists.load(Ordering::SeqCst), 2);
    assert_eq!(page.resources.len(), 2);
    assert_eq!(peer.fixture.resource_state.reads.load(Ordering::SeqCst), 0);
    let templates = transport
        .runtime()
        .catalog_inventory(crate::tools::mcp::catalog::CatalogKind::Templates, None)
        .await
        .unwrap()
        .first;
    assert_eq!(templates.templates[0].uri_template, "fixture://{name}");
    assert_eq!(
        peer.fixture.resource_state.templates.load(Ordering::SeqCst),
        2
    );
    peer.close(&connection).await;
}

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rustx_code_mode_protocol::Discovery;
use serde_json::{Value, json};

use crate::capabilities::selection::{SourceExposure, SourcePolicyDocument, SourceToolSelection};
use crate::capabilities::source::ToolSourceDemand;
use crate::capabilities::{
    CapabilityCoordinator, CapabilityCoordinatorConfig, McpStartupDeadline, ToolSourceId,
};
use crate::message::types::{ContentBlockIndex, ToolCallOccurrenceRef};
use crate::runtime::identity::{AttemptId, ConversationId, McpServerId, MessageId};
use crate::runtime::types::CancellationReason;
use crate::runtime::{CancellationSignal, ExecutionCancellation};
use crate::tools::executor::{ProgressReporter, ToolExecutionContext, ToolExecutor, ToolRegistry};
use crate::tools::mcp::fixture::FixtureServer;
use crate::tools::mcp::{McpServerBinding, McpTransportConfig, RESOURCE_TOOL_NAMES};
use crate::tools::types::{
    ToolDefinition, ToolExecutionStatus, ToolInvocation, ToolInvocationId, ToolInvocationMode,
    ToolProgress,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstUse {
    ColdTools,
    WarmTools,
    Resources,
}

#[tokio::test]
async fn cold_code_mode_catalog_invalidates_on_list_changed() {
    check_list_changed(FirstUse::ColdTools).await;
}

#[tokio::test]
async fn code_mode_catalog_adopted_from_another_session_invalidates_on_list_changed() {
    check_list_changed(FirstUse::WarmTools).await;
}

#[tokio::test]
async fn resources_first_code_mode_catalog_invalidates_on_list_changed() {
    check_list_changed(FirstUse::Resources).await;
}

#[allow(clippy::too_many_lines)] // The request, notification and metadata assertions form one ordered scenario.
async fn check_list_changed(first_use: FirstUse) {
    let fixture = FixtureServer {
        resources_supported: true,
        ..FixtureServer::with_list_changed()
    };
    let shutdown = tokio_util::sync::CancellationToken::new();
    let mut config = StreamableHttpServerConfig::default();
    config.cancellation_token = shutdown.child_token();
    let handler = fixture.clone();
    let service = StreamableHttpService::<FixtureServer, LocalSessionManager>::new(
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
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("workspace")).unwrap();
    let id = McpServerId::new("fixture");
    let endpoint = format!("http://{address}/mcp");
    let session = |exposure| coordinator(dir.path(), &id, &endpoint, exposure);
    let lists = || fixture.list_tools_calls.load(Ordering::Acquire);
    if first_use == FirstUse::WarmTools {
        let seed = session(SourceExposure::Direct);
        let snapshot = startup(&seed).await;
        assert_eq!(direct_names(&snapshot), ["echo", "mutate", "slow"]);
        settle(&seed).await;
        assert_eq!(lists(), 1);
        fixture.sink.lock().await.take();
    }

    let owner = session(SourceExposure::CodeMode);
    let snapshot = startup(&owner).await;
    let runtime = snapshot.hook_mcp_binding(&id).unwrap();
    assert!(runtime.connection().published_runtime().is_none());
    let bound = owner.build_code_directory(&snapshot);
    let cancellation = ExecutionCancellation::detached(
        CancellationSignal::new(),
        CancellationReason::UserRequested,
    );
    if first_use == FirstUse::Resources {
        let (list, _) = bound
            .resolve(&[RESOURCE_TOOL_NAMES[0].into()], &cancellation)
            .await
            .unwrap();
        invoke(
            &snapshot,
            &list.definition,
            list.executor.as_ref(),
            json!({"server": "fixture"}),
        )
        .await;
        assert_eq!(fixture.resource_state.lists.load(Ordering::Acquire), 1);
        assert_eq!(lists(), 0, "Resources connected without tools/list");
        assert!(runtime.connection().published_runtime().is_some());
    }

    let namespace = || vec![json!("fixture")];
    let before = bound
        .discover(Discovery::DescribeNamespace, namespace(), &cancellation)
        .await
        .unwrap();
    assert_eq!(tool_names(&before), ["echo", "mutate", "slow"]);
    assert_eq!(lists(), 1);
    let (mutate, _) = bound
        .resolve(&["fixture".into(), "mutate".into()], &cancellation)
        .await
        .unwrap();
    if first_use == FirstUse::WarmTools {
        assert!(
            runtime.connection().published_runtime().is_none(),
            "the second Session bound the qualified catalog without connecting"
        );
    }

    // Establish the callable transport and await its subscription before invoking mutate.
    let connection = runtime.connection().acquire().await.unwrap();
    let transport = connection.runtime();
    let epoch = transport.change_epoch();
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.sink.lock().await.is_none() {
            fixture.listen_ready.notified().await;
        }
    })
    .await
    .expect("live tools/list_changed subscription");
    invoke(
        &snapshot,
        &mutate.definition,
        mutate.executor.as_ref(),
        json!({}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), transport.wait_for_change(epoch))
        .await
        .unwrap();
    assert_eq!(transport.change_epoch(), epoch + 1);
    let lists_after_mutate = if first_use == FirstUse::WarmTools {
        2
    } else {
        1
    };
    assert_eq!(lists(), lists_after_mutate);
    assert_eq!(
        bound
            .discover(Discovery::DescribeNamespace, namespace(), &cancellation)
            .await
            .unwrap(),
        before
    );
    assert_eq!(
        lists(),
        lists_after_mutate,
        "the bound Code Mode owner stays frozen"
    );

    // Exercise each new consumer as the first reader after a notification.
    let order = if first_use == FirstUse::Resources {
        [SourceExposure::Direct, SourceExposure::CodeMode]
    } else {
        [SourceExposure::CodeMode, SourceExposure::Direct]
    };
    for exposure in order {
        let next = session(exposure);
        let fresh = startup(&next).await;
        if exposure == SourceExposure::Direct {
            assert_eq!(
                direct_names(&fresh),
                ["echo", "new_tool"],
                "new Direct consumer"
            );
        } else {
            let view = next
                .build_code_directory(&fresh)
                .discover(Discovery::DescribeNamespace, namespace(), &cancellation)
                .await
                .unwrap();
            assert_eq!(
                tool_names(&view),
                ["echo", "new_tool"],
                "new Code Mode consumer"
            );
        }
        assert_eq!(
            lists(),
            lists_after_mutate + 1,
            "only the first new consumer needs a live tools/list"
        );
        settle(&next).await;
    }

    settle(&owner).await;
    shutdown.cancel();
    server.abort();
    let _ = server.await;
}

async fn settle(coordinator: &CapabilityCoordinator) {
    coordinator.retire_current_mcp_runtimes();
    coordinator.settle_ready_mcp_runtimes().await.unwrap();
}

fn coordinator(
    product: &Path,
    id: &McpServerId,
    endpoint: &str,
    exposure: SourceExposure,
) -> CapabilityCoordinator {
    let conversation_id = ConversationId::generate();
    let environment_store_root = product.join("environments").join(conversation_id.as_str());
    let source = ToolSourceId::Mcp(id.clone());
    let mut profile = crate::local_runtime::config::builtin_root_profile();
    profile.tools.sources.insert(
        source.clone(),
        SourcePolicyDocument {
            exposure,
            selection: SourceToolSelection::All,
            tool_exposure: std::collections::BTreeMap::default(),
        },
    );
    CapabilityCoordinator::new(CapabilityCoordinatorConfig {
        source_demand: ToolSourceDemand::new(
            (exposure == SourceExposure::Direct).then_some(source),
            crate::runtime::resources::ManagedPythonCatalog::default(),
        ),
        conversation_id,
        workspace: crate::tools::Workspace::new(product.join("workspace")).unwrap(),
        base_tool_registry: Arc::new(ToolRegistry::new()),
        extension_tools: crate::extensions::ExtensionToolPlane::none(),
        agent_activation: crate::capabilities::AgentActivation {
            profile,
            ..Default::default()
        },
        skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
        mcp_servers: [(
            id.clone(),
            McpServerBinding {
                credentials: crate::credentials::SourceCredentials::default(),
                transport: McpTransportConfig::StreamableHttp {
                    endpoint: endpoint.to_owned(),
                    headers: std::collections::BTreeMap::new(),
                },
                policy: crate::tools::types::ToolInvocationPolicy::default(),
                permissions: None,
                tool_permissions: std::collections::BTreeMap::new(),
                plugin: None,
            },
        )]
        .into(),
        base_environment: crate::tools::environment::ToolEnvironment::new(),
        environment_store_root,
    })
    .unwrap()
}

fn direct_names(snapshot: &crate::capabilities::CapabilitySnapshot) -> Vec<&str> {
    snapshot
        .available_tools()
        .tools()
        .iter()
        .filter(|tool| {
            matches!(
                tool.definition.origin,
                crate::tools::types::ToolOrigin::Mcp { .. }
            )
        })
        .map(|tool| tool.definition.source_local_name())
        .collect()
}

fn tool_names(view: &Value) -> Vec<&str> {
    view["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            tool.as_str()
                .unwrap()
                .strip_prefix("mcp__fixture__")
                .unwrap()
        })
        .collect()
}

async fn startup(
    coordinator: &CapabilityCoordinator,
) -> Arc<crate::capabilities::CapabilitySnapshot> {
    let discovery =
        crate::skills::SkillDiscovery::with_config(crate::skills::SkillDiscoveryConfig::default())
            .discover();
    let candidate = coordinator
        .prepare_startup_candidate(
            discovery,
            McpStartupDeadline::default(),
            &CancellationSignal::new(),
        )
        .await
        .unwrap();
    coordinator.commit(candidate).unwrap()
}

async fn invoke(
    snapshot: &crate::capabilities::CapabilitySnapshot,
    definition: &ToolDefinition,
    executor: &dyn ToolExecutor,
    arguments: Value,
) {
    struct NoProgress;
    impl ProgressReporter for NoProgress {
        fn report(&self, _: ToolProgress) {}
    }
    let artifacts = tempfile::tempdir().unwrap();
    let runtime = crate::tools::runtime::ConversationToolRuntime::new(
        snapshot.conversation_id().clone(),
        snapshot.workspace_root(),
        artifacts.path(),
    )
    .unwrap();
    let output = crate::tools::invocation::ProgrammaticOutput::new();
    let mut context = ToolExecutionContext::new(
        runtime.conversation_id(),
        None,
        ExecutionCancellation::detached(
            CancellationSignal::new(),
            CancellationReason::UserRequested,
        ),
        runtime.workspace(),
        &NoProgress,
        runtime.artifacts(),
        runtime.tool_output(),
        runtime.environment(),
    );
    context.programmatic_output = Some(&output);
    let result = executor
        .start(
            ToolInvocation {
                id: ToolInvocationId::Programmatic {
                    attempt_id: AttemptId::new("attempt"),
                    parent: ToolCallOccurrenceRef::new(
                        MessageId::new(format!("fixture-{}", definition.name)),
                        ContentBlockIndex::new(0),
                    ),
                    child_sequence: 1,
                },
                tool_id: definition.id.clone(),
                tool_name: definition.name.clone(),
                mode: ToolInvocationMode::Foreground,
                arguments,
            },
            context,
        )
        .completion
        .await;
    assert_eq!(result.status, ToolExecutionStatus::Success, "{result:?}");
}

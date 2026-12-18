use super::*;
use crate::runtime::permission::{ResourcePermissionSet, ResourcePermissionValue};
use crate::tools::mcp::fixture::streamable_http::{HttpFixture, HttpFixtureControl};
use crate::tools::mcp::{McpConnection, McpRuntimeGeneration, McpRuntimeRetirementRegistry};
use std::time::Duration;

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn global_snapshot_and_plan_do_not_wait_for_a_held_named_discovery() {
    let root = tempfile::tempdir().unwrap();
    let workspace = crate::tools::Workspace::new(root.path()).unwrap();
    let retirement = McpRuntimeRetirementRegistry::new();
    let first = HttpFixture::start(HttpFixtureControl::new()).await;
    let other = HttpFixture::start(HttpFixtureControl::new()).await;
    let open = |name: &str, fixture: &HttpFixture| {
        let id = McpServerId::new(name);
        let connection = McpConnection::lazy(
            id.clone(),
            fixture.binding(),
            workspace.clone(),
            Arc::default(),
            CancellationSignal::new(),
        );
        McpRuntimeGeneration::from_connection(
            id,
            connection,
            None,
            tokio::runtime::Handle::current(),
            &retirement,
        )
    };
    let server = open("docs", &first);
    let sleeping = open("sleeping", &other);
    let echo = first.control.echo();
    let pulse = first.control.pulse();
    let policy = SourcePolicyDocument {
        exposure: SourceExposure::CodeMode,
        selection: SourceToolSelection::exact(vec![echo.clone(), pulse.clone()]).unwrap(),
        resources: None,
        resume_code_mode: false,
        resume_code_tools: std::collections::BTreeSet::new(),
        tool_exposure: [(pulse.clone(), SourceExposure::Disabled)].into(),
    };
    let mut binding = first.binding();
    let permissions = ResourcePermissionSet {
        plan: ResourcePermissionValue::Deny,
        ..Default::default()
    };
    binding.tool_permissions.insert(echo.clone(), permissions);
    let directory = Directory::new(
        [registration("local", "Find documentation.", json!({}))],
        [
            (
                ToolSourceId::Mcp(server.server_id().clone()),
                policy,
                binding,
                server.binding(),
            ),
            (
                ToolSourceId::Mcp(sleeping.server_id().clone()),
                SourcePolicyDocument {
                    exposure: SourceExposure::CodeMode,
                    selection: SourceToolSelection::All,
                    resources: None,
                    resume_code_mode: false,
                    resume_code_tools: std::collections::BTreeSet::new(),
                    tool_exposure: BTreeMap::new(),
                },
                other.binding(),
                sleeping.binding(),
            ),
        ],
        Arc::new(Semaphore::new(1)),
    );
    let prompt = directory.guidance(&std::collections::BTreeSet::new());
    assert!(
        prompt
            .render()
            .contains("- mcp__docs — Connecting in background")
    );
    let path = ["MCP".into(), "Docs".into(), identifier(&echo)];
    assert!(
        matches!(directory.resolve_plan(&path), Ok(Some(PlanTarget::PendingMcp(Some(policy)))) if policy == permissions)
    );
    assert!(
        directory
            .resolve_plan(std::slice::from_ref(&echo))
            .unwrap()
            .is_none()
    );
    for denied in [&pulse, &first.control.announce()] {
        let name = ["docs".into(), identifier(denied)];
        assert!(directory.resolve_plan(&name).unwrap().is_none());
        assert!(directory.resolve(&name, &cancel()).await.is_err());
    }
    let overview = ask(&directory, Discovery::Api, vec![]).await;
    assert!(
        overview
            .as_str()
            .unwrap()
            .contains("Pending namespaces not searched: mcp__docs, mcp__sleeping")
    );
    assert_eq!(first.control.catalog_reads(), 0);
    first.control.hold_catalog();
    let named = ask(
        &directory,
        Discovery::Api,
        vec![json!(["docs", {"query":"echo","namespace":"docs"}])],
    );
    let global = async {
        first.control.wait_catalog(1).await;
        let all = ask(&directory, Discovery::AllTools, vec![]).await;
        assert_eq!(all.as_array().unwrap().len(), 1);
        assert_eq!(all[0]["name"], "local");
        let found = ask(
            &directory,
            Discovery::SearchTools,
            vec![json!("documentation")],
        )
        .await;
        assert_eq!(found, all);
        let api = ask(
            &directory,
            Discovery::Api,
            vec![json!({"query":"documentation"})],
        )
        .await;
        assert!(api.as_str().unwrap().contains("api(\"mcp__docs\")"));
        assert_eq!(other.control.catalog_reads(), 0);
        first.control.release_catalog();
    };
    let (answer, ()) = tokio::time::timeout(
        Duration::from_secs(10),
        Box::pin(async { tokio::join!(named, global) }),
    )
    .await
    .expect("global discovery must not take a catalog permit");
    let id = format!("mcp__docs__{}", identifier(&echo));
    assert!(answer.as_str().unwrap().contains(&id));
    let namespace = ask(
        &directory,
        Discovery::DescribeNamespace,
        vec![json!("docs")],
    )
    .await;
    assert_eq!(namespace["tools"], json!([id]));
    let instructions = "Use the fixture vocabulary for indexing.";
    assert_eq!(namespace["instructions"], instructions);
    assert_eq!(answer.as_str().unwrap().matches(instructions).count(), 1);
    assert_eq!(
        ask(
            &directory,
            Discovery::SearchTools,
            vec![json!("vocabulary")]
        )
        .await[0]["name"],
        id
    );
    assert!(
        answer
            .as_str()
            .unwrap()
            .contains("structuredContent?: unknown")
    );
    assert_eq!(
        ask(
            &directory,
            Discovery::SearchTools,
            vec![json!("echo"), json!({"namespace":"docs"})]
        )
        .await[0]["name"],
        id
    );
    assert_eq!(
        ask(&directory, Discovery::AllTools, vec![])
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let Some(PlanTarget::Known(registration)) = directory.resolve_plan(&path).unwrap() else {
        panic!("bound catalog is inspectable")
    };
    assert_eq!(registration.resource_permissions, Some(permissions));
    let (call, display) = directory.resolve(&path, &cancel()).await.unwrap();
    assert_eq!(call.definition.source_local_name(), echo);
    assert_eq!(display.source, "docs");
    for denied in [pulse, first.control.announce()] {
        let denied = ["docs".to_owned(), identifier(&denied)];
        assert!(directory.resolve_plan(&denied).unwrap().is_none());
        assert!(directory.resolve(&denied, &cancel()).await.is_err());
        assert!(
            ask(
                &directory,
                Discovery::DescribeTool,
                vec![json!(denied.join("."))]
            )
            .await
            .is_null()
        );
    }
    let current = directory
        .guidance(&std::collections::BTreeSet::new())
        .render();
    assert!(!current.contains("- mcp__docs — Connecting in background"));
    assert!(current.contains("- mcp__sleeping — Connecting in background"));
    assert_eq!(first.control.catalog_reads(), 1);
    assert_eq!(other.control.catalog_reads(), 0);
    assert_eq!(first.control.accepted_calls(), 0);
    assert_eq!(other.control.accepted_calls(), 0);
    assert!(server.retire_and_close().await.is_none());
    assert!(sleeping.retire_and_close().await.is_none());
    first.shutdown().await;
    other.shutdown().await;
}

#[tokio::test]
async fn failed_child_prefetch_offers_scoped_retry_and_recovers() {
    let root = tempfile::tempdir().unwrap();
    let retirement = McpRuntimeRetirementRegistry::new();
    let control = HttpFixtureControl::new();
    let offline = HttpFixture::start(control.clone()).await;
    let binding = offline.binding();
    let endpoint = offline.endpoint.clone();
    offline.shutdown().await;
    let id = McpServerId::new("docs");
    let connection = McpConnection::lazy(
        id.clone(),
        binding.clone(),
        crate::tools::Workspace::new(root.path()).unwrap(),
        Arc::default(),
        CancellationSignal::new(),
    );
    let server = McpRuntimeGeneration::from_connection(
        id.clone(),
        connection,
        None,
        tokio::runtime::Handle::current(),
        &retirement,
    );
    let policy = SourcePolicyDocument {
        exposure: SourceExposure::CodeMode,
        selection: SourceToolSelection::All,
        resources: None,
        resume_code_mode: false,
        resume_code_tools: std::collections::BTreeSet::new(),
        tool_exposure: BTreeMap::new(),
    };
    let directory = Arc::new(Directory::new(
        [],
        [(
            ToolSourceId::Mcp(id.clone()),
            policy.clone(),
            binding.clone(),
            server.binding(),
        )],
        Arc::new(Semaphore::new(1)),
    ));
    let guidance = || {
        directory
            .guidance(&std::collections::BTreeSet::new())
            .render()
    };
    directory.prefetch_child();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !guidance().contains("retry discovery") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!guidance().contains("Connecting in background"));
    let address = endpoint
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/mcp")
        .unwrap();
    let online = HttpFixture::start_on(address, control).await;
    let answer = ask(&directory, Discovery::Api, vec![json!("mcp__docs")]).await;
    assert!(
        answer
            .as_str()
            .unwrap()
            .contains(&identifier(&online.control.echo()))
    );
    assert!(!guidance().contains("retry discovery"));
    assert_eq!(online.control.catalog_reads(), 1);
    let bound = directory.sources[0].bound.get().unwrap();
    let mut discovery = (*bound.snapshot.discovery).clone();
    discovery.instructions = None;
    discovery.server.title = None;
    let visible = |discovery| {
        let view = Directory::new(
            [],
            [(
                ToolSourceId::Mcp(id.clone()),
                policy.clone(),
                binding.clone(),
                server.binding(),
            )],
            Arc::new(Semaphore::new(1)),
        );
        let source = &view.sources[0];
        source.bound.get_or_init(|| {
            Directory::bind_snapshot(source, McpCatalogSnapshot::new(Arc::new(discovery)))
        });
        view.guidance(&std::collections::BTreeSet::new())
    };
    let before = visible(discovery.clone());
    assert!(discovery.tools.pop().is_some());
    let after = visible(discovery);
    assert_eq!(before.render(), after.render());
    assert_eq!(
        before, after,
        "membership alone must not change Agent Status"
    );
    assert!(server.retire_and_close().await.is_none());
    online.shutdown().await;
}

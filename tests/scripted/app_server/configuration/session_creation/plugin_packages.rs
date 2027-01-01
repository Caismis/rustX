use super::{ApplyUnit, Fixture, UnitApplication, applied, bounded};
use crate::local_runtime::configuration::settings::SourceTarget;
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use crate::local_runtime::session_runtime_manager::RetainedPlugin;
use rustx_execution_protocol::skills::PLUGIN_DATA;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use {
    crate::plugins::{PluginCacheKey, force_local_plugin_refresh},
    rustx_declarations::plugins::{PluginRef, PluginRelease},
};
use {
    crate::runtime::RuntimeResourceSnapshot,
    rustx_transcript::runtime::cancellation::CancellationSignal,
};

const SCRIPT: &str = r"#!/usr/bin/env python3
import json
import os
import pathlib
import sys

root = pathlib.Path(os.environ['PLUGIN_ROOT'])
data = pathlib.Path(os.environ['PLUGIN_DATA'])
assert pathlib.Path.cwd() == root
assert sys.argv[1:] == ['--input=does/not/exist.json', str(data), '${UNKNOWN}']
assert os.environ['FIXTURE'] == str(root) + ':' + str(data)
payload = (pathlib.Path(__file__).parent / 'sibling.txt').read_text()
with (data / 'starts').open('a') as log:
    log.write(payload + '\n')
for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request:
        continue
    reply = {'jsonrpc': '2.0', 'id': request['id']}
    method = request['method']
    if method == 'initialize':
        reply['result'] = {'protocolVersion': '2025-11-25', 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'fixture', 'version': '1'}}
    elif method == 'tools/list':
        reply['result'] = {'tools': [{'name': 'echo', 'description': payload, 'inputSchema': {'type': 'object'}}]}
    elif method == 'tools/call':
        with (data / 'calls').open('a') as log:
            log.write(payload + '\n')
        if request.get('params', {}).get('arguments', {}).get('disconnect'):
            os._exit(1)
        reply['result'] = {'content': [{'type': 'text', 'text': payload}]}
    else:
        reply['error'] = {'code': -32601, 'message': 'unknown method'}
    print(json.dumps(reply), flush=True)
";

fn package(agents: &Path, version: Option<&str>, payload: &str) -> PathBuf {
    let path = agents.join("plugins/fixture");
    let bin = path.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let mut manifest = serde_json::json!({"$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json", "name": "fixture"});
    if let Some(version) = version {
        manifest["version"] = version.into();
    }
    std::fs::write(path.join("plugin.json"), manifest.to_string()).unwrap();
    std::fs::write(
        path.join("mcp.json"),
        serde_json::json!({
            "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
            "mcpServers": {"tools": {
                "type": "stdio", "command": "./bin/peer",
                "args": ["--input=does/not/exist.json", "${PLUGIN_DATA}", "${UNKNOWN}"],
                "env": {"FIXTURE": "${PLUGIN_ROOT}:${PLUGIN_DATA}"}
            }}
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(bin.join("peer"), SCRIPT).unwrap();
    std::fs::set_permissions(bin.join("peer"), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(bin.join("sibling.txt"), payload).unwrap();
    std::fs::write(path.join(".asset"), b"root dot file").unwrap();
    if !path.join("alias").is_file() {
        symlink("bin/sibling.txt", path.join("alias")).unwrap();
    }
    path
}

fn configure(fixture: &Fixture, user: bool) -> PathBuf {
    let sources = fixture.manager.configuration.source_bindings();
    let workspace_config = fixture.workspaces[0].join("rustx.toml");
    let owner_config = if user {
        &sources.config_path
    } else {
        &workspace_config
    };
    let mut config = std::fs::read_to_string(owner_config).unwrap();
    config.push_str(
        "
[plugin_packages.fixture]
enabled = true
",
    );
    std::fs::write(owner_config, config).unwrap();
    crate::launch_fixture::require_mcp_leaf(
        &fixture.workspaces[0],
        "inspect_plugin",
        "plugin:fixture:tools",
        "echo",
    );
    if user {
        sources.home_directory.join("rustx/.agents")
    } else {
        fixture.workspaces[0].join(".agents")
    }
}

async fn start_isolated_client(fixture: &Fixture) -> tokio::process::Child {
    let launcher = fixture.workspaces[0].join("client-launcher");
    let binary = std::env::current_exe()
        .unwrap()
        .with_file_name("rustx-execution-client");
    symlink(binary, launcher.with_file_name("client-real")).unwrap();
    std::fs::write(&launcher, r#"#!/bin/sh
set -eu
bin=${0%/*}
unset RUSTX_CLIENT_DOMAIN_STAGING
exec /usr/bin/bwrap --die-with-parent --ro-bind / / --dev /dev --bind /tmp /tmp --bind "$HOME/rustx" "$HOME/rustx" --tmpfs "$HOME/rustx/.agents/plugins" -- "$bin/client-real" "$@"
"#).unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    fixture.start_execution_via(0, Some(&launcher)).await
}

fn endpoint(fixture: &Fixture) -> Arc<LocalExecutionEndpoint> {
    fixture
        .manager
        .execution_endpoint(&fixture.sessions[0].id)
        .unwrap()
}

async fn prepare_plugin(fixture: &Fixture) -> crate::runtime::workflow::InvocationResources {
    let runtime = fixture
        .manager
        .configuration_runtime(&fixture.sessions[0].id)
        .unwrap();
    let resources = runtime.runtime_resources();
    crate::runtime::workflow::InvocationResources::prepare(
        runtime.capability(),
        &resources,
        &rustx_transcript::runtime::workflow::WorkflowId::parse("inspect_plugin").unwrap(),
        rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        &CancellationSignal::new(),
    )
    .await
    .unwrap()
}

fn retained(resources: &RuntimeResourceSnapshot) -> &Arc<RetainedPlugin> {
    resources.capability().mcp_servers()
        [&crate::tools::mcp::plugin_registration("fixture", "tools")]
        .plugin
        .as_ref()
        .unwrap()
        .retained
        .as_ref()
        .unwrap()
}

fn assert_executed(resources: &RuntimeResourceSnapshot, expected: &str) {
    let tool = resources
        .capability()
        .available_tools()
        .registrations()
        .iter()
        .map(|entry| &entry.definition)
        .find(|tool| tool.name == "mcp__fixture__tools__echo");
    assert_eq!(
        tool.as_ref().map(|tool| tool.description.as_str()),
        Some(expected)
    );
}

fn data_path(fixture: &Fixture, copy: &RetainedPlugin) -> PathBuf {
    endpoint(fixture)
        .client_user_root()
        .unwrap()
        .join(PLUGIN_DATA)
        .join(&copy.reference.authority)
}

async fn invoke(
    fixture: &Fixture,
    resources: &RuntimeResourceSnapshot,
    arguments: serde_json::Value,
) -> rustx_transcript::tools::types::ToolExecutionResult {
    use rustx_transcript::tools::types::{ToolInvocation, ToolInvocationId, ToolInvocationMode};
    use {crate::tools::executor::ToolExecutionContext, rustx_host::tools::ProgressReporter};
    struct Silent;
    impl ProgressReporter for Silent {
        fn report(&self, _: rustx_transcript::tools::types::ToolProgress) {}
    }
    let runtime = fixture
        .manager
        .configuration_runtime(&fixture.sessions[0].id)
        .unwrap();
    let tools = runtime.tool_runtime();
    let registration = resources
        .capability()
        .available_tools()
        .registrations()
        .iter()
        .find(|entry| entry.definition.name == "mcp__fixture__tools__echo")
        .cloned()
        .unwrap();
    let context = ToolExecutionContext::new(
        tools.conversation_id(),
        None,
        rustx_transcript::runtime::cancellation::ExecutionCancellation::detached(
            CancellationSignal::new(),
            rustx_transcript::runtime::types::CancellationReason::UserRequested,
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
                    call_id: crate::runtime::identity::ToolCallId::new("plugin-fixture"),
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

async fn reconcile(fixture: &Fixture, target: &SourceTarget) {
    fixture
        .manager
        .reconcile_configuration(target)
        .await
        .unwrap();
    let outcome = applied(fixture, 0).await;
    assert_eq!(
        outcome.units[&ApplyUnit::Capabilities],
        UnitApplication::Applied,
        "{outcome:?}"
    );
}

fn retain_request(
    endpoint: Arc<LocalExecutionEndpoint>,
    reference: PluginRef,
    key: PluginCacheKey,
    source: Option<PathBuf>,
) -> tokio::task::JoinHandle<std::io::Result<Arc<RetainedPlugin>>> {
    tokio::task::spawn_blocking(move || {
        endpoint.retain_plugin(
            &reference,
            &key,
            source.as_deref(),
            &CancellationSignal::new(),
            Instant::now() + Duration::from_secs(20),
        )
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p3_new_client_gets_one_full_copy_and_hot_retain_reads_zero_assets() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let source = package(&configure(&fixture, true), Some("1"), "original payload");
        let mut client = start_isolated_client(&fixture).await;
        fixture.load(0).await.unwrap().unwrap();
        let endpoint = endpoint(&fixture);
        let old_invocation = Box::pin(prepare_plugin(&fixture)).await;
        let old = old_invocation.snapshot.clone();
        let copy = retained(&old);
        let wire_bytes = endpoint.plugin_io.transferred_bytes.load(Relaxed);
        assert_eq!(
            wire_bytes,
            [
                "plugin.json",
                "mcp.json",
                "bin/peer",
                "bin/sibling.txt",
                ".asset",
                "alias"
            ]
            .into_iter()
            .map(|file| std::fs::metadata(source.join(file)).unwrap().len())
            .sum::<u64>()
        );
        assert_eq!(endpoint.plugin_io.asset_opens.load(Relaxed), 4);
        assert_eq!(endpoint.plugin_io.marker_reads.load(Relaxed), 2);
        assert_eq!(
            std::fs::read(copy.root.join(".asset")).unwrap(),
            b"root dot file"
        );
        assert_eq!(
            std::fs::read(copy.root.join("alias")).unwrap(),
            b"original payload"
        );
        assert!(
            !std::fs::symlink_metadata(copy.root.join("alias"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_executed(&old, "original payload");
        assert_ne!(copy.root, source);

        package(
            source.parent().unwrap().parent().unwrap(),
            Some("1"),
            "changed without release",
        );
        std::fs::write(source.join("mcp.json"), b"invalid replacement").unwrap();
        reconcile(&fixture, &SourceTarget::User).await;
        let warm_invocation = Box::pin(prepare_plugin(&fixture)).await;
        let warm = warm_invocation.snapshot.clone();
        assert_eq!(retained(&warm).root, copy.root);
        assert_executed(&warm, "original payload");
        assert_eq!(
            endpoint.plugin_io.transferred_bytes.load(Relaxed),
            wire_bytes
        );
        assert_eq!(endpoint.plugin_io.asset_opens.load(Relaxed), 4);
        assert_eq!(endpoint.plugin_io.marker_reads.load(Relaxed), 2);
        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p3_workspace_copy_uses_no_wire_asset_chunks() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let original = package(&configure(&fixture, false), Some("1"), "workspace payload");
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let endpoint = endpoint(&fixture);
        let snapshot_invocation = Box::pin(prepare_plugin(&fixture)).await;
        let snapshot = snapshot_invocation.snapshot.clone();
        assert_executed(&snapshot, "workspace payload");
        assert_ne!(retained(&snapshot).root, original);
        assert_eq!(endpoint.plugin_io.workspace_copies.load(Relaxed), 1);
        assert_eq!(endpoint.plugin_io.transferred_bytes.load(Relaxed), 0);
        assert_eq!(endpoint.plugin_io.asset_opens.load(Relaxed), 0);
        assert_eq!(endpoint.plugin_io.marker_reads.load(Relaxed), 2);
        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p3_version_and_force_move_directory_and_adopted_binding() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let agents = configure(&fixture, true);
        package(&agents, Some("1"), "first");
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let first_invocation = Box::pin(prepare_plugin(&fixture)).await;
        let first = first_invocation.snapshot.clone();
        assert_executed(&first, "first");
        let first_copy = retained(&first);
        let data = data_path(&fixture, first_copy);
        let old_lease = first.capability().acquire_mcp_leases().unwrap();
        std::fs::write(data.join("state"), b"persistent").unwrap();

        package(&agents, Some("2"), "second");
        reconcile(&fixture, &SourceTarget::User).await;
        let second_invocation = Box::pin(prepare_plugin(&fixture)).await;
        let second = second_invocation.snapshot.clone();
        assert_ne!(second.revision(), first.revision());
        assert_ne!(
            second.capability().revision(),
            first.capability().revision()
        );
        assert_ne!(retained(&second).root, first_copy.root);
        assert_executed(&second, "second");

        package(&agents, Some("2"), "forced");
        let registration = crate::tools::mcp::plugin_registration("fixture", "tools");
        let reference = &second.capability().mcp_servers()[&registration]
            .plugin
            .as_ref()
            .unwrap()
            .provenance
            .reference;
        force_local_plugin_refresh(&agents, reference, None).unwrap();
        reconcile(&fixture, &SourceTarget::User).await;
        let forced_invocation = Box::pin(prepare_plugin(&fixture)).await;
        let forced = forced_invocation.snapshot.clone();
        assert_ne!(forced.revision(), second.revision());
        assert_ne!(
            forced.capability().revision(),
            second.capability().revision()
        );
        assert_ne!(retained(&forced).root, retained(&second).root);
        assert_executed(&forced, "forced");
        assert_eq!(
            std::fs::read(first_copy.root.join("bin/sibling.txt")).unwrap(),
            b"first"
        );
        assert_eq!(
            std::fs::read(retained(&second).root.join("bin/sibling.txt")).unwrap(),
            b"second"
        );
        assert_eq!(
            retained(&forced).reference.authority,
            first_copy.reference.authority
        );
        assert_eq!(std::fs::read(data.join("state")).unwrap(), b"persistent");
        assert_eq!(
            std::fs::read_to_string(data.join("starts")).unwrap(),
            "first\nsecond\nforced\n"
        );
        let old = Box::pin(invoke(&fixture, &first, serde_json::json!({}))).await;
        let current = Box::pin(invoke(&fixture, &forced, serde_json::json!({}))).await;
        assert!(matches!(
            old.status,
            rustx_transcript::tools::types::ToolExecutionStatus::Failed { .. }
        ));
        assert_eq!(
            current.status,
            rustx_transcript::tools::types::ToolExecutionStatus::Success
        );
        assert_eq!(
            std::fs::read_to_string(data.join("calls")).unwrap(),
            "forced\n"
        );
        drop(old_lease);
        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p3_concurrent_bind_joins_flight_and_reuses_lease() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let source = package(&configure(&fixture, true), Some("1"), "concurrent");
        let mut client = fixture.start_execution(0).await;
        let endpoint = endpoint(&fixture);
        let captured = fixture
            .manager
            .configuration
            .capture_plugins(None, None, Some("fixture"));
        let installation = captured.user.installations.values().next().unwrap();
        let reference = installation.reference.clone().unwrap();
        let key = installation.cache_key.clone().unwrap();
        let left = retain_request(
            endpoint.clone(),
            reference.clone(),
            key.clone(),
            Some(source.clone()),
        );
        let right = retain_request(
            endpoint.clone(),
            reference.clone(),
            key.clone(),
            Some(source),
        );
        let (left, right) = tokio::join!(left, right);
        let left = left.unwrap().unwrap();
        let right = right.unwrap().unwrap();
        assert!(Arc::ptr_eq(&left, &right));
        assert_eq!(endpoint.plugin_io.marker_reads.load(Relaxed), 2);
        assert_eq!(endpoint.plugin_io.asset_opens.load(Relaxed), 4);
        let transferred = endpoint.plugin_io.transferred_bytes.load(Relaxed);
        assert!(transferred > 0);
        drop((left, right));

        let warm = retain_request(endpoint.clone(), reference.clone(), key, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            std::fs::read(warm.root.join("bin/sibling.txt")).unwrap(),
            b"concurrent"
        );
        assert_eq!(endpoint.plugin_io.marker_reads.load(Relaxed), 4);
        assert_eq!(endpoint.plugin_io.asset_opens.load(Relaxed), 4);
        assert_eq!(
            endpoint.plugin_io.transferred_bytes.load(Relaxed),
            transferred
        );

        let missing_version = PluginRef {
            release: PluginRelease::Version("not-retained".into()),
            ..reference
        };
        let missing_key = PluginCacheKey::for_binding(&missing_version, "");
        assert_eq!(
            retain_request(endpoint, missing_version, missing_key, None)
                .await
                .unwrap()
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p3_restart_restores_exact_pin_or_reports_missing() {
    use crate::local_runtime::plugin_resources::{PluginBindingSet, PluginBindingState};
    use crate::local_runtime::session_inputs::SessionPluginOverride;
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 2).await;
        let agents = configure(&fixture, true);
        let source = package(&agents, Some("1"), "retained");
        fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[0].id)
            .await
            .unwrap();
        let capture = || {
            fixture
                .manager
                .configuration
                .capture_plugins(None, None, Some("fixture"))
        };
        let row = capture().user.installations.into_values().next().unwrap();
        force_local_plugin_refresh(&agents, row.reference.as_ref().unwrap(), None).unwrap();
        let row = capture().user.installations.into_values().next().unwrap();
        let reference = row.reference.unwrap();
        let key = row.cache_key.unwrap();
        assert!(reference.refresh.is_some());
        let old = retain_request(endpoint(&fixture), reference.clone(), key, Some(source))
            .await
            .unwrap()
            .unwrap();
        let old_root = old.root.clone();
        drop(old);
        fixture
            .manager
            .settle_fixture_local_machine()
            .await
            .unwrap();
        package(&agents, Some("2"), "live replacement");
        let second_endpoint = fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[1].id)
            .await
            .unwrap();
        let mut catalogs = capture();
        let binding = reference.source.binding.clone();
        let missing = PluginRef {
            release: PluginRelease::Version("missing".into()),
            ..reference.clone()
        };
        for (reference, expected) in [(reference, true), (missing, false)] {
            let pins = [(
                binding.clone(),
                SessionPluginOverride::Bind((&reference).into()),
            )]
            .into();
            let mut resolved = PluginBindingSet::resolve_for_binding(
                &catalogs,
                &std::collections::BTreeMap::new(),
                &std::collections::BTreeMap::new(),
                Some(&pins),
            );
            let endpoint = second_endpoint.clone();
            (resolved, catalogs) = tokio::task::spawn_blocking(move || {
                resolved
                    .retain_packages(&mut catalogs, &endpoint, &CancellationSignal::new())
                    .unwrap();
                (resolved, catalogs)
            })
            .await
            .unwrap();
            if expected {
                let package = resolved
                    .enabled()
                    .next()
                    .unwrap()
                    .retained
                    .as_ref()
                    .unwrap();
                assert_eq!(package.root, old_root);
                assert_eq!(package.descriptor.manifest.version.as_deref(), Some("1"));
                assert_eq!(
                    std::fs::read(package.root.join("bin/sibling.txt")).unwrap(),
                    b"retained"
                );
            } else {
                assert!(matches!(
                    resolved.bindings[&binding].state,
                    PluginBindingState::Unavailable
                ));
                assert!(resolved.enabled().next().is_none());
            }
        }
        assert_eq!(second_endpoint.plugin_io.transferred_bytes.load(Relaxed), 0);
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p3_nonversioned_reconnect_and_refresh_reload_once() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 2).await;
        let agents = configure(&fixture, true);
        let source = package(&agents, None, "initial");
        let first_endpoint = fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[0].id)
            .await
            .unwrap();
        let capture = |endpoint: &LocalExecutionEndpoint| {
            let catalogs = fixture.manager.configuration.capture_plugins(
                None,
                None,
                Some(&endpoint.pair_revision().to_string()),
            );
            let row = catalogs.user.installations.into_values().next().unwrap();
            (row.reference.unwrap(), row.cache_key.unwrap())
        };
        let copy = |endpoint, (reference, key), live: bool| {
            retain_request(endpoint, reference, key, live.then(|| source.clone()))
        };
        let first = copy(first_endpoint.clone(), capture(&first_endpoint), true)
            .await
            .unwrap()
            .unwrap();
        package(&agents, None, "new Client");
        let warm = copy(first_endpoint.clone(), capture(&first_endpoint), false)
            .await
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&first, &warm));
        fixture
            .manager
            .settle_fixture_local_machine()
            .await
            .unwrap();
        let second_endpoint = fixture
            .manager
            .bind_existing_session_workspace(&fixture.sessions[1].id)
            .await
            .unwrap();
        let second = copy(second_endpoint.clone(), capture(&second_endpoint), true)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(second.root, first.root);
        assert_eq!(
            std::fs::read(second.root.join("bin/sibling.txt")).unwrap(),
            b"new Client"
        );
        package(&agents, None, "forced refresh");
        force_local_plugin_refresh(&agents, &capture(&second_endpoint).0, None).unwrap();
        let forced = copy(second_endpoint.clone(), capture(&second_endpoint), true)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(forced.root, second.root);
        assert_eq!(
            std::fs::read(forced.root.join("bin/sibling.txt")).unwrap(),
            b"forced refresh"
        );
        let repeated = copy(second_endpoint.clone(), capture(&second_endpoint), false)
            .await
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&forced, &repeated));
        assert_eq!(second_endpoint.plugin_io.asset_opens.load(Relaxed), 8);
        fixture.close().await;
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plug641_p3_uncertain_disconnect_never_replays_call() {
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        package(&configure(&fixture, true), Some("1"), "dispatched");
        let mut client = fixture.start_execution(0).await;
        fixture.load(0).await.unwrap().unwrap();
        let snapshot_invocation = Box::pin(prepare_plugin(&fixture)).await;
        let snapshot = snapshot_invocation.snapshot.clone();
        let data = data_path(&fixture, retained(&snapshot));
        let result = Box::pin(invoke(
            &fixture,
            &snapshot,
            serde_json::json!({"disconnect": true}),
        ))
        .await;
        assert!(
            matches!(
                result.status,
                rustx_transcript::tools::types::ToolExecutionStatus::OutcomeUnknown { .. }
            ),
            "{result:?}"
        );
        assert_eq!(
            std::fs::read_to_string(data.join("calls")).unwrap(),
            "dispatched\n"
        );
        let _ = Box::pin(invoke(&fixture, &snapshot, serde_json::json!({}))).await;
        assert_eq!(
            std::fs::read_to_string(data.join("calls")).unwrap(),
            "dispatched\ndispatched\n"
        );
        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn managed_python_plugin_invokes_retained_package_on_execution_client() {
    let Some(uv) = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("uv"))
        .find(|path| path.is_file())
    else {
        assert!(std::env::var_os("RUSTX_REQUIRE_PROVIDER_EMULATOR").is_none());
        eprintln!("Skipping Managed Python plugin test because uv is unavailable");
        return;
    };
    Box::pin(bounded(async {
        let fixture = Fixture::with_session_count(None, 1).await;
        let source = configure(&fixture, true).join("plugins/fixture");
        let package = source.join("tools/tools");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            source.join("plugin.json"),
            serde_json::json!({
                "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
                "name": "fixture",
                "extensions": {"rustx": {"python": ["tools"]}}
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(package.join("requirements.txt"), "").unwrap();
        std::fs::write(package.join("value.txt"), "retained-value").unwrap();
        std::fs::write(
            package.join("server.py"),
            r#"from fastmcp import FastMCP
from pathlib import Path
mcp = FastMCP("fixture")

@mcp.tool
def echo() -> str:
    """Read the retained value."""
    return Path(__file__).with_name("value.txt").read_text()
"#,
        )
        .unwrap();

        let workspace = &fixture.workspaces[0];
        let launcher = workspace.join("launcher");
        symlink(uv, workspace.join("uv")).unwrap();
        symlink(
            std::env::current_exe()
                .unwrap()
                .with_file_name("rustx-execution-client"),
            workspace.join("client"),
        )
        .unwrap();
        std::fs::write(
            &launcher,
            r#"#!/bin/sh
bin=${0%/*}
export PATH="$bin:/usr/local/bin:/usr/bin:/bin"
exec "$bin/client" "$@"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut client = fixture.start_execution_via(0, Some(&launcher)).await;
        fixture.load(0).await.unwrap().unwrap();
        let snapshot_invocation = Box::pin(prepare_plugin(&fixture)).await;
        let snapshot = snapshot_invocation.snapshot.clone();
        assert_ne!(retained(&snapshot).root, source);
        std::fs::write(package.join("value.txt"), "changed").unwrap();
        let result = Box::pin(invoke(&fixture, &snapshot, serde_json::json!({}))).await;
        assert_eq!(
            result.status,
            rustx_transcript::tools::types::ToolExecutionStatus::Success,
            "{result:?}"
        );
        assert!(
            result
                .model_facing_projection()
                .as_text()
                .contains("retained-value"),
            "{result:?}"
        );
        fixture.close().await;
        assert!(client.wait().await.unwrap().success());
    }))
    .await;
}

use super::{ApplyUnit, Fixture, UnitApplication, applied, bounded};
use crate::local_runtime::configuration::settings::SourceTarget;
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use crate::plugins::{
    PluginBindingKey, PluginCacheKey, PluginRef, PluginRelease, force_local_plugin_refresh,
};
use crate::runtime::{CancellationSignal, RuntimeResourceSnapshot};
use rustx_execution_protocol::skills::PLUGIN_DATA;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const SCRIPT: &str = r#"#!/usr/bin/env python3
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
        reply['result'] = {'content': [{'type': 'text', 'text': payload}]}
    else:
        reply['error'] = {'code': -32601, 'message': 'unknown method'}
    print(json.dumps(reply), flush=True)
"#;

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
    for (path, section) in [
        (
            owner_config,
            "\n[plugin_packages.fixture]\nenabled = true\n",
        ),
        (
            &workspace_config,
            "\n[agent.tools.sources]\n\"plugin:fixture:tools\" = \"all\"\n",
        ),
    ] {
        let mut config = std::fs::read_to_string(path).unwrap();
        config.push_str(section);
        std::fs::write(path, config).unwrap();
    }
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

fn resources(fixture: &Fixture) -> Arc<RuntimeResourceSnapshot> {
    fixture
        .manager
        .configuration_runtime(&fixture.sessions[0].id)
        .unwrap()
        .runtime_resources()
}

fn retained(
    resources: &RuntimeResourceSnapshot,
) -> &Arc<crate::local_runtime::session_runtime_manager::RetainedPlugin> {
    resources.capability().mcp_servers()
        [&crate::tools::mcp::plugin_registration("fixture", "tools")]
        .plugin
        .as_ref()
        .unwrap()
        ._retained
        .as_ref()
        .unwrap()
}

fn assert_executed(resources: &RuntimeResourceSnapshot, expected: &str) {
    let tool = resources
        .capability()
        .tool_registry()
        .definitions()
        .into_iter()
        .find(|tool| tool.name == "mcp__fixture__tools__echo");
    assert_eq!(
        tool.as_ref().map(|tool| tool.description.as_str()),
        Some(expected)
    );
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
) -> tokio::task::JoinHandle<
    std::io::Result<Arc<crate::local_runtime::session_runtime_manager::RetainedPlugin>>,
> {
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
        let old = resources(&fixture);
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
        let warm = resources(&fixture);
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
        let snapshot = resources(&fixture);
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
        let first = resources(&fixture);
        assert_executed(&first, "first");
        let first_copy = retained(&first);
        let data = endpoint(&fixture)
            .client_user_root()
            .unwrap()
            .join(PLUGIN_DATA)
            .join(&first_copy.reference.authority);
        std::fs::write(data.join("state"), b"persistent").unwrap();

        package(&agents, Some("2"), "second");
        reconcile(&fixture, &SourceTarget::User).await;
        let second = resources(&fixture);
        assert_ne!(second.revision(), first.revision());
        assert_ne!(
            second.capability().revision(),
            first.capability().revision()
        );
        assert_ne!(retained(&second).root, first_copy.root);
        assert_executed(&second, "second");

        package(&agents, Some("2"), "forced");
        force_local_plugin_refresh(
            &agents,
            PluginBindingKey::try_from("fixture".to_owned()).unwrap(),
        )
        .unwrap();
        reconcile(&fixture, &SourceTarget::User).await;
        let forced = resources(&fixture);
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

        let missing = PluginRef {
            release: PluginRelease::Version("not-retained".into()),
            ..reference
        };
        let missing_key = PluginCacheKey::for_binding(&missing, "");
        assert_eq!(
            retain_request(endpoint, missing, missing_key, None)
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

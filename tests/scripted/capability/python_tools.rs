//! Managed Python tool packages at the capability coordinator (Issue #174):
//! deterministic preparation-accounting contracts driven through the real
//! `CapabilityCoordinator` with a recorded process backend.
//!
//! The coordinator's Python store is installed with a scripted
//! `SupervisedProcessRunner` (the `install_python_store` test seam): runtime
//! probes and uv lock/sync commands are recorded, never executed. The
//! scripted `uv sync` writes a deliberately *non-executable* stub
//! interpreter, so the generic MCP connect of the synthesized binding fails
//! immediately at exec without any real process ever running — the
//! invariants under test are preparation accounting, state reuse, and
//! failure isolation. The real-wire contracts (one server per folder,
//! process reuse, framing, startup diagnosis) are owned by the
//! `tests/tools/mcp_managed.rs` boundary suite with real `FastMCP` children.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use rustx::capabilities::{
    CapabilityCoordinator, CapabilityCoordinatorConfig, CapabilitySourceState, ToolSourceId,
};
use rustx::runtime::identity::ConversationId;
use rustx::tools::environment::ToolEnvironment;
use rustx::tools::executor::ToolRegistry;
use rustx::tools::python::python_server_id;
use rustx::tools::workspace::Workspace;

use super::super::common;

/// The scripted process backend: runtime probes answer fixed versions, `uv
/// lock` succeeds unless a failure is injected, and `uv sync` writes a
/// non-executable stub into the staging venv so the later MCP connect fails
/// fast (EACCES) with no real process. Every command is recorded.
#[derive(Debug, Default)]
struct RecordedRunner {
    commands: Mutex<Vec<String>>,
    fail_lock: AtomicBool,
}

impl RecordedRunner {
    fn lock_command_count(&self) -> usize {
        self.commands
            .lock()
            .expect("commands")
            .iter()
            .filter(|command| command.contains(" lock "))
            .count()
    }

    fn fail_builds(&self) {
        self.fail_lock.store(true, Ordering::Release);
    }

    fn stop_failing_builds(&self) {
        self.fail_lock.store(false, Ordering::Release);
    }
}

impl rustx_process_supervisor::process_runner::SupervisedProcessRunner for RecordedRunner {
    fn run(
        &self,
        spec: rustx_process_supervisor::process_runner::SupervisedCommandSpec,
        _control: Option<rustx_process_supervisor::process_runner::RunnerTestControl>,
    ) -> BoxFuture<
        '_,
        Result<rustx_process_supervisor::process_runner::CapturedProcessResult, String>,
    > {
        self.commands
            .lock()
            .expect("commands")
            .push(spec.command.clone());
        if spec.command.contains(" sync ") {
            // The stub is deliberately non-executable: the candidate's
            // generic MCP connect fails at exec, so no real stdio boundary
            // is ever crossed in this deterministic suite.
            let program = spec.cwd.join("venv").join(if cfg!(windows) {
                "Scripts/python.exe"
            } else {
                "bin/python"
            });
            std::fs::create_dir_all(program.parent().expect("venv bin")).expect("venv bin");
            std::fs::write(program, b"scripted stub interpreter\n").expect("stub interpreter");
        }
        let result = if spec.command.contains(" lock ") && self.fail_lock.load(Ordering::Acquire) {
            rustx_process_supervisor::process_runner::CapturedProcessResult {
                physical_settlement_proven: true,
                exit_code: Some(1),
                intent: rustx_process_supervisor::process_runner::ProcessOutcomeIntent::Completed,
                stdout: Vec::new(),
                stderr: b"injected build failure\n".to_vec(),
            }
        } else {
            let stdout = if spec.command.contains("python3") {
                b"Python 3.12.13\n".to_vec()
            } else if spec.command.contains("--version") {
                b"uv 0.11.12\n".to_vec()
            } else {
                Vec::new()
            };
            rustx_process_supervisor::process_runner::CapturedProcessResult {
                physical_settlement_proven: true,
                exit_code: Some(0),
                intent: rustx_process_supervisor::process_runner::ProcessOutcomeIntent::Completed,
                stdout,
                stderr: Vec::new(),
            }
        };
        Box::pin(async move { Ok(result) })
    }
}

/// One coordinator fixture: a workspace with managed packages, the real
/// coordinator, and its Python store installed with the recorded backend.
struct Fixture {
    workspace_root: PathBuf,
    coordinator: CapabilityCoordinator,
    runner: Arc<RecordedRunner>,
    /// The canonical managed-package store root
    /// (`<environment store>/python-tools`).
    store_root: PathBuf,
    /// The storage-root owner, declared LAST: fields drop in declaration
    /// order, so the coordinator drops before the directory goes away.
    _dir: tempfile::TempDir,
}

const SERVER_V1: &str = "from fastmcp import FastMCP\nmcp = FastMCP('demo')\n";
const SERVER_V2: &str = "from fastmcp import FastMCP\nmcp = FastMCP('demo-v2')\n";

#[tokio::test]
async fn unreferenced_discovered_python_packages_perform_zero_preparation() {
    let fixture = fixture_with_selection(
        &[("demo", "must never import")],
        std::collections::BTreeMap::default(),
        &[],
    );
    let candidate = fixture.coordinator.prepare_candidate().await.unwrap();
    fixture.coordinator.commit(candidate).unwrap();
    assert!(fixture.runner.commands.lock().unwrap().is_empty());
    assert_eq!(
        state_dirs(&fixture.store_root),
        [] as [std::path::PathBuf; 0]
    );
    assert_eq!(
        fixture
            .coordinator
            .availability()
            .get(&ToolSourceId::ManagedPython("demo".into())),
        Some(&CapabilitySourceState::Unprepared)
    );
}

#[tokio::test]
async fn admitted_demand_prepares_only_the_referenced_package_once() {
    let fixture = fixture_with_selection(
        &[("a", SERVER_V1), ("b", "must never parse")],
        std::collections::BTreeMap::default(),
        &["a", "a"],
    );
    let b = fixture.workspace_root.join(".agents/tools/b/server.py");
    std::fs::remove_file(&b).unwrap();
    nix::unistd::mkfifo(&b, nix::sys::stat::Mode::S_IRUSR).unwrap();
    let candidate = fixture.coordinator.prepare_candidate().await.unwrap();
    fixture.coordinator.commit(candidate).unwrap();
    assert_eq!(fixture.runner.lock_command_count(), 1);
    assert_eq!(state_dirs(&fixture.store_root).len(), 1);
    assert_eq!(
        fixture
            .coordinator
            .availability()
            .get(&ToolSourceId::ManagedPython("b".into())),
        Some(&CapabilitySourceState::Unprepared)
    );
}

#[tokio::test]
async fn demanded_but_undefined_python_source_does_not_prepare_other_packages() {
    let fixture = fixture_with_selection(
        &[("other", "must never parse")],
        std::collections::BTreeMap::default(),
        &["missing"],
    );
    let candidate = fixture.coordinator.prepare_candidate().await.unwrap();
    fixture.coordinator.commit(candidate).unwrap();
    assert!(fixture.runner.commands.lock().unwrap().is_empty());
    assert!(
        !fixture
            .coordinator
            .availability()
            .contains_key(&ToolSourceId::ManagedPython("missing".into()))
    );
}

fn fixture() -> Fixture {
    fixture_with_servers(std::collections::BTreeMap::default())
}

fn fixture_with_servers(mcp_servers: rustx::tools::mcp::McpServerBindings) -> Fixture {
    fixture_with_packages(&[("demo", SERVER_V1)], mcp_servers)
}

/// One coordinator fixture over the given package folders
/// (`(folder_name, server.py contents)`, `requirements.txt` = `# none`)
/// and configured MCP servers, with the Python store installed on the
/// recorded process backend.
fn fixture_with_packages(
    packages: &[(&str, &str)],
    mcp_servers: rustx::tools::mcp::McpServerBindings,
) -> Fixture {
    fixture_with_selection(
        packages,
        mcp_servers,
        &packages.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
    )
}

fn fixture_with_selection(
    packages: &[(&str, &str)],
    mcp_servers: rustx::tools::mcp::McpServerBindings,
    selected: &[&str],
) -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace_root = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    for (name, server) in packages {
        let package_root = workspace_root.join(".agents/tools").join(name);
        std::fs::create_dir_all(&package_root).expect("package folder");
        std::fs::write(package_root.join("server.py"), server).expect("server source");
        std::fs::write(package_root.join("requirements.txt"), "# none\n").expect("requirements");
    }
    let coordinator = CapabilityCoordinator::new(CapabilityCoordinatorConfig {
        source_demand: common::source_demand(
            &workspace_root,
            selected
                .iter()
                .map(|name| format!("python:{name}"))
                .chain(mcp_servers.keys().map(ToString::to_string)),
        ),
        conversation_id: ConversationId::new("conv_55cd2a0a-89f8-7b8f-8367-c51bc097c9a6"),
        workspace: Workspace::new(&workspace_root).expect("workspace"),
        base_tool_registry: Arc::new(ToolRegistry::new()),
        extension_tools: rustx::extensions::ExtensionToolPlane::none(),
        agent_activation: rustx::capabilities::AgentActivation::default(),
        skill_discovery: rustx::skills::SkillDiscoveryConfig::workspace_root(
            workspace_root.join(".agents/skills"),
        ),
        mcp_servers,
        base_environment: ToolEnvironment::new(),
        environment_store_root: dir.path().join("skill-env"),
    })
    .expect("coordinator");
    // The coordinator canonicalizes the environment store root while
    // establishing it; the managed-package store must be installed at that
    // exact location so on-disk assertions observe its writes.
    let store_root = std::fs::canonicalize(dir.path().join("skill-env"))
        .expect("environment store root")
        .join("python-tools");
    let runner = Arc::new(RecordedRunner::default());
    let store = crate::tools::python::PythonToolStore::with_binaries_and_runner(
        store_root.clone(),
        PathBuf::from("/fake/uv"),
        PathBuf::from("/fake/python3"),
        runner.clone(),
    )
    .expect("python store");
    coordinator.install_python_store(store);
    Fixture {
        workspace_root,
        coordinator,
        runner,
        store_root,
        _dir: dir,
    }
}

/// The fingerprint-keyed published state directories of the store.
fn state_dirs(store_root: &Path) -> Vec<PathBuf> {
    let mut dirs = std::fs::read_dir(store_root.join("packages"))
        .expect("packages directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("sha256:"))
        })
        .collect::<Vec<_>>();
    dirs.sort();
    dirs
}

fn demo_source() -> ToolSourceId {
    ToolSourceId::ManagedPython("demo".into())
}

/// The package compiled into the generic MCP source plane and failed its
/// (scripted, non-executable) connect: the source is observably unavailable.
fn assert_demo_connect_failed(candidate: &rustx::capabilities::PreparedCapabilityCandidate) {
    let Some(CapabilitySourceState::Unavailable { reason }) =
        candidate.availability().get(&demo_source())
    else {
        panic!(
            "the package's synthesized MCP source is evaluated: {:?}",
            candidate.availability()
        );
    };
    assert!(
        reason.contains("MCP discovery failed"),
        "the connect failure is the scripted stub's exec failure: {reason}"
    );
}

/// Immutable resource capture: the already-published candidate never rereads files itself.
fn reread_demo(fixture: &Fixture) -> rustx::capabilities::CapabilityResourceInputs {
    rustx::capabilities::CapabilityResourceInputs {
        source_demand: common::source_demand(&fixture.workspace_root, ["python:demo"]),
        base_tool_registry: Arc::new(ToolRegistry::new()),
        agent_activation: crate::capabilities::AgentActivation::default(),
        skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
        mcp_servers: std::collections::BTreeMap::default(),
        base_environment: ToolEnvironment::new(),
    }
}

/// An unchanged package is prepared exactly once across repeated
/// activations: the second preparation reuses the validated published state
/// (no second uv build), the coordinator keeps one stable store identity,
/// and the identical rediscovery is a commit no-op.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unchanged_package_is_prepared_once_across_activations() {
    let fixture = fixture();

    let candidate = fixture
        .coordinator
        .prepare_candidate()
        .await
        .expect("first prepare");
    assert_demo_connect_failed(&candidate);
    assert_eq!(fixture.runner.lock_command_count(), 1, "one physical build");
    let states = state_dirs(&fixture.store_root);
    assert_eq!(states.len(), 1, "one published state");
    let store_identity = fixture
        .coordinator
        .python_store_identity_token()
        .expect("the store is initialized");
    let first = fixture.coordinator.commit(candidate).expect("first commit");
    let first_revision = first.revision();

    // Reload/activation with unchanged package bytes: the validated state is
    // reused verbatim, no uv lock runs again, and the commit is a no-op.
    let candidate = fixture
        .coordinator
        .prepare_candidate()
        .await
        .expect("second prepare");
    assert_demo_connect_failed(&candidate);
    assert_eq!(
        fixture.runner.lock_command_count(),
        1,
        "an unchanged fingerprint reuses the prepared state"
    );
    assert_eq!(state_dirs(&fixture.store_root), states);
    assert_eq!(
        fixture.coordinator.python_store_identity_token(),
        Some(store_identity),
        "the coordinator retains the one stable store identity"
    );
    let second = fixture
        .coordinator
        .commit(candidate)
        .expect("second commit");
    assert_eq!(
        second.revision(),
        first_revision,
        "an identical rediscovery never fabricates a revision"
    );
}

/// A source edit is a new preparation identity: the next activation builds a
/// new fingerprint-keyed state, and the previously published state is left
/// byte-identical — filesystem edits never mutate prepared state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_edit_prepares_anew_and_preserves_the_prior_state() {
    let fixture = fixture();

    let candidate = fixture
        .coordinator
        .prepare_candidate()
        .await
        .expect("first prepare");
    fixture.coordinator.commit(candidate).expect("first commit");
    let states = state_dirs(&fixture.store_root);
    let [state_v1] = states.as_slice() else {
        panic!("exactly one published state: {states:?}");
    };
    let frozen_server = std::fs::read(state_v1.join("source/server.py")).expect("frozen source");
    let frozen_manifest = std::fs::read(state_v1.join("manifest.json")).expect("frozen manifest");
    assert_eq!(frozen_server, SERVER_V1.as_bytes());

    std::fs::write(
        fixture.workspace_root.join(".agents/tools/demo/server.py"),
        SERVER_V2,
    )
    .expect("edit the live source");
    let candidate = fixture
        .coordinator
        .prepare_candidate_with_inputs(reread_demo(&fixture))
        .await
        .expect("second prepare");
    assert_demo_connect_failed(&candidate);
    assert_eq!(
        fixture.runner.lock_command_count(),
        2,
        "a changed fingerprint prepares anew"
    );
    let states = state_dirs(&fixture.store_root);
    assert_eq!(states.len(), 2, "the new state is a new directory");
    assert!(
        states.contains(state_v1),
        "the prior state is retained (no GC)"
    );
    assert_eq!(
        std::fs::read(state_v1.join("source/server.py")).expect("frozen source"),
        frozen_server,
        "the prior frozen source is byte-identical after the edit"
    );
    assert_eq!(
        std::fs::read(state_v1.join("manifest.json")).expect("frozen manifest"),
        frozen_manifest,
        "the prior manifest is byte-identical after the edit"
    );
}

/// A failed build never replaces previously valid prepared state: the
/// failure lands on the package's own source availability, the staging
/// scratch is removed, the prior state directory is untouched, and reverting
/// the source reuses the prior state without another build.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_build_preserves_the_prior_published_state() {
    let fixture = fixture();

    let candidate = fixture
        .coordinator
        .prepare_candidate()
        .await
        .expect("first prepare");
    fixture.coordinator.commit(candidate).expect("first commit");
    let states = state_dirs(&fixture.store_root);
    let [state_v1] = states.as_slice() else {
        panic!("exactly one published state: {states:?}");
    };
    let frozen_manifest = std::fs::read(state_v1.join("manifest.json")).expect("frozen manifest");

    // The next build of the edited package fails before publication.
    fixture.runner.fail_builds();
    std::fs::write(
        fixture.workspace_root.join(".agents/tools/demo/server.py"),
        SERVER_V2,
    )
    .expect("edit the live source");
    let candidate = fixture
        .coordinator
        .prepare_candidate_with_inputs(reread_demo(&fixture))
        .await
        .expect("a package failure never fails the candidate");
    let Some(CapabilitySourceState::Unavailable { reason }) =
        candidate.availability().get(&demo_source())
    else {
        panic!(
            "the failed build lands on the package's own source: {:?}",
            candidate.availability()
        );
    };
    assert!(
        reason.contains("injected build failure"),
        "the availability carries the build diagnostic: {reason}"
    );
    assert_eq!(
        state_dirs(&fixture.store_root),
        vec![state_v1.clone()],
        "no new state is published by a failed build"
    );
    assert!(
        !std::fs::read_dir(fixture.store_root.join("packages"))
            .expect("packages directory")
            .any(|entry| entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .starts_with(".build-")),
        "the failed staging scratch is removed"
    );
    assert_eq!(
        std::fs::read(state_v1.join("manifest.json")).expect("frozen manifest"),
        frozen_manifest,
        "the prior state is never mutated by a failed rebuild"
    );

    // Reverting the source reuses the still-valid prior state: no third
    // build, and the package's source recovers to the (scripted) connect
    // failure rather than the build failure.
    fixture.runner.stop_failing_builds();
    std::fs::write(
        fixture.workspace_root.join(".agents/tools/demo/server.py"),
        SERVER_V1,
    )
    .expect("restore the original source");
    let candidate = fixture
        .coordinator
        .prepare_candidate()
        .await
        .expect("third prepare");
    assert_eq!(
        fixture.runner.lock_command_count(),
        2,
        "the reverted fingerprint reuses the prior state without rebuilding"
    );
    let Some(CapabilitySourceState::Unavailable { reason }) =
        candidate.availability().get(&demo_source())
    else {
        panic!("the source is evaluated: {:?}", candidate.availability());
    };
    assert!(
        !reason.contains("injected build failure"),
        "the recovered preparation no longer carries the build failure: {reason}"
    );
}

/// The `python:` namespace is structurally reserved for managed packages:
/// a configured `mcpServers` entry may never claim it (rejected at
/// configuration validation), so one `McpServerId` can never have two
/// owners. The coordinator guard is a defensive internal invariant: a
/// configured `python:<folder>` identity colliding with a discovered
/// package is a candidate preparation failure — not an availability state,
/// not a precedence rule, not a second supported semantic path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_configured_python_identity_collision_is_an_internal_invariant_violation() {
    let server_id = python_server_id("demo");
    let fixture = fixture_with_servers(std::collections::BTreeMap::from([(
        server_id,
        rustx::tools::mcp::McpServerBinding {
            credentials: rustx::credentials::SourceCredentials::default(),
            transport: rustx::tools::mcp::McpTransportConfig::Stdio {
                program: "/nonexistent/rustx-issue174-configured-server".to_owned(),
                args: Vec::new(),
                cwd: None,
                environment: std::collections::BTreeMap::new(),
            },
            policy: rustx::tools::types::ToolInvocationPolicy::default(),
            permissions: None,
            tool_permissions: std::collections::BTreeMap::new(),
            plugin: None,
        },
    )]));

    let error = fixture
        .coordinator
        .prepare_candidate()
        .await
        .expect_err("the impossible collision is a hard candidate failure");
    assert!(
        format!("{error}").contains("internal invariant")
            && format!("{error}").contains("python:demo"),
        "the invariant violation names the colliding identity: {error}"
    );
}

/// Blocker 1 environment identity through the real coordinator: two distinct
/// folders with **byte-identical** package contents prepare two distinct
/// fingerprint-keyed state directories. The package/folder identity is an
/// environment identity input, so identical bytes never collapse two
/// folders into one prepared environment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn byte_identical_folders_never_share_a_prepared_environment() {
    let fixture = fixture_with_packages(
        &[("alpha", SERVER_V1), ("beta", SERVER_V1)],
        std::collections::BTreeMap::new(),
    );

    let candidate = fixture
        .coordinator
        .prepare_candidate()
        .await
        .expect("prepare");
    for name in ["alpha", "beta"] {
        let source = ToolSourceId::ManagedPython(name.into());
        let Some(CapabilitySourceState::Unavailable { reason }) =
            candidate.availability().get(&source)
        else {
            panic!(
                "the {name} source is evaluated: {:?}",
                candidate.availability()
            );
        };
        assert!(
            reason.contains("MCP discovery failed"),
            "{name} fails its scripted connect: {reason}"
        );
    }
    let states = state_dirs(&fixture.store_root);
    assert_eq!(
        states.len(),
        2,
        "byte-identical folders never share one prepared environment: {states:?}"
    );
    // Each state carries its own package identity in its frozen manifest.
    // The states are keyed by fingerprint, so their directory order is a
    // hash order, not the package order: assert the *set* of identities, the
    // property the invariant is actually about.
    let mut manifests = states
        .iter()
        .map(|state| {
            let manifest: serde_json::Value = serde_json::from_slice(
                &std::fs::read(state.join("manifest.json")).expect("manifest"),
            )
            .expect("manifest parses");
            manifest["package"]
                .as_str()
                .expect("package name")
                .to_owned()
        })
        .collect::<Vec<_>>();
    manifests.sort();
    assert_eq!(manifests, ["alpha", "beta"]);
}

/// A `requirements.txt` edit is a new environment identity: the same folder
/// with the same `server.py` but a different dependency manifest prepares a
/// new fingerprint-keyed state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_requirements_edit_prepares_a_new_environment() {
    let fixture = fixture();
    let candidate = fixture
        .coordinator
        .prepare_candidate()
        .await
        .expect("first prepare");
    fixture.coordinator.commit(candidate).expect("first commit");
    let states = state_dirs(&fixture.store_root);
    let [state_v1] = states.as_slice() else {
        panic!("exactly one published state: {states:?}");
    };

    std::fs::write(
        fixture
            .workspace_root
            .join(".agents/tools/demo/requirements.txt"),
        "six==1.16.0\n",
    )
    .expect("edit requirements");
    fixture
        .coordinator
        .prepare_candidate_with_inputs(reread_demo(&fixture))
        .await
        .expect("second prepare");
    assert_eq!(
        fixture.runner.lock_command_count(),
        2,
        "a changed dependency manifest prepares anew"
    );
    let states = state_dirs(&fixture.store_root);
    assert_eq!(states.len(), 2, "a requirements edit is a new state");
    assert!(
        states.contains(state_v1),
        "the prior state is retained (no GC)"
    );
}

#[tokio::test]
async fn child_source_admission_begins_python_preparation_using_the_frozen_package_capture() {
    let fixture = fixture_with_selection(
        &[
            ("child-only", SERVER_V1),
            ("unselected", "must never import"),
        ],
        std::collections::BTreeMap::new(),
        &[],
    );
    let captured = crate::local_runtime::managed_python_resources::discover(
        Some(&fixture.workspace_root),
        &fixture.workspace_root.join("absent-user-root"),
    )
    .unwrap();
    let candidate = fixture.coordinator.prepare_candidate().await.unwrap();
    let published = fixture.coordinator.commit(candidate).unwrap();
    let resources = crate::runtime::resources::RuntimeResourceSnapshot::new(
        crate::runtime::identity::RuntimeResourceRevision::new(1),
        Vec::new(),
        None,
        crate::context::assembly::ContextAssembly::new(),
        published.clone(),
    )
    .with_managed_python_catalog(captured);
    assert!(fixture.runner.commands.lock().unwrap().is_empty());
    // A later edit cannot replace the generation's captured child package.
    std::fs::write(
        fixture
            .workspace_root
            .join(".agents/tools/child-only/server.py"),
        "invalid current source",
    )
    .unwrap();
    let cancellation = crate::runtime::cancellation::CancellationSignal::new();
    let admitted = fixture
        .coordinator
        .prepare_admitted_sources(
            &resources,
            [ToolSourceId::ManagedPython("child-only".into())]
                .into_iter()
                .collect(),
            &cancellation,
        )
        .await
        .unwrap();
    assert_eq!(fixture.runner.lock_command_count(), 1);
    assert_eq!(state_dirs(&fixture.store_root).len(), 1);
    // The recorded backend deliberately refuses MCP execution after preparation.
    // Its failure stays off-side and never changes the Root published capability.
    assert!(matches!(
        admitted
            .availability()
            .get(&ToolSourceId::ManagedPython("child-only".into())),
        Some(CapabilitySourceState::Unavailable { .. })
    ));
    assert!(Arc::ptr_eq(
        &published,
        &fixture.coordinator.current_snapshot()
    ));
    admitted.retire_uncommitted().await;
}

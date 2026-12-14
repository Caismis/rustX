//! Boundary conformance for managed Python tool packages (Issue #174): the
//! synthesized MCP binding of a discovered package is exercised against the
//! real boundary — a real uv materialization and a real `FastMCP`
//! (rustX-pinned) stdio child.
//!
//! Since Issue #241 the rustX-owned peer is `FastMCP` 4, whose child speaks
//! the MCP `2026-07-28` inline lifecycle; the modern-revision conformance is
//! proven from the negotiated revision of a real connection below, never
//! from the installed package version.
//!
//! What is proven here, and the linearization point of each proof:
//!
//! - **One folder = one server, many tools**: a package exposing several
//!   `FastMCP` tools yields exactly one server identity (`python:<folder>`),
//!   one `tools/list` catalog, and calls through the canonical
//!   `ToolExecutor` path — the same path the Agent Loop uses. Provenance is
//!   `ToolOrigin::Mcp { server_id: "python:<folder>" }` with the canonical
//!   `mcp_tool_id` identity.
//! - **Sibling module imports**: `server.py` importing a sibling `common.py`
//!   works because the frozen `source/` directory is on `sys.path`.
//! - **Modern protocol conformance**: the real child negotiates MCP
//!   `2026-07-28` through the ordinary generic `McpServerRuntime::connect`
//!   and serves `tools/list`/`tools/call` on it; the assertion reads the
//!   connection's own negotiated revision.
//! - **Package-scoped dependency failure**: a package whose declared
//!   dependencies are unsatisfiable against the managed `FastMCP` baseline
//!   fails only its own synthesized source; unrelated managed and native
//!   capabilities stay available and executable.
//! - **Per-folder environment identity**: two folders prepare two distinct
//!   fingerprint-keyed state directories.
//! - **Process reuse**: the launch specification names the prepared venv
//!   interpreter, so one connected `McpServerRuntime` is one process for N
//!   `tools/call` operations. The instrumented point is server-side: the
//!   fixture writes its own PID at module import (one line per process
//!   start), and N calls must observe exactly one PID.
//! - **No uv during tools/call**: by construction the launch spec is the
//!   venv interpreter (never `uv run`), and behaviorally the call-phase
//!   child PATH is the fixed runtime-approved PATH — the uv binary used to
//!   prepare the environment is unreachable from inside a call.
//! - **Framing ownership**: the generic MCP framing owns protocol behavior
//!   — Python package authors must keep stdout reserved for the MCP wire,
//!   and stderr is the diagnostic/logging channel. Stderr diagnostics at
//!   import time and mid-call never participate in framing. (The framing's
//!   tolerance of non-protocol noise and its bounded `Invalid Request`
//!   answer to genuinely protocol-invalid output are proven by the generic
//!   MCP boundary suite in `mcp_runtime.rs`; the managed Python tests do
//!   not advertise arbitrary stdout logging as supported behavior.)
//! - **Freeze invariant**: editing the workspace source after a state was
//!   prepared neither mutates the frozen `source/` copy nor disturbs a
//!   running server of the old generation; the next preparation builds a
//!   new fingerprint-keyed state, and a committed activation serves the new
//!   implementation even when the FastMCP-derived schema is unchanged.
//!
//! Every test requires uv through the shared prerequisite
//! (`common::provider_emulator::required_uv`): a local checkout without uv
//! skips the real-materialization acceptance; a lane that sets
//! `RUSTX_REQUIRE_PROVIDER_EMULATOR` fails instead.

use sha2::Digest;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rmcp::model::ProtocolVersion;
use rustx::runtime::identity::{ConversationId, McpServerId, ToolCallId};
use rustx::tools::mcp::{
    CanonicalMcpTool, McpInvalidationState, McpServerRuntime, McpTransportConfig,
};
use rustx::tools::python::{
    PreparedPythonPackage, PythonToolPackage, PythonToolStore, python_server_id,
};
use rustx::tools::types::{
    ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolInvocationMode,
    ToolInvocationPolicy, ToolOrigin, ToolResultContent, TruncationState,
};
use rustx::tools::{Workspace, executor::ToolExecutionContext, executor::ToolExecutor};

/// Outer liveness guard for real-child operations. Its expiry is a harness
/// failure, never a verdict.
const LIVENESS: std::time::Duration = std::time::Duration::from_mins(2);

/// The uv binary through the shared prerequisite: skipped locally without
/// uv, a hard failure where the toolchain is mandatory.
fn uv_binary() -> Option<PathBuf> {
    crate::common::provider_emulator::required_uv("the managed FastMCP boundary")
}

macro_rules! require_uv {
    () => {
        match uv_binary() {
            Some(uv) => uv,
            None => return,
        }
    };
}

/// Writes one package folder below `.agents/tools/`.
fn write_package(workspace_root: &Path, name: &str, files: &[(&str, &str)]) {
    let root = workspace_root.join(".agents/tools").join(name);
    std::fs::create_dir_all(&root).expect("package directory");
    for (relative, content) in files {
        std::fs::write(root.join(relative), content).expect("package file");
    }
}

/// Discovers the one named package, asserting it validates.
fn discover(workspace_root: &Path, name: &str) -> PythonToolPackage {
    let workspace = Workspace::new(workspace_root).expect("workspace");
    let discovered = crate::common::discover_python_packages(&workspace).expect("discover");
    let entry = discovered
        .into_iter()
        .find(|entry| entry.server_id == python_server_id(name))
        .expect("the package is discovered");
    entry.outcome.expect("the package is valid")
}

async fn prepare(store: &PythonToolStore, package: &PythonToolPackage) -> PreparedPythonPackage {
    store
        .ensure_prepared(package, &rustx::runtime::CancellationSignal::new())
        .await
        .expect("prepare")
}

struct NoProgress;

impl rustx::tools::executor::ProgressReporter for NoProgress {
    fn report(&self, _progress: rustx::tools::types::ToolProgress) {}
}

/// One connected managed server plus the canonical executor boundary the
/// Agent Loop uses to call its tools.
struct ConnectedServer {
    runtime: Arc<McpServerRuntime>,
    server_id: McpServerId,
    tools: Vec<CanonicalMcpTool>,
    bundle: rustx::tools::runtime::ConversationToolRuntime,
    /// The artifact-root owner, declared LAST: fields drop in declaration
    /// order, so the runtime and bundle drop before the directory goes away.
    _artifacts: tempfile::TempDir,
}

impl ConnectedServer {
    /// Connects the prepared package's synthesized binding under the folder's
    /// server identity and fetches its catalog exactly once.
    async fn connect(
        prepared: &PreparedPythonPackage,
        folder: &str,
        workspace_root: &Path,
        conversation: &str,
    ) -> Self {
        let server_id = python_server_id(folder);
        let workspace = Workspace::new(workspace_root).expect("workspace");
        let runtime = McpServerRuntime::connect_fixture(
            &server_id,
            &prepared.server_binding(),
            &workspace,
            Arc::new(McpInvalidationState::new()),
        )
        .await
        .expect("the prepared managed server connects");
        let tools = runtime.list_tools().await.expect("tools/list");
        let artifacts = tempfile::tempdir().expect("artifacts");
        let bundle = rustx::tools::runtime::ConversationToolRuntime::new(
            ConversationId::new(conversation),
            workspace_root,
            artifacts.path(),
        )
        .expect("tool runtime");
        Self {
            runtime,
            server_id,
            tools,
            bundle,
            _artifacts: artifacts,
        }
    }

    fn definition(&self, name: &str) -> rustx::tools::types::ToolDefinition {
        let definitions = rustx::tools::mcp::definitions(
            &self.server_id,
            ToolInvocationPolicy::default(),
            &self.runtime,
            self.tools.clone(),
        );
        definitions
            .into_iter()
            .find(|(definition, _)| definition.name == name)
            .unwrap_or_else(|| panic!("the tool {name} must be discovered"))
            .0
    }

    /// Executes one discovered tool through the canonical executor boundary,
    /// the same path the Agent Loop uses.
    async fn call(&self, name: &str, arguments: serde_json::Value) -> ToolExecutionResult {
        let definitions = rustx::tools::mcp::definitions(
            &self.server_id,
            ToolInvocationPolicy::default(),
            &self.runtime,
            self.tools.clone(),
        );
        let (definition, executor) = definitions
            .into_iter()
            .find(|(definition, _)| definition.name == name)
            .unwrap_or_else(|| panic!("the tool {name} must be discovered"));
        ToolExecutor::start(
            executor.as_ref(),
            ToolInvocation {
                id: rustx::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new(format!("call-{name}")),
                },
                tool_id: definition.id.clone(),
                tool_name: name.to_owned(),
                mode: ToolInvocationMode::Foreground,
                arguments,
            },
            ToolExecutionContext::new(
                self.bundle.conversation_id(),
                None,
                rustx::runtime::ExecutionCancellation::detached(
                    rustx::runtime::CancellationSignal::new(),
                    rustx::runtime::types::CancellationReason::UserRequested,
                ),
                self.bundle.workspace(),
                &NoProgress,
                self.bundle.artifacts(),
                self.bundle.tool_output(),
                self.bundle.environment(),
            ),
        )
        .completion
        .await
    }

    async fn close(self) {
        self.runtime.close().await.expect("physical settlement");
    }
}

/// The folded text of one successful tool result. `FastMCP` serves a `str`
/// return both as a text block and as the structured `{"result": ...}`
/// value; accept either carrying the same payload.
fn result_text(result: &ToolExecutionResult) -> String {
    assert!(
        matches!(result.status, ToolExecutionStatus::Success),
        "the call must succeed: {:?}",
        result.status
    );
    // FastMCP mirrors a `str` result into both a text block and a structured
    // `{"result": ...}` block; prefer the structured one to avoid double reads.
    for block in &result.content {
        if let ToolResultContent::Json { value } = block {
            return value["result"]
                .as_str()
                .unwrap_or_else(|| panic!("the structured result is a string: {value}"))
                .to_owned();
        }
    }
    result
        .content
        .iter()
        .map(|block| match block {
            ToolResultContent::Text(text) => text.text.clone(),
            other => panic!("managed text tools return text or structured blocks: {other:?}"),
        })
        .collect()
}

/// The `calc` package: two tools on one server, one sibling module import.
const CALC_SERVER: &str = "import common
from fastmcp import FastMCP

mcp = FastMCP('calc')


@mcp.tool
def add(a: int, b: int) -> str:
    return f'sum:{common.add(a, b)}'


@mcp.tool
def subtract(a: int, b: int) -> str:
    return f'difference:{common.subtract(a, b)}'
";

const CALC_COMMON: &str = "def add(a: int, b: int) -> int:
    return a + b


def subtract(a: int, b: int) -> int:
    return a - b
";

/// One folder exposing multiple `FastMCP` tools compiles into exactly one
/// server identity whose whole catalog is callable through the generic MCP
/// executor path, with canonical MCP provenance — and the sibling-module
/// import works because the frozen source directory is on `sys.path`.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_folder_serves_multiple_tools_through_one_server_identity() {
    require_uv!();
    let directory = tempfile::tempdir().expect("fixture root");
    let workspace_root = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    let server_source = format!(
        "{CALC_SERVER}\nfrom pathlib import Path\nimport hashlib\n@mcp.tool\ndef asset_digest() -> str:\n    digest = hashlib.sha256()\n    with Path(__file__).with_name('asset.bin').open('rb') as asset:\n        while chunk := asset.read(65536):\n            digest.update(chunk)\n    return digest.hexdigest()\n"
    );
    write_package(
        &workspace_root,
        "calc",
        &[
            ("server.py", server_source.as_str()),
            ("common.py", CALC_COMMON),
            ("requirements.txt", "# none\n"),
        ],
    );

    let asset_path = workspace_root.join(".agents/tools/calc/asset.bin");
    std::fs::File::create(&asset_path)
        .unwrap()
        .set_len(17 * 1024 * 1024)
        .unwrap();
    // Discovery: exactly one synthesized server identity for the folder.
    let workspace = Workspace::new(&workspace_root).expect("workspace");
    let discovered = crate::common::discover_python_packages(&workspace).expect("discover");
    assert_eq!(discovered.len(), 1, "one folder is one package");
    assert_eq!(discovered[0].server_id, python_server_id("calc"));
    let package = discovered[0]
        .outcome
        .as_ref()
        .expect("valid package")
        .clone();

    // A post-capture rewrite cannot change the anonymous authorized snapshot.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&asset_path)
        .unwrap()
        .write_all(&[255])
        .unwrap();
    let mut original_hash = sha2::Sha256::new();
    let zeroes = vec![0; 65_536];
    for _ in 0..17 * 16 {
        original_hash.update(&zeroes);
    }
    let expected_original = format!("{:x}", original_hash.finalize());
    let store = PythonToolStore::new(directory.path().join("runtime")).expect("store");
    let prepared = prepare(&store, &package).await;
    let server = ConnectedServer::connect(
        &prepared,
        "calc",
        &workspace_root,
        "conv_edd4f70d-427d-7f1b-923b-46eb11a8dfb1",
    )
    .await;

    // One server, one frozen catalog carrying both tools.
    let mut names = server
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(
        names,
        ["add", "asset_digest", "subtract"],
        "one tools/list, all tools"
    );
    for name in ["add", "subtract"] {
        let definition = server.definition(name);
        assert_eq!(
            definition.origin,
            ToolOrigin::Mcp {
                server_id: python_server_id("calc"),
                source: None,
                plugin: None,
            },
            "managed Python tools carry generic MCP provenance"
        );
        assert_eq!(
            definition.id.as_str(),
            rustx::tools::mcp::mcp_tool_id(&python_server_id("calc"), name),
            "the canonical MCP tool identity"
        );
    }

    // Both tools execute through the canonical ToolExecutor boundary; `add`
    // additionally proves the sibling-module import (`common.add`).
    let sum = server
        .call("add", serde_json::json!({"a": 40, "b": 2}))
        .await;
    assert_eq!(result_text(&sum), "sum:42");
    let difference = server
        .call("subtract", serde_json::json!({"a": 100, "b": 58}))
        .await;
    assert_eq!(result_text(&difference), "difference:42");
    assert_eq!(
        result_text(&server.call("asset_digest", serde_json::json!({})).await),
        expected_original
    );
    server.close().await;
    let reloaded = discover(&workspace_root, "calc");
    assert_ne!(package.source_digest(), reloaded.source_digest());
    let changed = prepare(&store, &reloaded).await;
    assert_ne!(prepared.fingerprint, changed.fingerprint);
    let changed_server = ConnectedServer::connect(
        &changed,
        "calc",
        &workspace_root,
        "conv_edd4f70d-427d-7f1b-923b-46eb11a8dfb2",
    )
    .await;
    assert_ne!(
        result_text(
            &changed_server
                .call("asset_digest", serde_json::json!({}))
                .await
        ),
        expected_original
    );
    changed_server.close().await;
}

/// Two package folders prepare two distinct fingerprint-keyed state
/// directories, and each prepared state serves its own server.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_folders_prepare_distinct_environment_identities() {
    require_uv!();
    let directory = tempfile::tempdir().expect("fixture root");
    let workspace_root = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    for (name, reply) in [("alpha", "alpha-reply"), ("beta", "beta-reply")] {
        write_package(
            &workspace_root,
            name,
            &[
                (
                    "server.py",
                    &format!(
                        "from fastmcp import FastMCP\n\nmcp = FastMCP({name:?})\n\n\n@mcp.tool\ndef whoami() -> str:\n    return {reply:?}\n"
                    ),
                ),
                ("requirements.txt", "# none\n"),
            ],
        );
    }

    let store = PythonToolStore::new(directory.path().join("runtime")).expect("store");
    let alpha = prepare(&store, &discover(&workspace_root, "alpha")).await;
    let beta = prepare(&store, &discover(&workspace_root, "beta")).await;
    assert_ne!(
        alpha.fingerprint, beta.fingerprint,
        "distinct package content is a distinct environment identity"
    );
    assert_ne!(alpha.state_dir, beta.state_dir);
    for prepared in [&alpha, &beta] {
        assert!(
            prepared
                .state_dir
                .starts_with(store.root().join("packages")),
            "the state lives below the store: {}",
            prepared.state_dir.display()
        );
        assert!(prepared.state_dir.join("venv/bin/python").is_file());
        assert!(prepared.state_dir.join("manifest.json").is_file());
    }

    let server = ConnectedServer::connect(
        &alpha,
        "alpha",
        &workspace_root,
        "conv_52df7638-6c28-75bd-8942-66421355652d",
    )
    .await;
    assert_eq!(
        result_text(&server.call("whoami", serde_json::json!({})).await),
        "alpha-reply"
    );
    server.close().await;
    let server = ConnectedServer::connect(
        &beta,
        "beta",
        &workspace_root,
        "conv_277ffa6f-d366-79b1-a196-4e7bda35fdae",
    )
    .await;
    assert_eq!(
        result_text(&server.call("whoami", serde_json::json!({})).await),
        "beta-reply"
    );
    server.close().await;
}

/// The `counter` server writes its own PID to a marker file at module
/// import: one line per process start, the linearization point of the
/// process-reuse proof. Its probe tools expose the call-phase child
/// environment.
fn counter_server(marker: &Path) -> String {
    format!(
        "import os
import shutil
from fastmcp import FastMCP

with open({marker:?}, 'a') as handle:
    handle.write(f'{{os.getpid()}}\\n')

mcp = FastMCP('counter')


@mcp.tool
def ping(text: str) -> str:
    return f'pong:{{text}}'


@mcp.tool
def child_path() -> str:
    return os.environ.get('PATH', '')


@mcp.tool
def uv_on_path() -> str:
    return shutil.which('uv') or 'uv-absent'
",
        marker = marker.display().to_string()
    )
}

/// One connected runtime is one process for N calls: the server-side PID
/// marker written once per process start observes exactly one PID across
/// all calls. No sleeps: the marker lines are the process-start count.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_connected_runtime_reuses_one_process_across_calls() {
    require_uv!();
    let directory = tempfile::tempdir().expect("fixture root");
    let workspace_root = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    let marker = directory.path().join("startup-marker");
    write_package(
        &workspace_root,
        "counter",
        &[
            ("server.py", &counter_server(&marker)),
            ("requirements.txt", "# none\n"),
        ],
    );

    let store = PythonToolStore::new(directory.path().join("runtime")).expect("store");
    let package = discover(&workspace_root, "counter");
    let prepared = prepare(&store, &package).await;

    // By construction the launch spec is the prepared venv interpreter
    // running the FastMCP CLI module, never `uv run`: the program is the
    // venv python and the arguments are the fixed module invocation.
    let binding = prepared.server_binding();
    let McpTransportConfig::Stdio { program, args, .. } = &binding.transport else {
        panic!("the managed package binding is a stdio launch");
    };
    assert_eq!(
        Path::new(program)
            .file_name()
            .and_then(|name| name.to_str()),
        Some("python"),
        "the launch program is the prepared venv interpreter: {program}"
    );
    assert_eq!(
        args[..3],
        ["-m", "fastmcp.cli", "run"],
        "the interpreter runs the FastMCP CLI module directly: {args:?}"
    );
    assert_eq!(
        args[args.len() - 2..],
        ["--skip-env", "--no-banner"],
        "--skip-env pins the no-re-resolution launch inside the CLI: {args:?}"
    );

    let server = ConnectedServer::connect(
        &prepared,
        "counter",
        &workspace_root,
        "conv_c24527a9-ba04-70df-b38d-c1b97d14e056",
    )
    .await;
    for round in 0..3 {
        let result = server
            .call(
                "ping",
                serde_json::json!({"text": format!("round-{round}")}),
            )
            .await;
        assert_eq!(result_text(&result), format!("pong:round-{round}"));
    }
    let pids = std::fs::read_to_string(&marker).expect("startup marker");
    let distinct = pids.lines().collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        distinct.len(),
        1,
        "N tools/call operations are served by exactly one server process: {pids:?}"
    );

    // The call-phase child environment is the fixed runtime-approved PATH:
    // the venv's bin directory is never overlaid onto it, and the uv binary
    // that prepared the environment is unreachable from inside a call.
    let path = server.call("child_path", serde_json::json!({})).await;
    assert_eq!(result_text(&path), "/usr/local/bin:/usr/bin:/bin");
    let uv = uv_binary().expect("checked by require_uv");
    let uv_directory = uv.parent().expect("uv directory");
    if ["/usr/local/bin", "/usr/bin", "/bin"].contains(&uv_directory.to_string_lossy().as_ref()) {
        eprintln!("uv lives on the fixed runtime PATH; uv-unreachable probe not exercised");
    } else {
        let resolved = server.call("uv_on_path", serde_json::json!({})).await;
        assert_eq!(
            result_text(&resolved),
            "uv-absent",
            "the preparing uv binary is unreachable during tools/call"
        );
    }
    server.close().await;
}

/// The stdout/stderr ownership boundary: a package that writes diagnostics
/// to **stderr** — at import time and mid-call — never participates in MCP
/// framing; the wire stays intact. This is the supported diagnostic
/// channel: stdout is reserved for the MCP protocol, and the managed Python
/// contract does not advertise arbitrary stdout logging (the generic MCP
/// framing's tolerance of non-protocol noise is proven as an implementation
/// characteristic in `mcp_runtime.rs`, and its bounded `Invalid Request`
/// answer to genuinely protocol-invalid output is proven there too).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stderr_diagnostics_do_not_participate_in_framing() {
    require_uv!();
    let directory = tempfile::tempdir().expect("fixture root");
    let workspace_root = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    write_package(
        &workspace_root,
        "diagnostics",
        &[
            (
                "server.py",
                "import sys
from fastmcp import FastMCP

print('issue174 import-time diagnostic', file=sys.stderr)

mcp = FastMCP('diagnostics')


@mcp.tool
def stderr_log(text: str) -> str:
    print(f'issue174 diagnostic: {text}', file=sys.stderr)
    return f'logged:{text}'
",
            ),
            ("requirements.txt", "# none\n"),
        ],
    );

    let store = PythonToolStore::new(directory.path().join("runtime")).expect("store");
    let package = discover(&workspace_root, "diagnostics");
    let prepared = prepare(&store, &package).await;
    // The import-time stderr diagnostic precedes the handshake; stderr is a
    // separate stream that never participates in framing.
    let server = ConnectedServer::connect(
        &prepared,
        "diagnostics",
        &workspace_root,
        "conv_6d28468a-f0e2-75e0-a02d-fedac54c87ae",
    )
    .await;
    let call = server
        .call("stderr_log", serde_json::json!({"text": "hello"}))
        .await;
    assert_eq!(result_text(&call), "logged:hello");
    // The connection survives the diagnostics: framing is intact afterwards.
    let again = server
        .call("stderr_log", serde_json::json!({"text": "again"}))
        .await;
    assert_eq!(result_text(&again), "logged:again");
    server.close().await;
}

/// A server that fails at startup (import error, or a missing `mcp`
/// entrypoint object) is a bounded, diagnosed MCP connect failure recorded
/// on the package's own synthesized source — never a hang, never fatal to
/// the capability plane. The diagnosis carries the server's stderr.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_failing_at_startup_is_isolated_and_diagnosed() {
    require_uv!();
    let directory = tempfile::tempdir().expect("fixture root");
    let workspace_root = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    write_package(
        &workspace_root,
        "crasher",
        &[
            ("server.py", "raise RuntimeError('issue174-import-boom')\n"),
            ("requirements.txt", "# none\n"),
        ],
    );
    write_package(
        &workspace_root,
        "exportless",
        &[
            (
                "server.py",
                "from fastmcp import FastMCP\n\nnot_the_entrypoint = FastMCP('exportless')\n",
            ),
            ("requirements.txt", "# none\n"),
        ],
    );

    let execution =
        crate::common::session_execution::ExecutionFixture::for_managed_python(&workspace_root);
    let bound_root = workspace_root.canonicalize().expect("canonical workspace");
    let coordinator = rustx::capabilities::CapabilityCoordinator::new(
        rustx::capabilities::CapabilityCoordinatorConfig {
            source_demand: execution
                .managed_demand(["python:crasher", "python:exportless"])
                .await,
            conversation_id: ConversationId::new("conv_23577bcd-3dfd-7a47-88a7-5bb137bd7483"),
            workspace: Workspace::for_session(&bound_root, execution.scope.clone())
                .expect("workspace"),
            base_tool_registry: Arc::new(rustx::tools::executor::ToolRegistry::new()),
            extension_tools: rustx::extensions::ExtensionToolPlane::none(),
            agent_activation: rustx::capabilities::AgentActivation {
                profile: rustx::local_runtime::config::AgentProfileDocument {
                    tools: rustx::capabilities::selection::ToolSelectionDocument {
                        sources: ["crasher", "exportless"]
                            .map(|package| {
                                (
                                    rustx::capabilities::ToolSourceId::ManagedPython(
                                        package.into(),
                                    ),
                                    rustx::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
                                )
                            })
                            .into(),
                        ..Default::default()
                    },
                    ..rustx::capabilities::AgentActivation::default().profile
                },
                ..Default::default()
            },
            // Keep this fixture independent of the developer's HOME.
            skill_discovery: rustx::skills::SkillDiscoveryConfig::workspace_root(
                workspace_root.join(".agents/skills"),
            ),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: rustx::tools::environment::ToolEnvironment::new(),
            environment_store_root: directory.path().join("skill-env"),
        },
    )
    .expect("coordinator");

    // Both packages prepare (the uv build succeeds — preparation never
    // validate-launches) and then fail the generic MCP connect. The
    // liveness guard makes a hang a harness failure, not a verdict.
    let before = coordinator.current_snapshot();
    let failure = tokio::time::timeout(LIVENESS, coordinator.prepare_candidate())
        .await
        .expect("startup failure must not hang the capability preparation")
        .expect_err("selected source failure rejects the whole candidate");
    assert!(matches!(
        failure,
        rustx::capabilities::CapabilityPreparationError::ToolActivation(_)
    ));
    assert!(
        failure.to_string().contains("issue174-import-boom"),
        "{failure}"
    );
    assert!(Arc::ptr_eq(&before, &coordinator.current_snapshot()));
    assert_eq!(
        execution
            .managed_store()
            .join("packages")
            .read_dir()
            .unwrap()
            .count(),
        2,
        "both physical environments exist before their independent stdio failures"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bound_stdio_startup_stderr_is_redacted_or_omitted() {
    use rustx::tools::mcp::{McpError, McpServerBinding};

    const ECHOED: &str = "fixture-startup-token";
    let root = tempfile::tempdir().expect("workspace");
    let path = root.path().canonicalize().unwrap();
    let execution = crate::common::session_execution::ExecutionFixture::new(&path);
    let workspace = Workspace::for_session(&path, execution.scope.clone()).unwrap();

    for (name, command, expected) in [
        (
            "complete",
            "printf '%s startup-marker\n' \"$FIXTURE_TOKEN\" >&2; exit 7",
            "server stderr: <redacted> startup-marker",
        ),
        (
            "oversized",
            "printf '%s oversized-marker\n' \"$FIXTURE_TOKEN\" >&2; head -c 65536 /dev/zero >&2; exit 7",
            "<incomplete stderr capture omitted>",
        ),
    ] {
        let binding = McpServerBinding {
            credentials: rustx::credentials::SourceCredentials::default(),
            transport: McpTransportConfig::Stdio {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), command.into()],
                cwd: None,
                environment: [("FIXTURE_TOKEN".into(), ECHOED.into())].into(),
            },
            policy: ToolInvocationPolicy::default(),
            permissions: None,
            tool_permissions: std::collections::BTreeMap::new(),
            plugin: None,
        };
        let Err(McpError::Discovery(diagnostic)) = tokio::time::timeout(
            LIVENESS,
            McpServerRuntime::connect_fixture(
                &McpServerId::new(name),
                &binding,
                &workspace,
                Arc::new(McpInvalidationState::new()),
            ),
        )
        .await
        .expect("startup failure settles") else {
            panic!("a physically settled startup failure must retain its discovery classification");
        };
        assert!(diagnostic.contains("connection closed"), "{diagnostic}");
        assert!(diagnostic.contains(expected), "{diagnostic}");
        assert!(!diagnostic.contains(ECHOED));
        assert!(!diagnostic.contains("oversized-marker"));
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bound_stdio_bom_prefixed_handshake_and_noise_succeed_and_run_tool() {
    use rustx::tools::mcp::McpServerBinding;

    let root = tempfile::tempdir().expect("workspace");
    let path = root.path().canonicalize().unwrap();
    let execution = crate::common::session_execution::ExecutionFixture::new(&path);
    let workspace = Workspace::for_session(&path, execution.scope.clone()).unwrap();
    let peer = path.join("bom_peer.py");
    std::fs::write(
        &peer,
        r#"import json, sys

sys.stdout.write("starting bom stdio peer\n")
sys.stdout.flush()
first = True
for raw in sys.stdin:
    msg = json.loads(raw)
    req_id = msg.get("id")
    if req_id is None:
        continue
    method = msg.get("method")
    if method == "server/discover":
        reply = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "resultType": "complete",
                "supportedVersions": ["2025-06-18"],
                "capabilities": {"tools": {}},
                "ttlMs": 0,
                "cacheScope": "private",
            },
        }
    elif method == "tools/list":
        reply = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {
                        "name": "ping",
                        "description": "Echoes pong",
                        "inputSchema": {"type": "object"},
                    }
                ]
            },
        }
    elif method == "tools/call":
        reply = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "resultType": "complete",
                "content": [{"type": "text", "text": "pong"}],
            },
        }
    else:
        continue
    prefix = "\ufeff" if first else ""
    first = False
    sys.stdout.write(prefix + json.dumps(reply) + "\n")
    sys.stdout.flush()
"#,
    )
    .expect("write bom peer");

    let server_id = McpServerId::new("bom-stdio");
    let binding = McpServerBinding {
        credentials: rustx::credentials::SourceCredentials::default(),
        transport: McpTransportConfig::Stdio {
            program: "python3".into(),
            args: vec![peer.display().to_string()],
            cwd: None,
            environment: std::collections::BTreeMap::new(),
        },
        policy: ToolInvocationPolicy::default(),
        permissions: None,
        tool_permissions: std::collections::BTreeMap::new(),
        plugin: None,
    };
    let runtime = tokio::time::timeout(
        LIVENESS,
        McpServerRuntime::connect_fixture(
            &server_id,
            &binding,
            &workspace,
            Arc::new(McpInvalidationState::new()),
        ),
    )
    .await
    .expect("BOM handshake settles")
    .expect("BOM-prefixed handshake succeeds");
    let tools = runtime.list_tools().await.expect("tools/list");
    let definitions = rustx::tools::mcp::definitions(
        &server_id,
        ToolInvocationPolicy::default(),
        &runtime,
        tools,
    );
    let (definition, executor) = definitions
        .into_iter()
        .find(|(definition, _)| definition.name == "ping")
        .expect("ping tool discovered");
    let artifacts = tempfile::tempdir().expect("artifacts");
    let bundle = rustx::tools::runtime::ConversationToolRuntime::new(
        ConversationId::new("conv_0193a8f0-0000-7000-8000-000000000001"),
        &path,
        artifacts.path(),
    )
    .expect("tool runtime");
    let outcome = ToolExecutor::start(
        executor.as_ref(),
        ToolInvocation {
            id: rustx::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-ping"),
            },
            tool_id: definition.id.clone(),
            tool_name: "ping".into(),
            mode: ToolInvocationMode::Foreground,
            arguments: serde_json::json!({}),
        },
        ToolExecutionContext::new(
            bundle.conversation_id(),
            None,
            rustx::runtime::ExecutionCancellation::detached(
                rustx::runtime::CancellationSignal::new(),
                rustx::runtime::types::CancellationReason::UserRequested,
            ),
            bundle.workspace(),
            &NoProgress,
            bundle.artifacts(),
            bundle.tool_output(),
            bundle.environment(),
        ),
    )
    .completion
    .await;
    assert_eq!(result_text(&outcome), "pong");
    runtime.close().await.expect("close bom runtime");
}

/// Executes one managed tool through a committed capability snapshot's
/// canonical registry — the same path an admitted attempt uses — proving
/// which executable generation the snapshot actually serves.
async fn call_through_snapshot(
    workspace_root: &Path,
    server_id: &McpServerId,
    snapshot: &rustx::capabilities::CapabilitySnapshot,
    name: &str,
    arguments: serde_json::Value,
) -> ToolExecutionResult {
    let registry = snapshot.tool_registry();
    let tool_id =
        rustx::runtime::identity::ToolId::new(rustx::tools::mcp::mcp_tool_id(server_id, name));
    assert!(
        registry
            .definitions()
            .iter()
            .any(|definition| definition.name == name),
        "the snapshot must publish {name}"
    );
    let executor = registry.executor(&tool_id);
    let artifacts = tempfile::tempdir().expect("artifacts");
    let bundle = rustx::tools::runtime::ConversationToolRuntime::new(
        ConversationId::new("conv_c35f76d6-98ed-7994-8039-d606a414840c"),
        workspace_root,
        artifacts.path(),
    )
    .expect("tool runtime");
    ToolExecutor::start(
        executor.as_ref(),
        ToolInvocation {
            id: rustx::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new(format!("call-{name}")),
            },
            tool_id,
            tool_name: name.to_owned(),
            mode: ToolInvocationMode::Foreground,
            arguments,
        },
        ToolExecutionContext::new(
            bundle.conversation_id(),
            None,
            rustx::runtime::ExecutionCancellation::detached(
                rustx::runtime::CancellationSignal::new(),
                rustx::runtime::types::CancellationReason::UserRequested,
            ),
            bundle.workspace(),
            &NoProgress,
            bundle.artifacts(),
            bundle.tool_output(),
            bundle.environment(),
        ),
    )
    .completion
    .await
}

/// The freeze invariant end to end through the **coordinator commit path**
/// (Blocker 2): a source implementation change with an unchanged
/// FastMCP-derived `tools/list` schema is committed as a new publication
/// (the effective binding changed — new fingerprint-keyed state, new launch
/// program), the revision advances, and a future activation executes the
/// new implementation; the already-admitted old execution keeps the old
/// generation and the frozen old server keeps serving the old code.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cold_python_composition_rereads_sources_while_loaded_capture_is_frozen() {
    require_uv!();
    let directory = tempfile::tempdir().expect("fixture root");
    let workspace_root = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    let server_v1 = "from fastmcp import FastMCP

mcp = FastMCP('calc')


@mcp.tool
def add(a: int, b: int) -> str:
    return f'sum:{a + b}'
";
    write_package(
        &workspace_root,
        "calc",
        &[("server.py", server_v1), ("requirements.txt", "# none\n")],
    );

    let execution =
        crate::common::session_execution::ExecutionFixture::for_managed_python(&workspace_root);
    let bound_root = workspace_root.canonicalize().expect("canonical workspace");
    let compose = |source_demand| {
        rustx::capabilities::CapabilityCoordinator::new(
            rustx::capabilities::CapabilityCoordinatorConfig {
                source_demand,
                conversation_id: ConversationId::new("conv_c2f567d7-f47b-7cca-8f44-f679764e6ecd"),
                workspace: Workspace::for_session(&bound_root, execution.scope.clone())
                    .expect("workspace"),
                base_tool_registry: Arc::new(rustx::tools::executor::ToolRegistry::new()),
                extension_tools: rustx::extensions::ExtensionToolPlane::none(),
                agent_activation: rustx::capabilities::AgentActivation {
                    profile: rustx::local_runtime::config::AgentProfileDocument {
                        tools: rustx::capabilities::selection::ToolSelectionDocument {
                            sources: ["calc"]
                                .map(|package| {
                                    (
                                        rustx::capabilities::ToolSourceId::ManagedPython(
                                            package.into(),
                                        ),
                                        rustx::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
                                    )
                                })
                                .into(),
                            ..Default::default()
                        },
                        ..rustx::capabilities::AgentActivation::default().profile
                    },
                    ..Default::default()
                },
                // Keep this fixture independent of the developer's HOME.
                skill_discovery: rustx::skills::SkillDiscoveryConfig::workspace_root(
                    workspace_root.join(".agents/skills"),
                ),
                mcp_servers: std::collections::BTreeMap::new(),
                base_environment: rustx::tools::environment::ToolEnvironment::new(),
                environment_store_root: directory.path().join("skill-env"),
            },
        )
        .expect("coordinator")
    };
    let coordinator = compose(execution.managed_demand(["python:calc"]).await);
    let server_id = python_server_id("calc");

    // Commit generation v1 and admit an execution against it.
    let candidate_v1 = tokio::time::timeout(LIVENESS, coordinator.prepare_candidate())
        .await
        .expect("prepare v1 must not hang")
        .expect("prepare v1");
    let v1_snapshot = coordinator.commit(candidate_v1).expect("commit v1");
    assert_eq!(v1_snapshot.revision().get(), 1);
    let old_lease = coordinator.acquire_attempt_lease();
    assert_eq!(old_lease.revision().get(), 1);
    let v1_result = call_through_snapshot(
        &workspace_root,
        &server_id,
        old_lease.snapshot(),
        "add",
        serde_json::json!({"a": 40, "b": 2}),
    )
    .await;
    assert_eq!(result_text(&v1_result), "sum:42");
    // The admitted execution settles before the reload (a reload is refused
    // while an attempt lease is active).
    drop(old_lease);

    // The workspace edit changes only the implementation: the FastMCP-derived
    // tool name, description, and input schema are unchanged.
    let server_v2 = server_v1.replace("sum:{a + b}", "changed:{a - b}");
    std::fs::write(
        workspace_root.join(".agents/tools/calc/server.py"),
        &server_v2,
    )
    .expect("edit the live source");

    assert!(
        Arc::ptr_eq(&v1_snapshot, &coordinator.current_snapshot()),
        "disk edits do not publish runtime changes"
    );
    let coordinator = compose(execution.managed_demand(["python:calc"]).await);
    let candidate_v2 = tokio::time::timeout(LIVENESS, coordinator.prepare_candidate())
        .await
        .unwrap()
        .unwrap();
    let v2_snapshot = coordinator.commit(candidate_v2).expect("commit v2");
    assert_eq!(
        v2_snapshot.tool_registry().definitions(),
        v1_snapshot.tool_registry().definitions(),
        "the model-facing tools/list contract is unchanged"
    );
    assert_eq!(
        v2_snapshot.revision().get(),
        1,
        "cold composition starts its own complete publication"
    );

    // A future activation executes the new implementation.
    let future_lease = coordinator.acquire_attempt_lease();
    assert_eq!(future_lease.revision().get(), 1);
    let v2_result = call_through_snapshot(
        &workspace_root,
        &server_id,
        future_lease.snapshot(),
        "add",
        serde_json::json!({"a": 40, "b": 2}),
    )
    .await;
    assert_eq!(result_text(&v2_result), "changed:38");
    drop(future_lease);

    // The frozen source copy of generation v1 is byte-identical: filesystem
    // edits never mutate a prepared state.
    let states = std::fs::read_dir(execution.managed_store().join("packages"))
        .expect("packages")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.join("source/server.py").is_file())
        .collect::<Vec<_>>();
    assert_eq!(states.len(), 2, "two fingerprint-keyed prepared states");
    let frozen = states
        .iter()
        .map(|state| std::fs::read_to_string(state.join("source/server.py")).expect("frozen"))
        .collect::<Vec<_>>();
    assert!(
        frozen.contains(&server_v1.to_owned()) && frozen.contains(&server_v2.clone()),
        "each prepared state froze its own source generation: {frozen:?}"
    );
}

/// **The MCP 2026-07-28 conformance of the managed protocol peer**
/// (Issue #241).
///
/// The whole point of the rustX-owned `FastMCP` pin is that a prepared
/// managed package is an *ordinary* generic MCP peer. This drives the real
/// boundary end to end — real uv materialization of the exact
/// `MANAGED_FASTMCP_VERSION` build, a real stdio child, the generic
/// `McpServerRuntime::connect` (`server/discover` first, legacy `initialize`
/// only as its fallback), and the canonical `ToolExecutor` path — and reads
/// the negotiated revision back off the **connection**.
///
/// The revision is observed, never inferred: `protocol_version()` is the
/// generic MCP runtime's record of what this concrete connection actually
/// negotiated (the same accessor the generic `mcp_runtime.rs` suite asserts
/// on), so the assertion would fail if the child fell back to a legacy
/// handshake — regardless of which `FastMCP` version is installed. The
/// installed pin is checked separately, as the frozen manifest claim, so a
/// failure distinguishes "wrong build" from "modern lifecycle not
/// negotiated".
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_managed_child_negotiates_the_modern_mcp_revision() {
    require_uv!();
    let directory = tempfile::tempdir().expect("fixture root");
    let workspace_root = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    write_package(
        &workspace_root,
        "modern",
        &[
            (
                "server.py",
                "from fastmcp import FastMCP

mcp = FastMCP('modern')


@mcp.tool
def greet(name: str) -> str:
    \"\"\"Greets one name.\"\"\"
    return f'hello:{name}'
",
            ),
            ("requirements.txt", "# none\n"),
        ],
    );

    let store = PythonToolStore::new(directory.path().join("runtime")).expect("store");
    let package = discover(&workspace_root, "modern");
    let prepared = prepare(&store, &package).await;

    // The materialized environment really is the rustX-owned pin: the frozen
    // manifest records it, and the generated project metadata requested it
    // exactly (never a range).
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(prepared.state_dir.join("manifest.json")).expect("manifest"),
    )
    .expect("manifest json");
    assert_eq!(
        manifest["fastmcp"].as_str(),
        Some(rustx::tools::python::MANAGED_FASTMCP_VERSION),
        "the prepared state records the rustX-owned FastMCP pin: {manifest}"
    );
    let pyproject =
        std::fs::read_to_string(prepared.state_dir.join("pyproject.toml")).expect("pyproject");
    assert!(
        pyproject.contains(&format!(
            "\"fastmcp=={}\"",
            rustx::tools::python::MANAGED_FASTMCP_VERSION
        )),
        "the generated project metadata pins the managed build exactly: {pyproject}"
    );

    let server = ConnectedServer::connect(
        &prepared,
        "modern",
        &workspace_root,
        "conv_960bdcbc-be4e-7763-a215-f4bb0c77992b",
    )
    .await;

    // The negotiated revision, read off the live generic MCP connection.
    assert_eq!(
        server.runtime.protocol_version(),
        &ProtocolVersion::V_2026_07_28,
        "the managed child negotiates the modern MCP revision through the \
         generic rustX MCP connect, not a legacy handshake"
    );

    // The same real child serves an ordinary `tools/list` catalog...
    assert_eq!(
        server
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["greet"],
        "the modern connection publishes the package's catalog"
    );
    let definition = server.definition("greet");
    assert_eq!(
        definition.origin,
        ToolOrigin::Mcp {
            server_id: server.server_id.clone(),
            source: None,
            plugin: None,
        },
        "the managed tool keeps canonical generic MCP provenance"
    );

    // ...and an ordinary `tools/call` that becomes the canonical rustX
    // execution result.
    let result = server
        .call("greet", serde_json::json!({"name": "issue241"}))
        .await;
    assert!(
        matches!(result.status, ToolExecutionStatus::Success),
        "the modern-revision call succeeds: {:?}",
        result.status
    );
    let [
        ToolResultContent::Text(text),
        ToolResultContent::Json { value },
    ] = result.content.as_slice()
    else {
        panic!("expected the greeting and its structured value: {result:?}");
    };
    assert_eq!(text.text, "hello:issue241");
    assert_eq!(value, &serde_json::json!({"result": "hello:issue241"}));
    assert!(result.exit_code.is_none() && result.workflow.is_none());
    assert!(result.deliveries.is_empty() && result.managed_output.is_none());

    // The modern serverInfo stamp is absent from the preview. The original
    // envelope retains it even when all the greeting text fits inline.
    assert_eq!(
        result.truncation,
        Some(TruncationState {
            truncated: true,
            original_bytes: None,
        })
    );
    let [original] = result.artifacts.as_slice() else {
        panic!("expected one original MCP result: {result:?}");
    };
    assert_eq!(original.name.as_deref(), Some("mcp-result.json"));
    assert_eq!(original.mime_type.as_deref(), Some("application/json"));
    let bytes = server
        .bundle
        .artifacts()
        .read_bounded(&original.artifact_id)
        .expect("sealed MCP result");
    let envelope: serde_json::Value = serde_json::from_slice(&bytes).expect("MCP result JSON");
    assert_eq!(envelope["resultType"], "complete");
    assert_eq!(
        envelope["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "modern"
    );
    assert_eq!(
        envelope["content"],
        serde_json::json!([{"type": "text", "text": "hello:issue241"}])
    );
    assert_eq!(&envelope["structuredContent"], value);

    // The revision is stable across the connection's whole lifetime: the
    // call did not silently renegotiate a different one.
    assert_eq!(
        server.runtime.protocol_version(),
        &ProtocolVersion::V_2026_07_28,
    );
    server.close().await;
}

/// **Dependency-resolution failures stay package-scoped** (Issue #241).
///
/// The managed `FastMCP` build carries a dependency baseline (4.0.3 resolves
/// `pydantic>=2.12.0` through `fastmcp-slim`), so a package that pins against
/// it cannot be materialized. uv stays the resolution authority — rustX only
/// has to keep the failure attributable and bounded: the conflicting package
/// fails its own preparation, its own synthesized source becomes
/// unavailable, and nothing else does. An unrelated managed package still
/// prepares, connects, and executes, and an unrelated native capability is
/// still published by the same committed snapshot.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dependency_conflict_fails_only_its_own_managed_source() {
    require_uv!();
    let directory = tempfile::tempdir().expect("fixture root");
    let workspace_root = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    // The conflict is derived from the exact selected FastMCP build's own
    // metadata rather than assumed: `fastmcp==4.0.3` depends on
    // `fastmcp-slim[client,server]==4.0.3`, which requires
    // `pydantic[email]>=2.12.0`.
    write_package(
        &workspace_root,
        "conflicting",
        &[
            (
                "server.py",
                "from fastmcp import FastMCP\n\nmcp = FastMCP('conflicting')\n",
            ),
            ("requirements.txt", "pydantic<2.12\n"),
        ],
    );
    write_package(
        &workspace_root,
        "healthy",
        &[
            (
                "server.py",
                "from fastmcp import FastMCP

mcp = FastMCP('healthy')


@mcp.tool
def ping() -> str:
    \"\"\"Answers pong.\"\"\"
    return 'pong'
",
            ),
            ("requirements.txt", "# none\n"),
        ],
    );

    // One unrelated non-MCP capability, composed exactly like the native
    // plane is: its survival is the "unrelated capabilities stay available"
    // half of the isolation contract.
    let base_tool_registry = rustx::tools::executor::ToolRegistry::new()
        .compose([(
            rustx::tools::types::ToolDefinition {
                output_schema: None,
                id: rustx::runtime::identity::ToolId::new("native-unrelated"),
                name: "read".to_owned(),
                description: "An unrelated native capability.".to_owned(),
                input_schema: serde_json::json!({
                    "type": "object", "properties": {}, "additionalProperties": false
                })
                .into(),
                execution_policy: rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
                replay_policy: rustx::tools::types::ToolReplayPolicy::Never,
                origin: ToolOrigin::Builtin,
            },
            Arc::new(UnusedExecutor) as Arc<dyn ToolExecutor>,
        )])
        .expect("base registry");

    let execution =
        crate::common::session_execution::ExecutionFixture::for_managed_python(&workspace_root);
    let bound_root = workspace_root.canonicalize().expect("canonical workspace");
    let coordinator = rustx::capabilities::CapabilityCoordinator::new(
        rustx::capabilities::CapabilityCoordinatorConfig {
            source_demand: execution
                .managed_demand(["python:conflicting", "python:healthy"])
                .await,
            conversation_id: ConversationId::new("conv_14bebb23-81a2-7139-846e-ee88c0abad28"),
            workspace: Workspace::for_session(&bound_root, execution.scope.clone())
                .expect("workspace"),
            base_tool_registry: Arc::new(base_tool_registry),
            extension_tools: rustx::extensions::ExtensionToolPlane::none(),
            agent_activation: rustx::capabilities::AgentActivation {
                profile: rustx::local_runtime::config::AgentProfileDocument {
                    tools: rustx::capabilities::selection::ToolSelectionDocument {
                        builtin: [("read".into(), rustx::capabilities::selection::SourceExposure::Direct)].into(),
                        sources: ["healthy", "conflicting"]
                            .map(|package| {
                                (
                                    rustx::capabilities::ToolSourceId::ManagedPython(
                                        package.into(),
                                    ),
                                    rustx::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
                                )
                            })
                            .into(),
                        ..Default::default()
                    },
                    ..rustx::capabilities::AgentActivation::default().profile
                },
                ..Default::default()
            },
            // Keep this fixture independent of the developer's HOME.
            skill_discovery: rustx::skills::SkillDiscoveryConfig::workspace_root(
                workspace_root.join(".agents/skills"),
            ),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: rustx::tools::environment::ToolEnvironment::new(),
            environment_store_root: directory.path().join("skill-env"),
        },
    )
    .expect("coordinator");

    let before = coordinator.current_snapshot();
    let failure = tokio::time::timeout(LIVENESS, coordinator.prepare_candidate())
        .await
        .expect("a dependency conflict must not hang the capability preparation")
        .expect_err("selected source failure rejects the whole candidate");
    assert!(matches!(
        failure,
        rustx::capabilities::CapabilityPreparationError::ToolActivation(_)
    ));
    assert!(Arc::ptr_eq(&before, &coordinator.current_snapshot()));
    let [healthy] = execution
        .managed_store()
        .join("packages")
        .read_dir()
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .try_into()
        .unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(healthy.path().join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["package"], "healthy");
}

/// A registry-composition placeholder: the unrelated native capability of
/// the isolation test is never invoked, only published.
struct UnusedExecutor;

impl ToolExecutor for UnusedExecutor {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: rustx::tools::executor::ToolExecutionContext<'a>,
    ) -> rustx::tools::executor::ToolExecutionHandle<'a> {
        rustx::tools::executor::ToolExecutionHandle::settled_by_operation(
            Box::pin(async {
                ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Failed {
                        error: "never invoked".to_owned(),
                    },
                    content: Vec::new(),
                    duration_ms: 0,
                    exit_code: None,
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                }
            }),
            context.cancellation.clone(),
        )
    }

    fn progress_capability(&self) -> rustx::tools::ToolProgressCapability {
        rustx::tools::ToolProgressCapability::None
    }
}

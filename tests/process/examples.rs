//! The committed `examples/local-runtime/` configuration composes its real
//! resources through the production composition path.
//!
//! This local-composition boundary proves the example's managed Python demo
//! stays inert without Python/uv preparation while native resources compose.

use crate::launch_fixture::LaunchFixture;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustx::local_runtime::{HeadlessSessionDriver, LocalRuntimeDependencies, StartupSession};
use rustx::model::catalog::MapCredentialEnvironment;
use rustx::runtime::RuntimeResourceSnapshot;
use {
    rustx::runtime::workflow::WorkflowNodeProgram, rustx_transcript::runtime::workflow::WorkflowId,
};

fn examples_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/local-runtime")
}

const REQUIRED_EXAMPLE_FILES: &[&str] = &[
    "AGENTS.md",
    ".agents/agents/planner.md",
    ".agents/agents/implementer.md",
    ".agents/skills/review-guidance/SKILL.md",
    ".agents/tools/echo/server.py",
    ".agents/tools/echo/requirements.txt",
    ".agents/agents/navigator.md",
    ".agents/agents/reviewer.md",
    ".agents/workflows/implement_and_review.yaml",
    ".agents/workflows/parallel_review.yaml",
];

fn assert_example_files_exist(workspace: &Path) {
    for relative in REQUIRED_EXAMPLE_FILES {
        assert!(
            workspace.join(relative).is_file(),
            "missing example file {relative}"
        );
    }
}

fn assert_example_resource_snapshot(resources: &RuntimeResourceSnapshot) {
    assert_eq!(
        resources
            .subagents()
            .names()
            .into_iter()
            .map(rustx_events::runtime::subagent::SubagentName::as_str)
            .collect::<Vec<_>>(),
        vec![
            "explore",
            "general-purpose",
            "implementer",
            "navigator",
            "planner",
            "reviewer"
        ]
    );
    assert_eq!(
        resources
            .delegatable_agents()
            .iter()
            .map(rustx_events::runtime::subagent::SubagentName::as_str)
            .collect::<Vec<_>>(),
        vec![
            "explore",
            "general-purpose",
            "implementer",
            "navigator",
            "planner",
            "reviewer"
        ]
    );

    assert!(
        resources
            .skill_catalog()
            .expect("project Skill catalog")
            .contains("review-guidance")
    );

    let review = resources
        .workflows()
        .get(&WorkflowId::parse("implement_and_review").expect("workflow id"))
        .expect("implement_and_review is registered");
    assert!(
        review
            .nodes()
            .values()
            .any(|node| matches!(node, WorkflowNodeProgram::Agent(_)))
    );
    assert!(
        review
            .nodes()
            .values()
            .any(|node| matches!(node, WorkflowNodeProgram::Branch { .. }))
    );
    assert!(
        review
            .nodes()
            .values()
            .any(|node| matches!(node, WorkflowNodeProgram::Return { .. }))
    );

    let parallel = resources
        .workflows()
        .get(&WorkflowId::parse("parallel_review").expect("workflow id"))
        .expect("parallel_review is registered");
    assert!(parallel.outgoing(parallel.entry()).len() >= 2);
    assert!(
        parallel
            .nodes()
            .values()
            .any(|node| matches!(node, WorkflowNodeProgram::Return { .. }))
    );

    let tool_names = resources.capability().tool_registry().names();
    let scripts = resources.capability().script_registry().names();
    for name in ["implement_and_review", "parallel_review", "agent__spawn"] {
        assert!(!tool_names.contains(&name));
        assert!(scripts.contains(&name));
    }
    assert!(!tool_names.contains(&"echo"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checked_in_local_runtime_example_composes_its_real_resources() {
    let root = tempfile::tempdir().expect("temporary runtime root");
    let examples = examples_root();
    let workspace = examples.clone();
    assert_example_files_exist(&workspace);
    let runtime = HeadlessSessionDriver::compose(
        &(LaunchFixture {
            config: examples.join("rustx.toml"),
            startup_session: StartupSession::Empty,
            workspace,
            runtime_root: root.path().join("runtime-root"),
        })
        .resolve(),
        &LocalRuntimeDependencies {
            credentials: Some(Arc::new(MapCredentialEnvironment::new([(
                "RUSTX_EXAMPLE_API_KEY".to_owned(),
                "smoke-test-secret".to_owned(),
            )]))),
            ..LocalRuntimeDependencies::default()
        },
    )
    .await
    .expect("checked-in local-runtime example must compose");

    assert_example_resource_snapshot(runtime.runtime().runtime_resources().as_ref());
}

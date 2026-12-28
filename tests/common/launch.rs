#![allow(dead_code)]
use rustx::local_runtime::{AdmittedSessionConfig, HostEnvironment, LaunchRequest, StartupSession};
use std::path::{Path, PathBuf};

pub fn write_mcp(workspace: &Path, definitions: &serde_json::Value) {
    std::fs::create_dir_all(workspace.join(".agents")).unwrap();
    std::fs::write(
        workspace.join(".agents/mcp.toml"),
        toml::to_string_pretty(&serde_json::json!({"mcp_servers": definitions})).unwrap(),
    )
    .unwrap();
}

/// A required Hook needs a live catalog at startup. Bind it to a tool outside
/// the test turn so preparing the schema does not invoke the business method.
pub fn require_mcp_hook(user_root: &Path, source: &str, tool: &str) {
    let hooks = user_root.join(".agents/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(
        hooks.join(format!("startup_{source}.toml")),
        format!(
            r#"phase = "pre_tool_use"
tool_id = "fixture_unused"
deadline_seconds = 1
handler = {{ type="mcp_tool", server={source:?}, tool={tool:?}, arguments={{}} }}
"#
        ),
    )
    .unwrap();
}

/// Declare an exact independent leaf for workflow admission.
pub fn require_mcp_leaf(workspace: &Path, workflow: &str, source: &str, tool: &str) {
    let workflows = workspace.join(".agents/workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    let definition = serde_json::json!({
        "description": "Inspect a source through a fixed Workflow Tool",
        "block": {
            "input": {"type":"object", "additionalProperties":false},
            "nodes": {
                "workflow_start": {"type":"start"},
                "inspect": {"type":"tool", "selector":{"origin":"source", "source_id":source, "name":tool}, "arguments":{"type":"literal", "value":{}}, "result":{"type":"text"}},
                "done": {"type":"return", "outputs":[]}
            },
            "edges": [{"from":"workflow_start", "to":"inspect"}, {"from":"inspect", "to":"done"}]
        }
    });
    std::fs::write(
        workflows.join(format!("{workflow}.yaml")),
        definition.to_string(),
    )
    .unwrap();
}

pub fn write_document(config: &Path, source: &str) {
    std::fs::write(config, source).expect("fixture rustx.toml");
}

#[derive(Debug, Clone)]
pub struct LaunchFixture {
    pub config: PathBuf,
    pub workspace: PathBuf,
    pub runtime_root: PathBuf,
    pub startup_session: StartupSession,
}

impl LaunchFixture {
    pub async fn compose(
        &self,
        dependencies: &rustx::local_runtime::LocalRuntimeDependencies,
    ) -> Result<
        rustx::local_runtime::LocalConversationRuntime,
        rustx::local_runtime::LocalRuntimeError,
    > {
        let dependencies = rustx::local_runtime::LocalRuntimeDependencies {
            host_tools: dependencies.host_tools.clone(),
            startup_session: self.startup_session.clone(),
            status_clock: dependencies.status_clock.clone(),
            credentials: dependencies.credentials.clone(),
            estimator: dependencies.estimator.clone(),
            child_program: dependencies.child_program.clone(),
        };
        rustx::local_runtime::LocalConversationRuntime::compose(&self.resolve(), &dependencies)
            .await
    }

    pub fn request(&self) -> LaunchRequest {
        LaunchRequest {
            config: Some(self.config.clone()),
            workspace: Some(self.workspace.clone()),
            runtime_root: Some(self.runtime_root.clone()),
            ..LaunchRequest::default()
        }
    }

    pub fn try_resolve(&self) -> Result<AdmittedSessionConfig, String> {
        let host = self
            .config
            .parent()
            .expect("fixture configuration parent")
            .join(".test-host");
        std::fs::create_dir_all(&host).expect("isolated host");
        let environment = HostEnvironment::from_paths(std::env::current_dir().unwrap(), host)?;
        let request = self.request();
        rustx::local_runtime::resolve(&request, &environment)
    }

    pub fn resolve(&self) -> AdmittedSessionConfig {
        self.try_resolve().expect("fixture resolves")
    }

    pub fn artifacts_root(&self) -> PathBuf {
        self.runtime_root.join("artifacts")
    }
    pub fn environment_store_root(&self) -> PathBuf {
        self.runtime_root.join("environments")
    }
    pub fn environment_store_root_for(
        &self,
        conversation: &rustx::runtime::identity::ConversationId,
    ) -> PathBuf {
        self.environment_store_root().join(conversation.as_str())
    }
}

use crate::launch_fixture::LaunchFixture;
use std::sync::Arc;

use rustx::local_runtime::composition::{LocalRuntimeDependencies, LocalSessionDriver};
use rustx::model::invocation::ModelBindingRegistry;
use rustx::model::session::SessionModelConfig;
use rustx::runtime::RuntimeResourceSnapshot;
use {
    rustx::model::catalog::{MapCredentialEnvironment, ModelCatalog},
    rustx_declarations::model::catalog::ModelRef,
};
use {
    rustx::runtime::subagent::{
        ResolvedSubagentSpec, SubagentResolution, SubagentResolutionError, SubagentResolver,
    },
    rustx_events::runtime::subagent::SubagentName,
};

const KEY_ENV: &str = "RUSTX_BUILTINS_KEY";

const MODELS: &str = r#"[providers.local]
protocol = "openai_chat_completions"
base_url = "http://127.0.0.1:9/v1"
api_key = "$RUSTX_BUILTINS_KEY"

[models."local/model-a"]
provider = "local"
id = "model-a"
context_window = 128000
max_output_tokens = 512

[models."local/model-a".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."local/model-a".compat]
chat_reasoning_replay = "omit"
"#;

fn dependencies() -> LocalRuntimeDependencies {
    LocalRuntimeDependencies {
        credentials: Some(Arc::new(MapCredentialEnvironment::new([(
            KEY_ENV.to_owned(),
            "test-only-secret".to_owned(),
        )]))),
        ..LocalRuntimeDependencies::default()
    }
}

fn model_registry() -> ModelBindingRegistry {
    let catalog = ModelCatalog::from_toml_slice(MODELS.as_bytes()).expect("model catalog");
    let resolved = catalog
        .resolve(dependencies().credentials.as_deref().unwrap())
        .expect("resolved catalog");
    ModelBindingRegistry::new(resolved).expect("binding registry")
}

fn agent(name: &str) -> SubagentName {
    SubagentName::parse(name).expect("canonical name")
}

fn attempt_model() -> SessionModelConfig {
    SessionModelConfig::of(ModelRef::parse("local/model-a").expect("model reference"))
}

fn delegate(
    resources: &RuntimeResourceSnapshot,
    name: &str,
) -> Result<ResolvedSubagentSpec, SubagentResolutionError> {
    SubagentResolver::resolve(&SubagentResolution {
        resources,
        agent: &agent(name),
        attempt_model: &attempt_model(),
        models: &model_registry(),
    })
}

fn tool_names(spec: &ResolvedSubagentSpec) -> Vec<String> {
    spec.tools
        .iter()
        .map(rustx::runtime::subagent::ResolvedSubagentTool::canonical)
        .collect::<Vec<_>>()
}

struct Lab {
    dir: tempfile::TempDir,
}

impl Lab {
    fn new() -> Self {
        let lab = Self {
            dir: tempfile::tempdir().expect("lab directory"),
        };
        std::fs::create_dir_all(lab.workspace().join(".agents/agents")).expect("role directory");
        std::fs::create_dir_all(lab.workspace().join(".agents/workflows"))
            .expect("workflow directory");
        std::fs::write(lab.workspace().join("AGENTS.md"), "workspace guidance\n")
            .expect("AGENTS.md");
        lab
    }

    fn root(&self) -> &std::path::Path {
        self.dir.path()
    }

    fn workspace(&self) -> std::path::PathBuf {
        self.root().join("workspace")
    }

    fn write_config(&self) {
        std::fs::write(
            self.root().join("rustx.toml"),
            format!(
                "agent_id = \"agent-builtins\"\n[agent.model]\nmodel = \"local/model-a\"\n{MODELS}"
            ),
        )
        .unwrap();
    }

    fn paths(&self) -> LaunchFixture {
        LaunchFixture {
            config: self.root().join("rustx.toml"),
            startup_session: rustx::local_runtime::StartupSession::Empty,
            workspace: self.workspace(),
            runtime_root: self.root().join("runtime"),
        }
    }

    async fn compose(&self) -> LocalSessionDriver {
        (self.paths())
            .compose(&dependencies())
            .await
            .expect("the runtime composes")
    }
}

#[tokio::test]
async fn empty_workspace_delegates_without_installing_or_granting_control_tools() {
    let lab = Lab::new();
    lab.write_config();
    let product = lab.compose().await;
    let resources = product.runtime().runtime_resources();
    let general = tool_names(&delegate(&resources, "general-purpose").unwrap());
    assert!(general.contains(&"builtin:bash".to_owned()), "{general:?}");
    let mut explore = tool_names(&delegate(&resources, "explore").unwrap());
    explore.sort();
    assert_eq!(
        explore,
        ["builtin:find", "builtin:grep", "builtin:ls", "builtin:read"]
    );
    assert!(!general.iter().any(|name| {
        ["agent__", "fleet_", "session_", "workflow_", "create_goal"]
            .iter()
            .any(|control| name.contains(control))
    }));
    assert!(delegate(&resources, "missing").is_err());
    assert_eq!(
        std::fs::read_dir(lab.workspace().join(".agents/agents"))
            .unwrap()
            .count(),
        0
    );
    product.shutdown().await.unwrap();
}

#[tokio::test]
async fn custom_capabilities_only_narrow_delegated_authority() {
    let lab = Lab::new();
    lab.write_config();
    for (name, capabilities) in [
        ("text", "[]"),
        ("reviewer", "[read]"),
        ("shell", "[terminal]"),
        ("broken", "[background]"),
    ] {
        std::fs::write(lab.workspace().join(format!(".agents/agents/{name}.md")), format!("---\ndescription: Review the change\ncapabilities: {capabilities}\n---\n\nReview it.\n")).unwrap();
    }
    let product = lab.compose().await;
    let resources = product.runtime().runtime_resources();
    assert!(delegate(&resources, "broken").is_err());
    assert_eq!(
        tool_names(&delegate(&resources, "text").unwrap()),
        Vec::<String>::new()
    );
    assert_eq!(
        tool_names(&delegate(&resources, "shell").unwrap()),
        ["builtin:bash"]
    );
    assert_eq!(
        tool_names(&delegate(&resources, "reviewer").unwrap()),
        tool_names(&delegate(&resources, "explore").unwrap())
    );
    product.shutdown().await.unwrap();
}

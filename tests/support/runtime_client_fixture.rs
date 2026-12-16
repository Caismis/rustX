use std::path::Path;
use std::sync::Arc;

use super::model::scripted_session_model;
use rustx::context::{AgentStatusEngine, DefaultTokenEstimator, TokenEstimator};
use rustx::message::types::MessageBlock;
use rustx::model::session::SessionModelState;
use rustx::runtime::conversation_runtime::{
    ConversationContextConfig, ConversationRuntime, RuntimeConversationConfig,
};
use rustx::runtime::identity::{AgentId, ConversationId};
use rustx::runtime_client::{RuntimeClientHost, RuntimeClientHostConfig};
use rustx::tools::executor::ToolRegistry;

use super::fake::{FakeModel, FakeStep};

type WorkspaceFixture = Box<dyn FnOnce(&Path)>;

pub struct RuntimeClientFixture {
    pub host: RuntimeClientHost,
    pub runtime: ConversationRuntime,
    pub model: Arc<FakeModel>,
    workspace: tempfile::TempDir,
}

impl RuntimeClientFixture {
    #[must_use]
    pub fn builder(conversation: &str) -> RuntimeClientFixtureBuilder {
        RuntimeClientFixtureBuilder {
            conversation: conversation.to_owned(),
            scripts: Vec::new(),
            model: None,
            base_tools: ToolRegistry::new(),
            replay_limit: None,
            status_engine: AgentStatusEngine::default(),
            initial_messages: Vec::new(),
            durable_history: Vec::new(),
            workspace_fixtures: Vec::new(),
            mcp_servers: std::collections::BTreeMap::new(),
            native_tools: false,
            extensions: rustx::extensions::NativeAgentExtensions::none(),
            agent_activation: rustx::capabilities::AgentActivation {
                profile: rustx::local_runtime::config::AgentProfileDocument {
                    tools: rustx::capabilities::selection::ToolSelectionDocument {
                        mode: rustx::capabilities::selection::CodeMode::Direct,
                        ..Default::default()
                    },
                    skills: Some(rustx::runtime::agent_profile::AgentSkillSelection::All),
                    ..Default::default()
                },
                ..Default::default()
            },
            session_model: None,
        }
    }

    #[must_use]
    pub fn workspace_root(&self) -> std::path::PathBuf {
        self.workspace.path().join("workspace")
    }

    #[must_use]
    pub fn into_parts(self) -> (Arc<FakeModel>, RuntimeClientHost) {
        std::mem::forget(self.workspace);
        (self.model, self.host)
    }
}

pub struct RuntimeClientFixtureBuilder {
    conversation: String,
    scripts: Vec<Vec<FakeStep>>,
    model: Option<FakeModel>,
    base_tools: ToolRegistry,
    replay_limit: Option<usize>,
    status_engine: AgentStatusEngine,
    initial_messages: Vec<MessageBlock>,
    durable_history: Vec<MessageBlock>,
    workspace_fixtures: Vec<WorkspaceFixture>,
    mcp_servers: rustx::tools::mcp::McpServerBindings,
    native_tools: bool,
    extensions: rustx::extensions::NativeAgentExtensions,
    agent_activation: rustx::capabilities::AgentActivation,
    session_model: Option<SessionModelState>,
}

impl RuntimeClientFixtureBuilder {
    #[must_use]
    pub fn script(mut self, steps: Vec<FakeStep>) -> Self {
        self.scripts.push(steps);
        self
    }

    #[must_use]
    pub fn model(mut self, model: FakeModel) -> Self {
        self.model = Some(model);
        self
    }

    #[must_use]
    pub fn scripts(mut self, scripts: Vec<Vec<FakeStep>>) -> Self {
        self.scripts.extend(scripts);
        self
    }

    #[must_use]
    pub fn tools(mut self, tools: ToolRegistry) -> Self {
        self.agent_activation.profile.tools.native =
            crate::scripted_suites::common::fixture_tool_selection(&tools).native;
        self.base_tools = tools;
        self
    }

    #[must_use]
    pub fn replay_limit(mut self, limit: Option<usize>) -> Self {
        self.replay_limit = limit;
        self
    }

    #[must_use]
    pub fn status_engine(mut self, status_engine: AgentStatusEngine) -> Self {
        self.status_engine = status_engine;
        self
    }

    #[must_use]
    pub fn durable_history(mut self, messages: Vec<MessageBlock>) -> Self {
        self.durable_history = messages.clone();
        self.initial_messages = messages;
        self
    }

    pub fn initial_messages(mut self, messages: Vec<MessageBlock>) -> Self {
        self.initial_messages = messages;
        self
    }

    /// Writes workspace content (Skills, Python tool packages) before the
    /// capability coordinator prepares its first revision.
    #[must_use]
    pub fn workspace_fixture(mut self, write: impl FnOnce(&Path) + 'static) -> Self {
        self.workspace_fixtures.push(Box::new(write));
        self
    }

    #[must_use]
    pub fn mcp_servers(mut self, servers: rustx::tools::mcp::McpServerBindings) -> Self {
        self.mcp_servers = servers;
        self
    }

    #[must_use]
    pub const fn native_tools(mut self) -> Self {
        self.native_tools = true;
        self
    }

    #[must_use]
    pub fn extensions(mut self, extensions: rustx::extensions::NativeAgentExtensions) -> Self {
        self.extensions = extensions;
        self
    }

    #[must_use]
    pub fn todo_extension(self) -> Self {
        let composed = self.extensions.clone().and_todo();
        self.extensions(composed)
    }

    #[must_use]
    pub fn agent_activation(mut self, policy: rustx::capabilities::AgentActivation) -> Self {
        self.agent_activation = policy;
        self
    }

    #[must_use]
    pub fn session_model(mut self, model: SessionModelState) -> Self {
        self.session_model = Some(model);
        self
    }

    pub async fn build(self) -> RuntimeClientFixture {
        let workspace = tempfile::tempdir().expect("fixture workspace");
        let workspace_root = fixture_workspace_root(workspace.path());
        for write in self.workspace_fixtures {
            write(&workspace_root);
        }
        let conversation = ConversationId::new(&self.conversation);
        let store = Arc::new(
            rustx::durable::SqliteConversationStore::open(
                conversation.clone(),
                &workspace.path().join("conversation.sqlite"),
            )
            .expect("fixture store"),
        );
        if !self.durable_history.is_empty() {
            rustx::durable::CanonicalStore::initialize(&*store, &self.durable_history)
                .expect("seed the durable lineage");
        }
        let extensions = self
            .extensions
            .clone()
            .and_agent_status(self.status_engine.config().clone());
        let tool_runtime = rustx::tools::runtime::ConversationToolRuntime::from_config(
            conversation,
            rustx::tools::runtime::ConversationRuntimeConfig {
                durable_binding: Some(rustx::durable::ConversationStoreBinding::new(store)),
                ..rustx::tools::runtime::ConversationRuntimeConfig::new(
                    &workspace_root,
                    workspace.path().join("artifacts"),
                )
                .with_extensions(extensions.clone())
            },
        )
        .expect("tool runtime");
        let mut base_tools = self.base_tools;
        if self.native_tools {
            rustx::tools::register_native_tools(
                &mut base_tools,
                rustx::tools::NativeToolResources {
                    subagent_catalog: rustx::runtime::subagent::AgentCatalog::empty(),
                    background: tool_runtime.background().clone(),
                    subagents: None,
                },
                rustx::tools::NativeToolPolicies::default(),
            )
            .expect("register native tools");
        }

        let mut agent_activation = self.agent_activation;

        crate::scripted_suites::common::select_extensions(
            &mut agent_activation.profile,
            &extensions,
        );
        let python = rustx::local_runtime::managed_python_resources::discover(
            Some(&workspace_root),
            &workspace.path().join("user/.agents"),
        )
        .expect("inert Python catalog");
        for source in python.packages().keys() {
            agent_activation
                .profile
                .tools
                .sources
                .entry(source.clone())
                .or_insert(rustx::capabilities::selection::SourcePolicyDocument::DIRECT_ALL);
        }
        for definition in base_tools.definitions() {
            if let Some(source) = definition.origin.source() {
                agent_activation
                    .profile
                    .tools
                    .sources
                    .entry(source)
                    .or_insert(rustx::capabilities::selection::SourcePolicyDocument::DIRECT_ALL);
            }
        }
        for id in self.mcp_servers.keys() {
            agent_activation
                .profile
                .tools
                .sources
                .entry(rustx::capabilities::ToolSourceId::Mcp(id.clone()))
                .or_insert(rustx::capabilities::selection::SourcePolicyDocument::DIRECT_ALL);
        }
        let coordinator = rustx::capabilities::CapabilityCoordinator::new(
            rustx::capabilities::CapabilityCoordinatorConfig {
                source_demand: rustx::capabilities::source::ToolSourceDemand::new(
                    agent_activation
                        .profile
                        .tools
                        .sources
                        .iter()
                        .filter(|(_, policy)| policy.is_enabled())
                        .map(|(source, _)| source.clone()),
                    python,
                ),
                conversation_id: tool_runtime.conversation_id().clone(),
                workspace: tool_runtime.workspace().clone(),
                base_tool_registry: Arc::new(base_tools),
                extension_tools: tool_runtime.extension_tool_plane(),
                agent_activation,
                skill_discovery: rustx::skills::SkillDiscoveryConfig::workspace_root(
                    tool_runtime.workspace().root().join(".agents/skills"),
                ),
                mcp_servers: self.mcp_servers,
                base_environment: tool_runtime.environment().clone(),
                environment_store_root: workspace.path().join("skill-env"),
            },
        )
        .expect("capability coordinator");
        let candidate = coordinator.prepare_candidate().await.expect("prepare");
        coordinator.commit(candidate).expect("commit");

        assert!(
            self.model.is_none() || self.scripts.is_empty(),
            "a fixture is scripted either by `script`/`scripts` or by `model`, never both"
        );
        let model = Arc::new(self.model.unwrap_or_else(|| FakeModel::new(self.scripts)));
        let adapter: Arc<dyn rustx::model::ModelAdapter> = model.clone();
        let estimator: Arc<dyn TokenEstimator> = Arc::new(DefaultTokenEstimator);
        let session_model = self
            .session_model
            .unwrap_or_else(|| scripted_session_model(adapter));
        let runtime = ConversationRuntime::new(RuntimeConversationConfig {
            explicit_model: true,
            agent_id: AgentId::new("agent-a"),
            model: session_model,
            approval_mode: rustx::runtime::ApprovalMode::FullAccess,
            model_timeout_policy: rustx::model::ModelTimeoutPolicy::default(),
            tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
            context: ConversationContextConfig {
                status_clock: std::sync::Arc::new(rustx::context::SystemClock),
                estimator,
                status_engine: Some(self.status_engine),
            },
            tool_runtime,
            resources: Arc::new(rustx::runtime::RuntimeResourceSnapshot::new(
                rustx::runtime::RuntimeResourceRevision::new(1),
                Vec::new(),
                None,
                rustx::context::ContextAssembly::new(),
                coordinator.current_snapshot(),
            )),
            capability: coordinator,
            clock: None,
            initial_messages: self.initial_messages,
            subagents: None,
            role: crate::runtime::conversation_runtime::ConversationRole::Root,
        })
        .expect("conversation runtime");
        let host = RuntimeClientHost::new(RuntimeClientHostConfig {
            runtime: runtime.clone(),
            replay_limit: self.replay_limit,
        })
        .expect("runtime client host");
        runtime.activate();
        RuntimeClientFixture {
            host,
            runtime,
            model,
            workspace,
        }
    }
}

fn fixture_workspace_root(parent: &Path) -> std::path::PathBuf {
    let workspace = parent.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace root");
    // Production discovery receives the canonical Workspace binding. Use that
    // same authority for fixture writes and discovery, including macOS /var aliases.
    workspace
        .canonicalize()
        .expect("canonical fixture Workspace")
}

#[cfg(unix)]
#[test]
fn fixture_workspace_root_canonicalizes_parent_alias() {
    let parent = tempfile::tempdir().unwrap();
    let canonical = parent.path().canonicalize().unwrap();
    let alias = canonical.join("alias");
    std::os::unix::fs::symlink(&canonical, &alias).unwrap();
    let workspace = fixture_workspace_root(&alias);
    assert_eq!(workspace, canonical.join("workspace"));
    std::fs::create_dir_all(workspace.join(".agents/tools/example")).unwrap();
    let catalog = rustx::local_runtime::managed_python_resources::discover(
        Some(&workspace),
        &canonical.join("user/.agents"),
    )
    .unwrap();
    assert!(
        catalog
            .packages()
            .contains_key(&rustx::capabilities::ToolSourceId::ManagedPython(
                "example".into()
            ))
    );
}

pub fn write_skill(workspace: &Path, name: &str, description: &str) {
    let root = workspace.join(".agents").join("skills").join(name);
    std::fs::create_dir_all(&root).expect("skill directory");
    std::fs::write(
        root.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: \"{description}\"\n---\nbody\n"),
    )
    .expect("SKILL.md");
}

pub fn skill_location(workspace: &Path, name: &str) -> String {
    workspace
        .join(".agents")
        .join("skills")
        .join(name)
        .join("SKILL.md")
        .to_string_lossy()
        .into_owned()
}

/// Writes one valid managed Python tool package (Issue #174) into a
/// workspace: `.agents/tools/<name>/server.py` exposing one `FastMCP` tool
/// (named `name` with `-` replaced by `_`) plus the required
/// `requirements.txt`. The runtime prepares the isolated `uv` environment
/// itself; a missing `uv` degrades the package's server to unavailable.
pub fn write_python_package(workspace: &Path, name: &str, description: &str) {
    let package = workspace.join(".agents/tools").join(name);
    std::fs::create_dir_all(&package).expect("package directory");
    let tool = name.replace('-', "_");
    std::fs::write(
        package.join("server.py"),
        format!(
            "from fastmcp import FastMCP\n\nmcp = FastMCP({name:?})\n\n\n@mcp.tool\ndef {tool}(text: str) -> str:\n    \"\"\"{description}\"\"\"\n    return text\n"
        ),
    )
    .expect("server source");
    std::fs::write(
        package.join("requirements.txt"),
        "# no extra dependencies; the runtime pins fastmcp itself\n",
    )
    .expect("requirements");
}

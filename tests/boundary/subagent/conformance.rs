use super::super::{common, support};

fn inspection_tempdir() -> std::io::Result<tempfile::TempDir> {
    // macOS TMPDIR can consume sockaddr_un's entire pathname budget before
    // the real product/Conversation/inspection suffix is appended.
    tempfile::Builder::new().prefix("rx-").tempdir_in("/tmp")
}

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use rustx::durable::ConversationStore;
use rustx::events::types::{RuntimeEvent, SubagentTerminalState};
use rustx::message::types::{
    ContentBlockIndex, InboundKind, MessageBlock, UserContentBlock, UserSource,
};
use rustx::model::ModelTimeoutPolicy;
use rustx::model::error::{ModelError, ModelErrorKind, ModelRetryDisposition};
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::runtime::conversation_runtime::{
    ConversationContextConfig, ConversationRuntime, RuntimeConversationConfig,
};
use rustx::runtime::identity::{AgentId, ConversationId, SubagentId, ToolCallId};
use rustx::runtime::types::{CancellationReason, SystemClock};
use rustx::runtime::{ManualMonotonicClock, MonotonicClock};
use rustx::tools::executor::ToolRegistry;
use support::fake::{FakeModel, FakeStep, FakeTool, fake_model};

use crate::runtime::cancellation::CancellationSignal;
use crate::runtime::inbound::ConversationInboundMailbox;
use crate::runtime::subagent::process::StagedChild;
use crate::runtime::subagent::{
    ResolvedSubagentSpec, SubagentAccepted, SubagentActivity, SubagentExecutionProfile,
    SubagentName, SubagentObserver, SubagentRegistry, SubagentRegistryConfig, SubagentSnapshot,
    SubagentSpawnPlan, SubagentStartOutcome, SubagentStartSpec, SubagentState,
};

mod interaction_read;
mod observation;
mod tool_inspection;

const LIVENESS: Duration = Duration::from_secs(30);

const INHERITED_RESPONSE_START_MS: u64 = 1_000;
const INHERITED_STREAM_IDLE_MS: u64 = 500;

fn inherited_policy() -> ModelTimeoutPolicy {
    ModelTimeoutPolicy::new(
        Duration::from_millis(INHERITED_RESPONSE_START_MS),
        Duration::from_millis(INHERITED_STREAM_IDLE_MS),
    )
}

fn inherited_tool_deadline_policy() -> rustx::tools::deadline::ToolExecutionDeadlinePolicy {
    rustx::tools::deadline::ToolExecutionDeadlinePolicy::new(
        Duration::from_secs(42),
        Some(Duration::from_secs(2)),
    )
}

fn transient_failure(message: &str, retry_after_ms: Option<u64>) -> ModelEvent {
    ModelEvent::Failed {
        error: ModelError {
            kind: ModelErrorKind::RateLimit,
            message: message.to_owned(),
            retry_disposition: ModelRetryDisposition::Transient,
            retry_after_ms,
            provider_code: Some("rate_limit_error".to_owned()),
            context_overflow: None,
            malformed_tool_proposal: None,
            timeout_phase: None,
            generation: None,
        },
    }
}

fn started() -> ModelEvent {
    ModelEvent::Started
}

fn text(text: &str) -> ModelEvent {
    ModelEvent::TextDelta {
        block_index: ContentBlockIndex::new(0),
        text: text.to_owned(),
    }
}

fn reasoning(text: &str) -> ModelEvent {
    ModelEvent::ReasoningDelta {
        block_index: ContentBlockIndex::new(0),
        text: text.to_owned(),
    }
}

fn completed() -> ModelEvent {
    ModelEvent::Completed {
        finish_reason: ModelFinishReason::Stop,
        usage: None,
    }
}

fn answer_script(answer: &str) -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(answer)),
        FakeStep::Emit(completed()),
    ]
}

struct ChildFixture {
    runtime: ConversationRuntime,
    host: rustx::runtime_client::RuntimeClientHost,
    model: Arc<FakeModel>,
    store: Arc<dyn ConversationStore>,
    clock: Arc<ManualMonotonicClock>,
}

async fn child_fixture(
    dir: &tempfile::TempDir,
    conversation_id: &ConversationId,
    scripts: Vec<Vec<FakeStep>>,
    tools: ToolRegistry,
    initial_messages: Vec<MessageBlock>,
) -> ChildFixture {
    child_fixture_at(
        dir,
        conversation_id,
        scripts,
        tools,
        initial_messages,
        dir.path().join("child-artifacts"),
    )
    .await
}

async fn child_fixture_at(
    dir: &tempfile::TempDir,
    conversation_id: &ConversationId,
    scripts: Vec<Vec<FakeStep>>,
    tools: ToolRegistry,
    initial_messages: Vec<MessageBlock>,
    artifacts_dir: std::path::PathBuf,
) -> ChildFixture {
    child_fixture_scoped_at(
        dir,
        conversation_id,
        scripts,
        tools,
        initial_messages,
        artifacts_dir,
        None,
    )
    .await
}

async fn child_fixture_with_activation(
    dir: &tempfile::TempDir,
    conversation_id: &ConversationId,
    scripts: Vec<Vec<FakeStep>>,
    tools: ToolRegistry,
    initial_messages: Vec<MessageBlock>,
    activation: SubagentId,
) -> ChildFixture {
    child_fixture_scoped_at(
        dir,
        conversation_id,
        scripts,
        tools,
        initial_messages,
        dir.path().join("child-artifacts"),
        Some(activation),
    )
    .await
}

async fn child_fixture_with_activation_for_approval(
    dir: &tempfile::TempDir,
    conversation_id: &ConversationId,
    scripts: Vec<Vec<FakeStep>>,
    tools: ToolRegistry,
    initial_messages: Vec<MessageBlock>,
    activation: SubagentId,
) -> ChildFixture {
    child_fixture_scoped_at_with_mode(
        dir,
        conversation_id,
        scripts,
        tools,
        initial_messages,
        dir.path().join("child-artifacts"),
        Some(activation),
        rustx::runtime::ApprovalMode::Plan,
    )
    .await
}

struct ChildFixtureStorage {
    artifacts: std::path::PathBuf,
    database: Option<std::path::PathBuf>,
}

impl From<std::path::PathBuf> for ChildFixtureStorage {
    fn from(artifacts: std::path::PathBuf) -> Self {
        Self {
            artifacts,
            database: None,
        }
    }
}

impl ChildFixtureStorage {
    fn session(plane: &ParentPlane, conversation: &ConversationId) -> Self {
        let plan = test_spawn_plan(&plane.runtime_root);
        let root = plan.product_root.root();
        Self {
            artifacts: rustx::runtime::subagent::child_conversation_allocation_path(
                root,
                &plan.session_id,
                conversation,
            ),
            database: Some(rustx::runtime::subagent::session_store_path(
                root,
                &plan.session_id,
            )),
        }
    }
}

async fn child_fixture_scoped_at(
    dir: &tempfile::TempDir,
    conversation_id: &ConversationId,
    scripts: Vec<Vec<FakeStep>>,
    tools: ToolRegistry,
    initial_messages: Vec<MessageBlock>,
    storage: impl Into<ChildFixtureStorage>,
    activation: Option<SubagentId>,
) -> ChildFixture {
    child_fixture_scoped_at_with_mode(
        dir,
        conversation_id,
        scripts,
        tools,
        initial_messages,
        storage,
        activation,
        rustx::runtime::ApprovalMode::FullAccess,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn child_fixture_scoped_at_with_mode(
    dir: &tempfile::TempDir,
    conversation_id: &ConversationId,
    scripts: Vec<Vec<FakeStep>>,
    tools: ToolRegistry,
    initial_messages: Vec<MessageBlock>,
    storage: impl Into<ChildFixtureStorage>,
    activation: Option<SubagentId>,
    approval_mode: rustx::runtime::ApprovalMode,
) -> ChildFixture {
    let workspace = dir.path().join("child-workspace");
    std::fs::create_dir_all(&workspace).expect("child workspace");
    let storage = storage.into();
    let mut config =
        rustx::tools::runtime::ConversationRuntimeConfig::new(&workspace, storage.artifacts)
            .with_extensions(rustx::extensions::NativeAgentExtensions::with_agent_status(
                rustx::context::AgentStatusConfig::default(),
            ));
    if let Some(path) = storage.database {
        std::fs::create_dir_all(path.parent().unwrap()).expect("Session directory");
        let store = rustx::durable::SqliteConversationStore::open(conversation_id.clone(), &path)
            .expect("child Conversation in the Session store");
        config.durable_binding = Some(rustx::durable::ConversationStoreBinding::new(Arc::new(
            store,
        )));
    }
    let tool_runtime = rustx::tools::runtime::ConversationToolRuntime::from_config(
        conversation_id.clone(),
        config,
    )
    .expect("child tool runtime");
    let capability = rustx::capabilities::CapabilityCoordinator::new(
        rustx::capabilities::CapabilityCoordinatorConfig {
            source_demand: rustx::capabilities::source::ToolSourceDemand::default(),
            conversation_id: conversation_id.clone(),
            workspace: tool_runtime.workspace().clone(),
            agent_activation: {
                let mut activation = rustx::capabilities::AgentActivation::default();
                activation.profile.tools = common::fixture_tool_selection(&tools);
                activation
            },
            base_tool_registry: Arc::new(tools),
            extension_tools: tool_runtime.extension_tool_plane(),
            skill_discovery: rustx::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: tool_runtime.environment().clone(),
            environment_store_root: dir.path().join("child-environments"),
        },
    )
    .expect("child capability coordinator");
    let candidate = capability.prepare_candidate().await.expect("candidate");
    capability.commit(candidate).expect("capability commit");
    let model = fake_model(scripts);
    let adapter: Arc<dyn rustx::model::ModelAdapter> = model.clone();
    let clock = Arc::new(ManualMonotonicClock::new());
    let runtime = ConversationRuntime::with_test_monotonic_clock(
        RuntimeConversationConfig {
            explicit_model: true,
            agent_id: AgentId::new("agent-child-138"),
            model: support::model::scripted_session_model(adapter),
            approval_mode,
            model_timeout_policy: inherited_policy(),
            tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
            context: ConversationContextConfig {
                status_clock: std::sync::Arc::new(rustx::context::SystemClock),
                estimator: Arc::new(rustx::context::DefaultTokenEstimator),
                status_engine: Some(rustx::context::AgentStatusEngine::default()),
            },
            tool_runtime: tool_runtime.clone(),
            capability: capability.clone(),
            resources: Arc::new(rustx::runtime::RuntimeResourceSnapshot::new(
                rustx::runtime::RuntimeResourceRevision::new(1),
                Vec::new(),
                None,
                rustx::context::ContextAssembly::new(),
                capability.current_snapshot(),
            )),
            clock: None,
            initial_messages,
            subagents: None,
            role: crate::runtime::conversation_runtime::ConversationRole::SubagentChild,
        },
        Arc::clone(&clock) as Arc<dyn MonotonicClock>,
    )
    .expect("child runtime composition");
    let config = rustx::runtime_client::RuntimeClientHostConfig {
        runtime: runtime.clone(),
        replay_limit: None,
    };
    let host = match activation {
        Some(activation) => {
            rustx::runtime_client::RuntimeClientHost::new_for_activation(config, activation)
        }
        None => rustx::runtime_client::RuntimeClientHost::new(config),
    }
    .expect("live child Runtime Client host");
    runtime.activate();
    let store = tool_runtime.durable_store();
    ChildFixture {
        runtime,
        host,
        model,
        store,
        clock,
    }
}

fn test_spawn_plan(runtime_root: &std::path::Path) -> SubagentSpawnPlan {
    SubagentSpawnPlan {
        session_id: crate::runtime::identity::SessionId::new(
            "ses_01900000-0000-7000-8000-000000000001",
        ),

        program: std::path::PathBuf::from("/nonexistent/rustx"),
        product_root: crate::runtime::local_storage::ProductRoot::create(runtime_root)
            .expect("product root"),
    }
}

fn resolved_child_spec(agent: &str) -> ResolvedSubagentSpec {
    ResolvedSubagentSpec {
        resource_sources: std::collections::BTreeSet::new(),
        environment: Vec::new(),
        generation: crate::runtime::identity::RuntimeResourceRevision::new(1),
        skill_roots: Vec::new(),

        selection: crate::runtime::agent_profile::FrozenAgentSelection::default(),
        agent: SubagentName::parse(agent).expect("canonical subagent name"),
        definition_digest: serde_json::from_value(serde_json::json!(
            "sha256:0000000000000000000000000000000000000000000000000000000000000000"
        ))
        .expect("definition digest"),
        instructions: "Issue 138 conformance child".to_owned(),
        model: rustx::model::frozen::test_frozen_model_spec(
            serde_json::from_value(serde_json::json!("local/model")).expect("model ref"),
        ),
        tools: Vec::new(),
        skills: Vec::new(),
        project_instructions: Vec::new(),
        materialization:
            rustx::runtime::subagent::resolver::ResolvedSubagentMaterialization::default(),
        extensions: rustx::extensions::NativeAgentExtensions::none(),
    }
}

fn child_ask_user_tools() -> ToolRegistry {
    let policy = rustx::tools::types::ToolInvocationPolicy::default();
    let definition = crate::tools::native::subagent_child_definition("ask_user_question", policy)
        .expect("ask_user_question is a child-plane capability");
    let mut tools = ToolRegistry::new();
    rustx::tools::native::register_subagent_child_tools(
        &mut tools,
        &[definition],
        rustx_types::tools::types::TerminalPolicy::Background,
    )
    .expect("explicit ask_user_question selection materializes");
    tools
}

fn child_approval_tools() -> (
    ToolRegistry,
    tokio::sync::watch::Receiver<Vec<rustx::tools::types::ToolInvocation>>,
    tokio::sync::watch::Receiver<bool>,
) {
    let definition = rustx::tools::types::ToolDefinition {
        output_schema: None,
        id: rustx::runtime::identity::ToolId::new("tool-approved"),
        name: "approved_tool".to_owned(),
        description: "a child tool that requires approval".to_owned(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {"target": {"type": "string"}},
            "required": ["target"],
            "additionalProperties": false
        })
        .into(),
        execution_policy: rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
        replay_policy: rustx::tools::types::ToolReplayPolicy::Never,
        origin: rustx::tools::types::ToolOrigin::Host {
            namespace: None,
            name: "approved_tool".into(),
        },
    };
    let tool = FakeTool::new(
        definition.clone(),
        support::fake::success_result("child approval tool ran"),
    );
    let calls = tool.calls();
    let started = tool.started();
    let mut tools = ToolRegistry::new();
    let mut registration =
        rustx::tools::executor::ToolRegistration::plain(definition, Arc::new(tool));
    registration.resource_permissions = Some(rustx::runtime::permission::ResourcePermissionSet {
        plan: rustx::runtime::permission::ResourcePermissionValue::Ask,
        ..Default::default()
    });
    tools.register_registration(registration).unwrap();
    (tools, calls, started)
}

#[derive(Debug, Default)]
struct WiredIdentities(std::sync::Mutex<std::collections::VecDeque<uuid::Uuid>>);
impl rustx::runtime::identity::UuidV7Generator for WiredIdentities {
    fn next_uuid(&self) -> uuid::Uuid {
        self.0
            .lock()
            .unwrap()
            .pop_front()
            .expect("the wired child supplies its independent Conversation identity")
    }
}

struct ParentPlane {
    identities: Arc<WiredIdentities>,
    registry: SubagentRegistry,
    store: Arc<dyn ConversationStore>,
    parent_agent_id: AgentId,
    runtime_root: std::path::PathBuf,
}

fn standalone_parent_plane(dir: &tempfile::TempDir, conversation: &str) -> ParentPlane {
    // Keep the canonical socket pathname within Unix sockaddr_un limits.
    // The fixture uses the same canonical authority as native composition.
    let product = rustx::runtime::local_storage::ProductRoot::create(&dir.path().join("p"))
        .expect("parent product root");
    let runtime_root = product.root().to_path_buf();
    let conversation_id = ConversationId::new(conversation);
    let store = Arc::new(
        rustx::durable::SqliteConversationStore::in_memory(conversation_id.clone())
            .expect("in-memory store"),
    );
    let mailbox = ConversationInboundMailbox::over_store(store.clone());
    let identities = Arc::new(WiredIdentities::default());
    let registry = SubagentRegistry::new(SubagentRegistryConfig {
        conversation_id,
        agent_id: AgentId::new("agent-parent-138"),
        mailbox,
        clock: Arc::new(SystemClock),
        monotonic_clock: Arc::new(rustx::runtime::ManualMonotonicClock::new()),
        spawn: test_spawn_plan(&runtime_root),
        workspace: {
            let workspace = dir.path().join("parent-workspace");
            std::fs::create_dir_all(&workspace).expect("parent workspace");
            workspace
        },
        max_active: 4,
    })
    .with_identity_generator(identities.clone());
    ParentPlane {
        identities,
        registry,
        store: store as Arc<dyn ConversationStore>,
        parent_agent_id: AgentId::new("agent-parent-138"),
        runtime_root,
    }
}

struct ParentRuntimePlane {
    plane: ParentPlane,
    runtime: ConversationRuntime,
    model: Arc<FakeModel>,
}

async fn parent_runtime_plane(
    dir: &tempfile::TempDir,
    conversation: &str,
    parent_scripts: Vec<Vec<FakeStep>>,
) -> ParentRuntimePlane {
    compose_parent_runtime_plane(
        dir,
        conversation,
        parent_scripts,
        false,
        false,
        None,
        crate::runtime::conversation_runtime::ConversationRole::Root,
    )
    .await
    .0
}

async fn parent_runtime_host_plane(
    dir: &tempfile::TempDir,
    conversation: &str,
    parent_scripts: Vec<Vec<FakeStep>>,
) -> (ParentRuntimePlane, rustx::runtime_client::RuntimeClientHost) {
    let (plane, host) = compose_parent_runtime_plane(
        dir,
        conversation,
        parent_scripts,
        true,
        false,
        None,
        crate::runtime::conversation_runtime::ConversationRole::Root,
    )
    .await;
    (plane, host.expect("the host plane composes the host"))
}

async fn parent_runtime_host_plane_for_activation(
    dir: &tempfile::TempDir,
    conversation: &str,
    parent_scripts: Vec<Vec<FakeStep>>,
    activation: SubagentId,
    role: crate::runtime::conversation_runtime::ConversationRole,
) -> (ParentRuntimePlane, rustx::runtime_client::RuntimeClientHost) {
    let (plane, host) = compose_parent_runtime_plane(
        dir,
        conversation,
        parent_scripts,
        true,
        false,
        Some(activation),
        role,
    )
    .await;
    (plane, host.expect("scoped host before activation"))
}

#[allow(clippy::too_many_lines)]
async fn compose_parent_runtime_plane(
    dir: &tempfile::TempDir,
    conversation: &str,
    parent_scripts: Vec<Vec<FakeStep>>,
    with_host: bool,
    with_goal: bool,
    activation: Option<SubagentId>,
    role: crate::runtime::conversation_runtime::ConversationRole,
) -> (
    ParentRuntimePlane,
    Option<rustx::runtime_client::RuntimeClientHost>,
) {
    let conversation_id = ConversationId::new(conversation);
    let workspace = dir.path().join("parent-workspace");
    std::fs::create_dir_all(&workspace).expect("parent workspace");
    let runtime_root = dir.path().join("parent-runtime");
    std::fs::create_dir_all(&runtime_root).expect("parent runtime root");
    let extensions = rustx::extensions::NativeAgentExtensions::with_agent_status(
        rustx::context::AgentStatusConfig::default(),
    );
    let extensions = if with_goal {
        extensions.and_goal()
    } else {
        extensions
    };
    let tool_runtime = rustx::tools::runtime::ConversationToolRuntime::from_config(
        conversation_id.clone(),
        rustx::tools::runtime::ConversationRuntimeConfig::new(
            &workspace,
            dir.path().join("parent-artifacts"),
        )
        .with_extensions(extensions),
    )
    .expect("parent tool runtime");
    let role_name = SubagentName::parse("conformance").unwrap();
    let capability = rustx::capabilities::CapabilityCoordinator::new(
        rustx::capabilities::CapabilityCoordinatorConfig {
            source_demand: rustx::capabilities::source::ToolSourceDemand::default(),
            conversation_id: conversation_id.clone(),
            workspace: tool_runtime.workspace().clone(),
            base_tool_registry: Arc::new(ToolRegistry::new()),
            extension_tools: tool_runtime.extension_tool_plane(),
            agent_activation: rustx::capabilities::AgentActivation {
                admitted_agents: [role_name.clone()].into(),
                profile: rustx::local_runtime::config::AgentProfileDocument {
                    agents: vec![role_name.clone()],
                    tools: serde_json::from_value(serde_json::json!({"native":{"goal":if with_goal {"code_mode"} else {"disabled"}}})).unwrap(),
                    ..Default::default()
                },
                ..Default::default()
            },
            skill_discovery: rustx::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: tool_runtime.environment().clone(),
            environment_store_root: dir.path().join("parent-environments"),
        },
    )
    .expect("parent capability coordinator");
    let candidate = capability.prepare_candidate().await.expect("candidate");
    capability.commit(candidate).expect("capability commit");
    let identities = Arc::new(WiredIdentities::default());
    let registry = SubagentRegistry::new(SubagentRegistryConfig {
        conversation_id,
        agent_id: AgentId::new("agent-parent-138"),
        mailbox: tool_runtime.mailbox(),
        clock: Arc::new(SystemClock),
        monotonic_clock: Arc::new(rustx::runtime::ManualMonotonicClock::new()),
        spawn: test_spawn_plan(&runtime_root),
        workspace: std::path::PathBuf::from(&workspace),
        max_active: 4,
    })
    .with_identity_generator(identities.clone());
    let model = fake_model(parent_scripts);
    let adapter: Arc<dyn rustx::model::ModelAdapter> = model.clone();
    let profile = crate::local_runtime::agent_resources::parse(
        "---\ndescription: Inspect a task\ncapabilities: []\n---\n\nReview",
    )
    .unwrap();
    let catalog = crate::runtime::subagent::AgentCatalog::new([
        crate::runtime::subagent::NamedAgentDefinition::new(
            role_name,
            profile.lower().unwrap(),
            "conformance.md".into(),
        )
        .unwrap(),
    ])
    .unwrap();
    let runtime_config = RuntimeConversationConfig {
        explicit_model: true,
        agent_id: AgentId::new("agent-parent-138"),
        model: support::model::scripted_session_model(adapter),
        approval_mode: rustx::runtime::ApprovalMode::FullAccess,
        model_timeout_policy: inherited_policy(),
        tool_deadline_policy: crate::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        context: ConversationContextConfig {
            status_clock: std::sync::Arc::new(rustx::context::SystemClock),
            estimator: Arc::new(rustx::context::DefaultTokenEstimator),
            status_engine: Some(rustx::context::AgentStatusEngine::default()),
        },
        tool_runtime: tool_runtime.clone(),
        capability: capability.clone(),
        resources: Arc::new(
            rustx::runtime::RuntimeResourceSnapshot::new(
                rustx::runtime::RuntimeResourceRevision::new(1),
                Vec::new(),
                None,
                rustx::context::ContextAssembly::new(),
                capability.current_snapshot(),
            )
            .with_subagent_catalog(catalog),
        ),
        clock: None,
        initial_messages: Vec::new(),
        subagents: Some(registry.clone()),
        role,
    };
    let runtime = if activation.is_some() {
        ConversationRuntime::with_test_monotonic_clock(
            runtime_config,
            Arc::new(ManualMonotonicClock::new()),
        )
    } else {
        ConversationRuntime::new(runtime_config)
    }
    .expect("parent runtime composition");
    let host = with_host.then(|| {
        let config = rustx::runtime_client::RuntimeClientHostConfig {
            runtime: runtime.clone(),
            replay_limit: None,
        };
        match activation {
            Some(activation) => {
                rustx::runtime_client::RuntimeClientHost::new_for_activation(config, activation)
            }
            None => rustx::runtime_client::RuntimeClientHost::new(config),
        }
        .expect("runtime client host composition")
    });
    runtime.activate();
    (
        ParentRuntimePlane {
            plane: ParentPlane {
                identities,
                registry,
                store: tool_runtime.durable_store(),
                parent_agent_id: AgentId::new("agent-parent-138"),
                runtime_root,
            },
            runtime,
            model,
        },
        host,
    )
}

struct WiredChild {
    accepted: SubagentAccepted,
    serve: tokio::task::JoinHandle<Result<(), rustx::local_runtime::subagent_child::ChildExit>>,
    stop_serve: tokio::sync::oneshot::Sender<()>,
    pid: u32,
}

#[derive(Clone, Copy)]
enum ObservationWiring {
    Live,
    /// Both directions dead from the start: the driver-side receiver
    /// observes an immediate EOF and every child-side activity write fails.
    /// Execution must be byte-identical to `Live` — observation loss is
    /// diagnostics-only.
    Broken,
}

async fn launch_wired_child(plane: &ParentPlane, child: &ChildFixture, task: &str) -> WiredChild {
    launch_wired_child_with_shell(plane, child, task, "true").await
}

async fn launch_wired_child_for_approval(
    plane: &ParentPlane,
    child: &ChildFixture,
    task: &str,
) -> WiredChild {
    launch_wired_child_full(
        plane,
        child,
        task,
        None,
        "true",
        ObservationWiring::Live,
        rustx::runtime::ApprovalMode::Plan,
    )
    .await
}

async fn launch_wired_child_with_shell(
    plane: &ParentPlane,
    child: &ChildFixture,
    task: &str,
    shell: &str,
) -> WiredChild {
    launch_wired_child_full(
        plane,
        child,
        task,
        None,
        shell,
        ObservationWiring::Live,
        rustx::runtime::ApprovalMode::FullAccess,
    )
    .await
}

async fn launch_wired_child_full(
    plane: &ParentPlane,
    child: &ChildFixture,
    task: &str,
    context: Option<&str>,
    shell: &str,
    observation_wiring: ObservationWiring,
    approval_mode: rustx::runtime::ApprovalMode,
) -> WiredChild {
    let (driver_end, child_end) = tokio::net::UnixStream::pair().expect("control pair");
    let (observation_driver_end, observation_child_end) = match observation_wiring {
        ObservationWiring::Live => tokio::net::UnixStream::pair().expect("observation pair"),
        ObservationWiring::Broken => {
            let (driver_end, dropped_child_end) =
                tokio::net::UnixStream::pair().expect("observation pair");
            drop(dropped_child_end);
            let (dropped_parent_end, child_end) =
                tokio::net::UnixStream::pair().expect("observation pair");
            drop(dropped_parent_end);
            (driver_end, child_end)
        }
    };
    let mut command = tokio::process::Command::new("sh");
    command
        .arg("-c")
        .arg(shell)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    command.process_group(0);
    let process = command.spawn().expect("scripted child process");
    let pid = process.id().expect("scripted child pid");
    let child_root = plane.runtime_root.join(format!("wired-child-{pid}"));
    std::fs::create_dir_all(&child_root).expect("child runtime root");
    plane.registry.push_staged_override(StagedChild::for_test(
        process,
        driver_end,
        observation_driver_end,
        child_root.clone(),
    ));
    plane.identities.0.lock().unwrap().push_back(
        uuid::Uuid::parse_str(
            child
                .runtime
                .conversation_id()
                .as_str()
                .strip_prefix("conv_")
                .unwrap(),
        )
        .unwrap(),
    );
    let prepared = plane
        .registry
        .prepare(
            &SubagentStartSpec {
                task_name: None,
                authority: crate::runtime::subagent::DurableAgentAuthority {
                    title: "Explore task".into(),
                    execution_policy: crate::runtime::subagent::InheritedExecutionPolicy::default(),
                    resolved: resolved_child_spec("conformance"),
                },
                admission: crate::runtime::subagent::ActivationAdmission {
                    attachments: Vec::new(),
                    task: task.into(),
                    context: context.map(Into::into),
                    origin: crate::runtime::subagent::AgentActivationOrigin::CreationTool {
                        delivery: None,
                        invocation_id: rustx_types::tools::types::ToolInvocationId::Agent {
                            call_id: ToolCallId::new("call-138"),
                        },
                    },
                    terminal: rustx::runtime::subagent::SubagentTerminalMode::Normal,
                    approval_mode,
                },
            },
            &CancellationSignal::new(),
        )
        .await
        .expect("child prepared");
    let accepted = match plane
        .registry
        .commit(prepared, &CancellationSignal::new())
        .await
        .expect("child commit")
    {
        SubagentStartOutcome::Accepted(accepted) => accepted,
        SubagentStartOutcome::RolledBack => panic!("no cancellation was requested"),
    };
    let parent_agent_id = plane.parent_agent_id.clone();
    let child_runtime = child.runtime.clone();
    let (stop_serve, stop_receiver) = tokio::sync::oneshot::channel();
    let serve = tokio::spawn(async move {
        let mut dispatcher = rustx::local_runtime::dispatcher::ChildControlDispatcher::start(
            child_end,
            observation_child_end,
        );
        let handle = dispatcher.handle();
        child_runtime.install_interaction_route(Arc::new(
            rustx::local_runtime::subagent_child::ChildInteractionRoute::new(handle.clone()),
        ));
        let result = tokio::select! {
            result = rustx::local_runtime::subagent_child::serve_child_delegation(
                &mut dispatcher,
                &handle,
                crate::local_runtime::subagent_child::ParentTask::fixture(parent_agent_id),
                &child_root,
                child_runtime,
                None,
            ) => result,
            _ = stop_receiver => Ok(()),
        };
        dispatcher.shutdown().await;
        result
    });
    WiredChild {
        accepted,
        serve,
        stop_serve,
        pid,
    }
}

async fn send_runtime_client_request<W>(
    writer: &mut W,
    request: rustx::runtime_client::RuntimeClientRequest,
) where
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut record = serde_json::to_vec(&request).expect("Runtime Client request JSON");
    record.push(b'\n');
    writer
        .write_all(&record)
        .await
        .expect("Runtime Client request transport");
}

type LiveInspectionLines = tokio::io::Lines<tokio::io::BufReader<tokio::net::unix::OwnedReadHalf>>;

async fn connect_live_inspection(
    path: &std::path::Path,
) -> (LiveInspectionLines, tokio::net::unix::OwnedWriteHalf) {
    let stream = tokio::net::UnixStream::connect(path)
        .await
        .expect("connect the child live inspection socket");
    let (reader, writer) = stream.into_split();
    (tokio::io::BufReader::new(reader).lines(), writer)
}

async fn live_inspection_call(
    lines: &mut LiveInspectionLines,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    request: rustx::runtime_client::RuntimeClientRequest,
) -> rustx::runtime_client::RuntimeClientResponse {
    send_runtime_client_request(writer, request).await;
    let line = tokio::time::timeout(LIVENESS, lines.next_line())
        .await
        .expect("live inspection response liveness")
        .expect("live inspection transport")
        .expect("live inspection response record");
    serde_json::from_str(&line).expect("live inspection response JSON")
}

fn attachment_checkpoint(
    attachment: &rustx::runtime_client::RuntimeAttachment,
) -> rustx::runtime_client::checkpoint::RuntimeClientCheckpoint {
    let response =
        attachment.handle_request(rustx::runtime_client::RuntimeClientRequest::CheckpointGet {
            id: rustx::runtime_client::RequestId::new(9_000_001),
        });
    let Some(rustx::runtime_client::RuntimeClientResult::Checkpoint { checkpoint }) =
        response.result
    else {
        panic!("bounded attachment checkpoint: {response:?}")
    };
    *checkpoint
}

async fn live_inspection_snapshot(
    lines: &mut LiveInspectionLines,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    id: u64,
) -> rustx::runtime_client::RuntimeClientSnapshot {
    let response = live_inspection_call(
        lines,
        writer,
        rustx::runtime_client::RuntimeClientRequest::CheckpointGet {
            id: rustx::runtime_client::RequestId::new(id),
        },
    )
    .await;
    let Some(rustx::runtime_client::RuntimeClientResult::Checkpoint { checkpoint }) =
        response.result
    else {
        panic!("live inspection returned an unexpected snapshot result: {response:?}");
    };
    checkpoint.snapshot
}

fn journal(store: &Arc<dyn ConversationStore>) -> Vec<RuntimeEvent> {
    let mut all = Vec::new();
    let mut cursor = None;
    loop {
        let page = store.read_events(cursor, 256).expect("event journal");
        if page.events.is_empty() {
            return all;
        }
        cursor = page.next_sequence;
        all.extend(page.events.into_iter().map(|envelope| envelope.event));
        if cursor.is_none() {
            return all;
        }
    }
}

async fn await_journal_fact(
    store: &Arc<dyn ConversationStore>,
    count: usize,
    predicate: impl Fn(&RuntimeEvent) -> bool,
    description: &str,
) -> Vec<RuntimeEvent> {
    tokio::time::timeout(LIVENESS, async {
        loop {
            let events = journal(store);
            if events.iter().filter(|event| predicate(event)).count() >= count {
                return events;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{description}: durable fact did not commit within liveness guard"))
}

fn count_events(events: &[RuntimeEvent], predicate: impl Fn(&RuntimeEvent) -> bool) -> usize {
    events.iter().filter(|event| predicate(event)).count()
}

async fn await_snapshot(
    plane: &ParentPlane,
    subagent_id: &SubagentId,
    predicate: impl Fn(&SubagentSnapshot) -> bool,
    description: &str,
) -> SubagentSnapshot {
    tokio::time::timeout(
        LIVENESS,
        plane.registry.wait_for_snapshot(subagent_id, predicate),
    )
    .await
    .unwrap_or_else(|_| {
        panic!("{description}: the snapshot projection did not arrive within liveness guard")
    })
    .expect("child record")
}

async fn await_root_interaction(
    attachment: &crate::runtime_client::RuntimeAttachment,
    subscription: &rustx::runtime_client::EventSubscription,
    predicate: impl Fn(&rustx::runtime::RoutedInteraction) -> bool,
    description: &str,
) -> rustx::runtime::RoutedInteraction {
    tokio::time::timeout(LIVENESS, async {
        loop {
            match subscription.next().await {
                rustx::runtime_client::EventDelivery::Event(event) => {
                    for fact in event.event.facts() {
                        if let rustx::runtime_client::RuntimeClientEvent::InteractionPending {
                            interaction,
                        } = fact
                        {
                            let routed = rustx::runtime::RoutedInteraction {
                                interaction: interaction.interaction.clone(),
                                source: interaction.source.clone(),
                                request: interaction_read::body(attachment, interaction).await,
                            };
                            if predicate(&routed) {
                                return routed;
                            }
                        }
                    }
                }
                rustx::runtime_client::EventDelivery::Unavailable { message } => {
                    panic!("observation source unavailable: {message}")
                }
                rustx::runtime_client::EventDelivery::ResyncRequired { .. } => {
                    panic!("{description}: root subscription requires an unexpected resync")
                }
                rustx::runtime_client::EventDelivery::Closed
                | rustx::runtime_client::EventDelivery::Exhausted => {
                    panic!("{description}: root interaction subscription closed")
                }
                rustx::runtime_client::EventDelivery::Pending => {
                    unreachable!("EventSubscription::next never returns Pending")
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{description}: routed interaction did not arrive"))
}

async fn await_root_interaction_removed(
    subscription: &rustx::runtime_client::EventSubscription,
    target: &rustx::runtime::InteractionRef,
    description: &str,
) {
    tokio::time::timeout(LIVENESS, async {
        loop {
            match subscription.next().await {
                rustx::runtime_client::EventDelivery::Event(event) => {
                    for fact in event.event.facts() {
                        if let rustx::runtime_client::RuntimeClientEvent::PendingHeadChanged {
                            owner,
                            cut,
                            head,
                        } = fact
                            && owner == "pending_children"
                            && cut.total == head.len() as u64
                            && head
                                .iter()
                                .all(|interaction| &interaction.interaction != target)
                        {
                            return;
                        }
                    }
                }
                rustx::runtime_client::EventDelivery::Unavailable { message } => {
                    panic!("observation source unavailable: {message}")
                }
                rustx::runtime_client::EventDelivery::ResyncRequired { .. } => {
                    panic!("{description}: root subscription requires an unexpected resync")
                }
                rustx::runtime_client::EventDelivery::Closed
                | rustx::runtime_client::EventDelivery::Exhausted => {
                    panic!("{description}: root interaction subscription closed")
                }
                rustx::runtime_client::EventDelivery::Pending => {
                    unreachable!("EventSubscription::next never returns Pending")
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{description}: interaction removal did not arrive"));
}

fn is_request_started(event: &RuntimeEvent) -> bool {
    matches!(event, RuntimeEvent::ModelRequestStarted { .. })
}

fn is_retry_scheduled(event: &RuntimeEvent) -> bool {
    matches!(event, RuntimeEvent::ModelRetryScheduled { .. })
}

fn terminal_publications(events: &[RuntimeEvent]) -> Vec<SubagentTerminalState> {
    events
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::SubagentTerminalPublished { state, .. } => Some(*state),
            _ => None,
        })
        .collect()
}

fn parent_pending_texts(plane: &ParentPlane) -> Vec<String> {
    plane
        .store
        .select_pending_batch()
        .expect("pending batch")
        .map_or_else(Vec::new, |batch| {
            batch
                .items
                .iter()
                .flat_map(|item| {
                    item.message.content.iter().filter_map(|block| match block {
                        UserContentBlock::Text(text) => Some(text.text.clone()),
                        _ => None,
                    })
                })
                .collect()
        })
}

fn assert_parent_terminal_publication(plane: &ParentPlane, answer: &str) {
    let batch = plane
        .store
        .select_pending_batch()
        .expect("pending batch")
        .expect("one pending batch");
    assert_eq!(batch.items.len(), 1, "one child report");
    let report = &batch.items[0];
    assert!(matches!(
        report.message.kind,
        InboundKind::Message | InboundKind::QueuedMessage
    ));
    let activation_id = report
        .message
        .id
        .as_str()
        .strip_prefix("subagent-")
        .expect("activation report prefix")
        .strip_suffix("-terminal")
        .expect("activation report suffix");
    assert_eq!(
        report.correlation,
        Some(format!("subagent-terminal:{activation_id}"))
    );
    assert!(
        matches!(report.message.source, UserSource::Agent { .. }),
        "the report is child-authored"
    );
    assert_eq!(
        parent_pending_texts(plane)[0],
        answer,
        "the report is byte-for-byte the child's final answer"
    );
}

fn child_canonical_messages(child: &ChildFixture) -> Vec<MessageBlock> {
    let head = child.store.load_head().expect("child head");
    child
        .store
        .load_messages(&head.active_message_ids)
        .expect("child messages")
}

async fn await_serve(
    serve: tokio::task::JoinHandle<Result<(), rustx::local_runtime::subagent_child::ChildExit>>,
) {
    tokio::time::timeout(LIVENESS, serve)
        .await
        .expect("child serve liveness")
        .expect("child serve task")
        .expect("child serve loop");
}

async fn park_child_in_retry_backoff(
    child: &ChildFixture,
    plane: &ParentPlane,
    task: &str,
) -> WiredChild {
    let wired = launch_wired_child(plane, child, task).await;
    await_journal_fact(
        &child.store,
        1,
        is_retry_scheduled,
        "the transient retry schedule commits before the backoff wait",
    )
    .await;
    wired
}

#[tokio::test]
async fn the_child_spec_carries_the_frozen_timeout_policy() {
    let dir = inspection_tempdir().expect("temp root");
    let plan = test_spawn_plan(&dir.path().join("runtime"));
    let subagent_id =
        rustx::runtime::identity::SubagentId::new("conv_95489284-1901-7da7-8093-8754fbb0517e");
    let physical_root = plan
        .allocate_child_runtime_root(&ConversationId::generate(), &CancellationSignal::new())
        .await
        .expect("physical child root");
    let workspace_path = dir.path().join("parent-workspace");
    std::fs::create_dir_all(&workspace_path).expect("parent workspace");
    let spec = plan.child_spec(
        &subagent_id,
        &ConversationId::new("conv_95489284-1901-7da7-8093-8754fbb0517e"),
        &AgentId::new("agent-child"),
        &AgentId::new("agent-parent"),
        &resolved_child_spec("conformance"),
        rustx::runtime::ApprovalMode::Plan,
        rustx::runtime::subagent::InheritedExecutionPolicy {
            model_timeout: inherited_policy(),
            tool_deadline: inherited_tool_deadline_policy(),
        },
        &physical_root,
        &workspace_path,
        &rustx::runtime::subagent::SubagentTerminalMode::Normal,
    );
    assert_eq!(spec.model_timeout_policy, inherited_policy());
    assert_ne!(
        spec.model_timeout_policy,
        ModelTimeoutPolicy::default(),
        "the test policy is distinctive: a default-policy regression is observable"
    );
    assert_eq!(
        spec.tool_deadline_policy,
        inherited_tool_deadline_policy(),
        "the frozen Issue #204 execution-liveness policy crosses the child spec"
    );
    assert_ne!(
        spec.tool_deadline_policy,
        rustx::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        "the test policy is distinctive: a default-policy regression is observable"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tool_free_child_receives_the_final_instruction_after_wire_staging() {
    let dir = inspection_tempdir().unwrap();
    let plane = standalone_parent_plane(&dir, "conv_8922ca62-7b5e-701f-ba4e-201ed534db9e");
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_c959e31c-c2f7-79e0-81c4-69631cbd39ee"),
        vec![answer_script("done")],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let task = format!(
        "{}\nReturn the last six digits 123456",
        "t".repeat(40 * 1024)
    );

    let wired = launch_wired_child_full(
        &plane,
        &child,
        &task,
        None,
        "true",
        ObservationWiring::Live,
        rustx::runtime::ApprovalMode::FullAccess,
    )
    .await;
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .unwrap();
    assert_eq!(settled.state, SubagentState::Succeeded);
    await_serve(wired.serve).await;
    let texts = child_parent_authored_texts(&child);
    let [message] = texts.as_slice() else {
        panic!("expected one delegation")
    };
    let requests = child.model.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(message, &task);
    assert!(requests[0].messages.iter().any(|input| matches!(input,
        rustx::model::input::ModelInputMessage::Canonical(MessageBlock::User(user))
        if user.content.iter().any(|content| matches!(content, UserContentBlock::Text(text) if text.text == task))
    )));
    child.runtime.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn long_delegation_survives_reap_in_child_history_and_the_frozen_request() {
    let dir = inspection_tempdir().unwrap();
    let plane = standalone_parent_plane(&dir, "conv_8922ca62-7b5e-701f-ba4e-201ed534db9e");
    let mut tools = ToolRegistry::new();
    let read = crate::tools::native::subagent_child_definition(
        "read",
        crate::tools::types::ToolInvocationPolicy::default(),
    )
    .unwrap();
    crate::tools::native::register_subagent_child_tools(
        &mut tools,
        &[read],
        rustx_types::tools::types::TerminalPolicy::Background,
    )
    .unwrap();
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_c959e31c-c2f7-79e0-81c4-69631cbd39ee"),
        vec![answer_script("done")],
        tools,
        Vec::new(),
    )
    .await;
    let task = format!("  {}🚀\r\n", "t".repeat(32 * 1024));
    let context = format!("{}材料\n", "c".repeat(64 * 1024));
    let wired = launch_wired_child_full(
        &plane,
        &child,
        &task,
        Some(&context),
        "true",
        ObservationWiring::Live,
        rustx::runtime::ApprovalMode::FullAccess,
    )
    .await;
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .unwrap();
    assert_eq!(settled.state, SubagentState::Succeeded);
    await_serve(wired.serve).await;
    let texts = child_parent_authored_texts(&child);
    let [message] = texts.as_slice() else {
        panic!("expected one delegation")
    };
    let requests = child.model.requests();
    assert_eq!(requests.len(), 1);
    let mut paths = message.split("Read from ").skip(1);
    for expected in [&context, &task] {
        let mut path = paths
            .next()
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_owned();
        assert!(requests[0].messages.iter().any(|input| matches!(input,
            rustx::model::input::ModelInputMessage::Canonical(MessageBlock::User(user))
                if user.content.iter().any(|content| matches!(content, UserContentBlock::Text(text) if text.text.contains(&path)))
        )));
        let mut remaining = expected.as_str();
        loop {
            let page = crate::tools::text_input::read_page(
                child.runtime.tool_runtime().artifacts(),
                &path,
            )
            .unwrap();
            if let Some((text, next)) = page.rsplit_once("\n[Continue with read path ") {
                remaining = remaining.strip_prefix(text).unwrap();
                path = next.strip_suffix(']').unwrap().to_owned();
            } else {
                assert_eq!(page, remaining);
                break;
            }
        }
    }
    assert!(paths.next().is_none());
    child.runtime.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_transient_retries_settle_one_parent_success() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_8922ca62-7b5e-701f-ba4e-201ed534db9e");
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_c959e31c-c2f7-79e0-81c4-69631cbd39ee"),
        vec![
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(transient_failure("R0 boom", Some(0))),
            ],
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(transient_failure("R1 boom", Some(0))),
            ],
            answer_script("CHILD-FINAL-ANSWER"),
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect the workspace").await;

    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(settled.detail, None);
    assert!(
        !serde_json::to_string(&settled)
            .expect("snapshot serializes")
            .contains("CHILD-FINAL-ANSWER"),
        "no success content in the serialized snapshot"
    );
    await_serve(wired.serve).await;

    assert_eq!(child.model.requests().len(), 3, "R0, R1, R2 all ran");
    let child_events = journal(&child.store);
    assert_eq!(count_events(&child_events, is_request_started), 3);
    assert_eq!(count_events(&child_events, is_retry_scheduled), 2);

    let parent_events = journal(&plane.store);
    assert_eq!(count_events(&parent_events, is_request_started), 0);
    assert_eq!(count_events(&parent_events, is_retry_scheduled), 0);
    assert_eq!(
        terminal_publications(&parent_events),
        vec![SubagentTerminalState::Succeeded],
        "any number of internal retries still publishes exactly one terminal"
    );
    assert_parent_terminal_publication(&plane, "CHILD-FINAL-ANSWER");
    let batch = plane
        .store
        .select_pending_batch()
        .expect("pending")
        .expect("one batch");
    assert_eq!(batch.items.len(), 1);
    assert!(matches!(
        batch.items[0].message.source,
        UserSource::Agent { ref agent_id } if *agent_id == wired.accepted.child_agent_id
    ));
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_attempt_publication_stays_child_local() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_d621af25-1566-7bbb-91e3-ab2733eda977");
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_80c7f635-217b-7732-8a24-6f582cb74379"),
        vec![
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(text("PARTIAL-LEAK")),
                FakeStep::Emit(transient_failure("mid-stream loss", Some(0))),
            ],
            answer_script("FINAL-ANSWER"),
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;

    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(settled.detail, None);
    assert!(
        !serde_json::to_string(&settled)
            .expect("snapshot serializes")
            .contains("FINAL-ANSWER"),
        "no success content in the serialized snapshot"
    );
    await_serve(wired.serve).await;

    let child_texts: Vec<_> = child_canonical_messages(&child)
        .iter()
        .filter_map(|message| match message {
            MessageBlock::Assistant(assistant) => Some((
                assistant.aborted,
                assistant
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        rustx::message::types::AssistantContentBlock::Text(text) => {
                            Some(text.text.as_str())
                        }
                        _ => None,
                    })
                    .collect::<String>(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        child_texts,
        [
            (true, "PARTIAL-LEAK".into()),
            (false, "FINAL-ANSWER".into())
        ]
    );

    assert_parent_terminal_publication(&plane, "FINAL-ANSWER");
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_exhaustion_publishes_one_bounded_failure_without_child_content() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_8ba92ecd-5003-7efa-a870-61822bc44c39");
    let failing_script = || {
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(reasoning("CHILD-SECRET-REASONING")),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(1),
                text: "CHILD-PARTIAL-SECRET".to_owned(),
            }),
            FakeStep::Emit(ModelEvent::ToolCallStarted {
                block_index: ContentBlockIndex::new(2),
                call: rustx::tools::types::ToolCallStart {
                    id: ToolCallId::new("call-secret"),
                    tool_id: rustx::runtime::identity::ToolId::new("tool-secret"),
                    name: "secret".to_owned(),
                },
            }),
            FakeStep::Emit(ModelEvent::ToolCallArgumentsDelta {
                block_index: ContentBlockIndex::new(2),
                call_id: ToolCallId::new("call-secret"),
                arguments_delta: "{\"secret\":\"CHILD-SECRET-ARGS\"}".to_owned(),
            }),
            FakeStep::Emit(transient_failure("budget food", Some(0))),
        ]
    };
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_a0d3e5e0-480f-7c20-8bf9-5b3a9787769b"),
        vec![
            failing_script(),
            failing_script(),
            failing_script(),
            failing_script(),
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;

    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Failed);
    await_serve(wired.serve).await;

    assert_eq!(child.model.requests().len(), 4);
    let child_events = journal(&child.store);
    assert_eq!(count_events(&child_events, is_request_started), 4);
    assert_eq!(count_events(&child_events, is_retry_scheduled), 3);

    let parent_events = journal(&plane.store);
    assert_eq!(count_events(&parent_events, is_request_started), 0);
    assert_eq!(count_events(&parent_events, is_retry_scheduled), 0);
    assert_eq!(
        terminal_publications(&parent_events),
        vec![SubagentTerminalState::Failed]
    );
    let texts = parent_pending_texts(&plane);
    assert_eq!(texts.len(), 1, "exactly one parent-facing notice");
    let notice = &texts[0];
    assert!(
        notice.contains("failed"),
        "bounded failure notice: {notice}"
    );
    for secret in [
        "CHILD-PARTIAL-SECRET",
        "CHILD-SECRET-REASONING",
        "CHILD-SECRET-ARGS",
    ] {
        assert!(
            !notice.contains(secret),
            "failed-attempt content is structurally unavailable to the parent: {notice}"
        );
        assert!(
            !settled
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains(secret),
            "the registry detail carries no child publication content"
        );
    }
    let batch = plane
        .store
        .select_pending_batch()
        .expect("pending")
        .expect("one batch");
    assert!(matches!(batch.items[0].message.source, UserSource::Runtime));
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_carryover_never_enters_parent_conversation_or_requests() {
    let dir = inspection_tempdir().expect("temp root");
    let parent = parent_runtime_plane(
        &dir,
        "conv_37a1028a-6a51-70ac-b030-34bfd2f0b06c",
        vec![answer_script("PARENT-FINAL-TURN")],
    )
    .await;
    let failing_script = || {
        vec![
            FakeStep::Emit(started()),
            FakeStep::Emit(reasoning("CHILD-SECRET-REASONING")),
            FakeStep::Emit(ModelEvent::TextDelta {
                block_index: ContentBlockIndex::new(1),
                text: "CHILD-PARTIAL-SECRET".to_owned(),
            }),
            FakeStep::Emit(transient_failure("budget food", Some(0))),
        ]
    };
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_f1a8467a-1235-7538-8915-c9ae04d931fb"),
        vec![
            failing_script(),
            failing_script(),
            failing_script(),
            failing_script(),
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&parent.plane, &child, "inspect").await;

    let settled = parent
        .plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Failed);
    await_serve(wired.serve).await;
    assert_eq!(
        child.model.requests().len(),
        4,
        "the child exhausted its ordinary transient budget"
    );

    await_journal_fact(
        &parent.plane.store,
        1,
        |event| matches!(event, RuntimeEvent::AttemptCompleted { .. }),
        "the parent consumes the terminal notice in an ordinary turn",
    )
    .await;

    let requests = parent.model.requests();
    assert!(
        !requests.is_empty(),
        "the parent really called its model for the continuation"
    );
    for request in &requests {
        let serialized = serde_json::to_string(request).expect("request json");
        for secret in ["CHILD-PARTIAL-SECRET", "CHILD-SECRET-REASONING"] {
            assert!(
                !serialized.contains(secret),
                "child unresolved output is not model-visible in the parent: {serialized}"
            );
        }
    }
    assert_eq!(
        terminal_publications(&journal(&parent.plane.store)),
        vec![SubagentTerminalState::Failed]
    );
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
    parent
        .runtime
        .shutdown()
        .await
        .expect("parent runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parent_cancellation_during_retry_backoff_cancels_the_child() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_1be6c606-ae2d-7802-bc3d-3b9342b12ca3");
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_c7a1038c-e276-7ee2-80f8-ce547012a4f9"),
        vec![
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(transient_failure("R0 boom", None)),
            ],
            answer_script("NEVER-REACHED"),
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = park_child_in_retry_backoff(&child, &plane, "inspect").await;

    let cancelling = plane
        .registry
        .cancel(
            &wired.accepted.subagent_id,
            CancellationReason::UserRequested,
        )
        .expect("known child");
    assert_eq!(cancelling.state, SubagentState::Cancelling);

    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Cancelled);
    assert!(
        settled
            .detail
            .as_deref()
            .expect("cancellation detail")
            .contains("requested by the user"),
        "the user-requested cause is preserved: {:?}",
        settled.detail
    );
    await_serve(wired.serve).await;

    assert_eq!(child.model.requests().len(), 1);
    let child_events = journal(&child.store);
    assert_eq!(count_events(&child_events, is_request_started), 1);
    assert_eq!(count_events(&child_events, is_retry_scheduled), 1);
    assert_eq!(
        count_events(&child_events, |event| matches!(
            event,
            RuntimeEvent::AttemptCancelled {
                reason: CancellationReason::UserRequested,
                ..
            }
        )),
        1,
        "the child settles AttemptCancelled through its ordinary authority"
    );
    assert_eq!(
        terminal_publications(&journal(&plane.store)),
        vec![SubagentTerminalState::Cancelled]
    );
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parent_runtime_drain_during_child_retry_backoff_reaches_quiescence() {
    let dir = inspection_tempdir().expect("temp root");
    let parent = parent_runtime_plane(
        &dir,
        "conv_091b2630-19f7-79a9-a87e-b02de2aace1a",
        Vec::new(),
    )
    .await;
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_80b51d1b-769b-7a72-823e-20b526bf3f07"),
        vec![
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(transient_failure("R0 boom", None)),
            ],
            answer_script("NEVER-REACHED"),
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = park_child_in_retry_backoff(&child, &parent.plane, "inspect").await;

    tokio::time::timeout(LIVENESS, parent.runtime.shutdown())
        .await
        .expect("drain reaches quiescence while the child sleeps in backoff")
        .expect("drain succeeds");

    let settled = parent
        .plane
        .registry
        .snapshot(&wired.accepted.subagent_id)
        .expect("child record");
    assert_eq!(settled.state, SubagentState::Cancelled);
    assert!(
        settled
            .detail
            .as_deref()
            .expect("cancellation detail")
            .contains("the runtime is shutting down"),
        "RuntimeShutdown provenance is preserved end to end: {:?}",
        settled.detail
    );
    await_serve(wired.serve).await;

    assert_eq!(child.model.requests().len(), 1, "no next provider request");
    let child_events = journal(&child.store);
    assert_eq!(count_events(&child_events, is_request_started), 1);
    assert_eq!(
        count_events(&child_events, |event| matches!(
            event,
            RuntimeEvent::AttemptCancelled { .. }
        )),
        1
    );
    assert_eq!(
        count_events(&child_events, |event| matches!(
            event,
            RuntimeEvent::AttemptCancelled {
                reason: CancellationReason::RuntimeShutdown,
                ..
            }
        )),
        1,
        "the child's durable cancellation provenance is RuntimeShutdown"
    );
    assert_eq!(
        terminal_publications(&journal(&parent.plane.store)),
        vec![SubagentTerminalState::Cancelled],
        "drain publishes exactly one terminal"
    );
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_process_loss_during_backoff_is_terminal_and_never_relaunched() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_4e3cd5bc-80e4-750c-8369-e65ca9ce7564");
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_5719a626-fa3f-7543-8aa4-81d528c5de6c"),
        vec![
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(transient_failure("R0 boom", None)),
            ],
            answer_script("NEVER-REACHED"),
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child_with_shell(&plane, &child, "inspect", "exec sleep 60").await;
    await_journal_fact(
        &child.store,
        1,
        is_retry_scheduled,
        "the child is in retry backoff when the process dies",
    )
    .await;

    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(wired.pid).expect("pid fits")),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("SIGKILL the scripted child process");
    wired
        .stop_serve
        .send(())
        .expect("stop the scripted child control loop");
    tokio::time::timeout(LIVENESS, wired.serve)
        .await
        .expect("child control loop shutdown")
        .expect("child control loop task")
        .expect("child control loop result");

    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Interrupted);
    let detail = settled.detail.expect("bounded interruption detail");
    assert!(
        detail.contains("exited without a terminal result"),
        "the physical outcome is classified as Interrupted, not a retry: {detail}"
    );
    let parent_events = journal(&plane.store);
    assert_eq!(count_events(&parent_events, is_request_started), 0);
    assert_eq!(count_events(&parent_events, is_retry_scheduled), 0);
    assert_eq!(
        terminal_publications(&parent_events),
        vec![SubagentTerminalState::Interrupted],
        "one interruption terminal, fail-closed"
    );
    let notices = parent_pending_texts(&plane);
    assert_eq!(
        notices.len(),
        1,
        "exactly one parent-facing interruption notice"
    );
    assert!(
        notices[0].contains("interrupted") && notices[0].contains("unknown"),
        "the notice communicates unknown outcome without claiming model failure: {}",
        notices[0]
    );
    assert_eq!(plane.registry.all_snapshots().len(), 1);
    let child_events = journal(&child.store);
    assert_eq!(count_events(&child_events, is_request_started), 1);
    assert_eq!(count_events(&child_events, is_retry_scheduled), 1);
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_after_terminalization_cannot_rewrite_the_result() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_a08991e8-0c1d-70a5-9ecd-5459da30726e");
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_ff830f2c-8ce1-7fba-817f-264b6719596d"),
        vec![answer_script("LATE-CANCEL-ANSWER")],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(settled.detail, None);
    await_serve(wired.serve).await;

    let after_cancel = plane
        .registry
        .cancel(
            &wired.accepted.subagent_id,
            CancellationReason::UserRequested,
        )
        .expect("known child");
    assert_eq!(after_cancel.state, SubagentState::Succeeded);
    assert_eq!(after_cancel.detail, None);
    plane
        .registry
        .cancel_all(CancellationReason::RuntimeShutdown);
    let after_drain = plane
        .registry
        .snapshot(&wired.accepted.subagent_id)
        .expect("child record");
    assert_eq!(after_drain.state, SubagentState::Succeeded);
    assert_eq!(after_drain.detail, None);
    assert_eq!(
        terminal_publications(&journal(&plane.store)),
        vec![SubagentTerminalState::Succeeded],
        "the committed terminal is never rewritten"
    );
    assert_parent_terminal_publication(&plane, "LATE-CANCEL-ANSWER");
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_and_drain_have_exactly_one_winning_cause() {
    for (user_first, expected_detail) in [
        (true, "requested by the user"),
        (false, "the runtime is shutting down"),
    ] {
        let dir = inspection_tempdir().expect("temp root");
        let plane = standalone_parent_plane(&dir, "conv_987b5a05-95b6-754e-980e-50721bd7ca4e");
        let child = child_fixture(
            &dir,
            &ConversationId::new("conv_9e335f9d-1b62-7821-8682-0a25bbbd186b"),
            vec![
                vec![
                    FakeStep::Emit(started()),
                    FakeStep::Emit(transient_failure("R0 boom", None)),
                ],
                answer_script("NEVER-REACHED"),
            ],
            ToolRegistry::new(),
            Vec::new(),
        )
        .await;
        let wired = park_child_in_retry_backoff(&child, &plane, "inspect").await;

        if user_first {
            let _ = plane.registry.cancel(
                &wired.accepted.subagent_id,
                CancellationReason::UserRequested,
            );
            plane
                .registry
                .cancel_all(CancellationReason::RuntimeShutdown);
        } else {
            plane
                .registry
                .cancel_all(CancellationReason::RuntimeShutdown);
            let _ = plane.registry.cancel(
                &wired.accepted.subagent_id,
                CancellationReason::UserRequested,
            );
        }
        let settled = plane
            .registry
            .wait_until_settled(&wired.accepted.subagent_id)
            .await
            .expect("child settles");
        assert_eq!(settled.state, SubagentState::Cancelled);
        assert!(
            settled
                .detail
                .as_deref()
                .expect("cancellation detail")
                .contains(expected_detail),
            "the first committed cause wins and is never rewritten: {:?}",
            settled.detail
        );
        await_serve(wired.serve).await;
        let child_events = journal(&child.store);
        let expected_reason = if user_first {
            CancellationReason::UserRequested
        } else {
            CancellationReason::RuntimeShutdown
        };
        assert_eq!(
            count_events(&child_events, |event| matches!(
                event,
                RuntimeEvent::AttemptCancelled { reason, .. } if *reason == expected_reason
            )),
            1,
            "the child journal records the same first-winner reason as the parent"
        );
        assert_eq!(
            count_events(&child_events, |event| matches!(
                event,
                RuntimeEvent::AttemptCancelled { .. }
            )),
            1,
            "the child settles exactly once"
        );
        assert_eq!(
            terminal_publications(&journal(&plane.store)),
            vec![SubagentTerminalState::Cancelled],
            "one terminal with one cause"
        );
        child
            .runtime
            .shutdown()
            .await
            .expect("child runtime drains");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_is_activity_never_lifecycle() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_de69a5cb-e55e-7819-a41e-aa728d5f6b9b");
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_6710f869-54b5-70c7-8a80-a7e217a3e50f"),
        vec![
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(transient_failure("R0 boom", None)),
            ],
            answer_script("NEVER-REACHED"),
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = park_child_in_retry_backoff(&child, &plane, "inspect").await;

    let snapshot = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::RetryingModel { .. }
            )
        },
        "the retry activity projection reaches the parent read model",
    )
    .await;
    match snapshot.state {
        SubagentState::Running => {}
        SubagentState::Stopping
        | SubagentState::Cancelling
        | SubagentState::PublishingTerminal
        | SubagentState::Succeeded
        | SubagentState::Failed
        | SubagentState::TimedOut
        | SubagentState::LimitExceeded
        | SubagentState::Cancelled => {
            panic!("a child in retry backoff is Running: {:?}", snapshot.state)
        }
        SubagentState::Interrupted => {
            panic!(
                "a child in retry backoff cannot be interrupted: {:?}",
                snapshot.state
            )
        }
    }
    assert_eq!(
        snapshot.observation.activity,
        crate::runtime::subagent::SubagentActivity::RetryingModel { retry: 1 },
        "the scheduled retry is visible as activity with its ordinal"
    );
    assert_eq!(
        snapshot.observation.counters.model_retries, 1,
        "the retry counter advanced with the schedule"
    );
    assert!(snapshot.detail.is_none(), "no retry detail is projected");

    let parent_events = journal(&plane.store);
    assert_eq!(count_events(&parent_events, is_request_started), 0);
    assert_eq!(count_events(&parent_events, is_retry_scheduled), 0);
    assert_eq!(
        count_events(&parent_events, |event| matches!(
            event,
            RuntimeEvent::SubagentOwnershipCommitted { .. }
        )),
        1,
        "the ownership fact is the only parent-visible state so far"
    );

    let _ = plane.registry.cancel(
        &wired.accepted.subagent_id,
        CancellationReason::UserRequested,
    );
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Cancelled);
    await_serve(wired.serve).await;
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

fn tool_call_request(call: &support::fake::ScriptedCall) -> Vec<FakeStep> {
    let mut steps = vec![FakeStep::Emit(started())];
    steps.extend(
        support::fake::tool_call_events(0, call)
            .into_iter()
            .map(FakeStep::Emit),
    );
    steps.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    steps
}

fn ask_user_arguments(question: &str) -> serde_json::Value {
    serde_json::json!({
        "questions": [{
            "id": "target",
            "question": question,
            "header": "Target",
            "options": [
                {"label": "staging", "description": "Use the safe staging environment."},
                {"label": "production", "description": "Use the live environment."}
            ]
        }]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_questionnaire_routes_through_root_without_parent_mediation() {
    let dir = inspection_tempdir().expect("temp root");
    let (parent, host) = parent_runtime_host_plane(
        &dir,
        "conv_c27650cf-7376-753e-95af-c493e2de043f",
        Vec::new(),
    )
    .await;
    let (attachment, initialized) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("root Runtime Client attaches");
    let cursor = match initialized {
        rustx::runtime_client::RuntimeClientResult::Initialized { .. } => {
            attachment_checkpoint(&attachment).cursor
        }
        other => panic!("root attach result: {other:?}"),
    };
    let subscription = attachment
        .subscribe_events(cursor)
        .expect("root event subscription");
    let question = "Which deployment target should the child use?";
    let child = child_fixture_with_activation(
        &dir,
        &ConversationId::new("conv_e6395e9e-2b15-7991-809f-bc3eaa72d0bf"),
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-ask-user",
                tool_id: "tool-ask-user",
                name: "ask_user_question",
                arguments: ask_user_arguments(question),
            }),
            answer_script("CHILD-ASK-USER-CONTINUED"),
        ],
        child_ask_user_tools(),
        Vec::new(),
        SubagentId::for_conversation(parent.plane.store.conversation_id(), 1),
    )
    .await;
    assert!(
        child
            .runtime
            .capability()
            .current_snapshot()
            .tool_registry()
            .names()
            .contains(&"ask_user_question"),
        "the explicit child capability is active"
    );
    assert!(
        *parent
            .plane
            .registry
            .interaction_provider_receiver()
            .borrow(),
        "the attached root client enables the child provider"
    );
    let wired = launch_wired_child(&parent.plane, &child, "choose a deployment target").await;
    let _inspection = interaction_read::bind(&parent.plane, &child, &wired);

    let routed = await_root_interaction(
        &attachment,
        &subscription,
        |interaction| {
            matches!(
                &interaction.request.kind,
                rustx::runtime::InteractionKind::Questionnaire { .. }
            )
        },
        "the child questionnaire",
    )
    .await;
    assert!(matches!(
        &routed.source,
        rustx::runtime::InteractionSource::Subagent {
            subagent_id,
            child_conversation_id,
            ..
        } if subagent_id.as_str() == wired.accepted.subagent_id.as_str()
            && *child_conversation_id == ConversationId::new("conv_e6395e9e-2b15-7991-809f-bc3eaa72d0bf")
    ));
    assert_eq!(routed.interaction, routed.request.interaction_ref());

    let response = rustx::runtime::InteractionResponse::Questionnaire {
        response: rustx::runtime::QuestionnaireResponse::Submitted(
            rustx::runtime::QuestionnaireSubmission {
                answers: vec![rustx::runtime::QuestionnaireAnswerEntry {
                    question_index: 0,
                    answer: rustx::runtime::QuestionnaireAnswer::Option(
                        rustx::runtime::OptionAnswer { option_index: 0 },
                    ),
                }],
            },
        ),
    };
    let response_result = attachment
        .handle_request_async(
            rustx::runtime_client::RuntimeClientRequest::InteractionRespond {
                id: rustx::runtime_client::RequestId::new(184),
                interaction: routed.interaction.clone(),
                response,
            },
        )
        .await;
    assert!(matches!(
        response_result.result,
        Some(rustx::runtime_client::RuntimeClientResult::InteractionResponseAccepted {
            interaction
        }) if interaction == routed.interaction
    ));

    await_journal_fact(
        &child.store,
        1,
        |event| {
            matches!(
                event,
                RuntimeEvent::InteractionSettled {
                    settlement: rustx::events::interaction::InteractionSettlement::QuestionnaireSubmitted { .. },
                    ..
                }
            )
        },
        "the child questionnaire settlement",
    )
    .await;
    let settled = parent
        .plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    await_serve(wired.serve).await;

    let child_wire = serde_json::to_string(&child_canonical_messages(&child)).expect("child JSON");
    assert!(
        child_wire.contains(question),
        "the question stays in child history"
    );
    assert!(
        child_wire.contains("staging"),
        "the answer stays in child history"
    );
    let child_requests = child.model.requests();
    assert!(
        child_requests.len() >= 2,
        "the child model receives a post-tool turn"
    );
    assert!(
        serde_json::to_string(&child_requests[1])
            .expect("child follow-up request JSON")
            .contains("staging"),
        "the child model observes its own ask_user_question ToolResult"
    );

    await_journal_fact(
        &parent.plane.store,
        1,
        |event| matches!(event, RuntimeEvent::InboundTurnAdopted { .. }),
        "the parent adopts the child terminal notice",
    )
    .await;

    let parent_wire = serde_json::to_string(&journal(&parent.plane.store)).expect("parent JSON");
    assert!(!parent_wire.contains(question));
    assert!(!parent_wire.contains("staging"));
    assert!(
        parent
            .plane
            .store
            .select_pending_batch()
            .expect("parent pending batch")
            .is_none(),
        "the parent does not receive a child questionnaire result"
    );
    let (root_snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("root projection");
    assert_eq!(
        root_snapshot.pending_interactions,
        [] as [crate::observation::interaction::RuntimeClientInteractionHeader; 0]
    );

    attachment.detach();
    child.runtime.shutdown().await.expect("child drains");
    parent.runtime.shutdown().await.expect("parent drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_approval_allow_routes_to_child_and_runs_exact_invocation() {
    let dir = inspection_tempdir().expect("temp root");
    let (parent, host) = parent_runtime_host_plane(
        &dir,
        "conv_f827f1de-a705-78d1-8367-8747d8a1c98b",
        Vec::new(),
    )
    .await;
    let (attachment, initialized) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("root Runtime Client attaches");
    let cursor = match initialized {
        rustx::runtime_client::RuntimeClientResult::Initialized { .. } => {
            attachment_checkpoint(&attachment).cursor
        }
        other => panic!("root attach result: {other:?}"),
    };
    let subscription = attachment
        .subscribe_events(cursor)
        .expect("root event subscription");
    let (tools, mut calls, _started) = child_approval_tools();
    let invocation_arguments = serde_json::json!({"target": "staging"});
    let child_conversation = ConversationId::new("conv_8cb27edc-7469-7f11-80e8-cfd61970a05b");
    let child = child_fixture_with_activation_for_approval(
        &dir,
        &child_conversation,
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-approval-allow",
                tool_id: "tool-approved",
                name: "approved_tool",
                arguments: serde_json::json!({"target": "staging"}),
            }),
            answer_script("CHILD-APPROVAL-ALLOW-CONTINUED"),
        ],
        tools,
        Vec::new(),
        SubagentId::for_conversation(parent.plane.store.conversation_id(), 1),
    )
    .await;
    let wired =
        launch_wired_child_for_approval(&parent.plane, &child, "run the approved child tool").await;
    let _inspection = interaction_read::bind(&parent.plane, &child, &wired);

    let routed = await_root_interaction(
        &attachment,
        &subscription,
        |interaction| {
            matches!(
                &interaction.request.kind,
                rustx::runtime::InteractionKind::Approval { .. }
            )
        },
        "the child approval",
    )
    .await;
    match &routed.request.kind {
        rustx::runtime::InteractionKind::Approval {
            invocation_id: rustx::tools::types::ToolInvocationId::Agent { call_id },
            tool_id,
            tool_name,
            arguments,
            ..
        } => {
            assert_eq!(call_id, &ToolCallId::new("call-approval-allow"));
            assert_eq!(
                tool_id,
                &rustx::runtime::identity::ToolId::new("tool-approved")
            );
            assert_eq!(tool_name, "approved_tool");
            assert_eq!(arguments, &invocation_arguments);
        }
        other => {
            panic!("unexpected routed interaction: {other:?}")
        }
    }
    assert!(matches!(
        &routed.source,
        rustx::runtime::InteractionSource::Subagent {
            subagent_id,
            child_conversation_id,
            ..
        } if subagent_id.as_str() == wired.accepted.subagent_id.as_str()
            && *child_conversation_id == child_conversation
    ));

    assert!(
        parent.model.requests().is_empty(),
        "routing the pending child approval does not invoke the parent model"
    );
    let response_result = attachment
        .handle_request_async(
            rustx::runtime_client::RuntimeClientRequest::InteractionRespond {
                id: rustx::runtime_client::RequestId::new(1841),
                interaction: routed.interaction.clone(),
                response: rustx::runtime::InteractionResponse::Approval {
                    decision: rustx::runtime::ApprovalDecision::Allow,
                },
            },
        )
        .await;
    assert!(matches!(
        response_result.result,
        Some(rustx::runtime_client::RuntimeClientResult::InteractionResponseAccepted {
            interaction
        }) if interaction == routed.interaction
    ));

    let child_events = await_journal_fact(
        &child.store,
        1,
        |event| {
            matches!(
                event,
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id,
                    tool_id,
                } if *tool_call_id == ToolCallId::new("call-approval-allow")
                    && *tool_id == rustx::runtime::identity::ToolId::new("tool-approved")
            )
        },
        "the approved child invocation start",
    )
    .await;
    let calls = calls
        .wait_for(|calls| calls.len() == 1)
        .await
        .expect("approval tool call observation");
    assert_eq!(
        calls[0],
        rustx::tools::types::ToolInvocation {
            id: rustx::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-approval-allow")
            },
            tool_id: rustx::runtime::identity::ToolId::new("tool-approved"),
            tool_name: "approved_tool".into(),
            mode: rustx::tools::types::ToolInvocationMode::Foreground,
            arguments: invocation_arguments,
        }
    );
    let settled_index = child_events
        .iter()
        .position(|event| {
            matches!(
                event,
                RuntimeEvent::InteractionSettled {
                    settlement: rustx::events::interaction::InteractionSettlement::Approved,
                    ..
                }
            )
        })
        .expect("Approved settlement");
    let started_index = child_events
        .iter()
        .position(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
        .expect("ToolExecutionStarted");
    assert!(
        settled_index < started_index,
        "the child commits Approved before starting the exact invocation"
    );
    assert_eq!(
        count_events(&child_events, |event| matches!(
            event,
            RuntimeEvent::ToolExecutionStarted { .. }
        )),
        1
    );

    let settled = parent
        .plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    await_serve(wired.serve).await;
    let parent_requests = serde_json::to_string(&parent.model.requests()).expect("parent requests");
    assert!(
        !parent_requests.contains("approved_tool") && !parent_requests.contains("staging"),
        "the parent may answer child completion, but never receives child approval facts"
    );
    assert_eq!(
        count_events(&journal(&parent.plane.store), |event| matches!(
            event,
            RuntimeEvent::InteractionRequested { .. }
        )),
        0,
        "the child approval is not a parent interaction audit"
    );
    attachment.detach();
    child.runtime.shutdown().await.expect("child drains");
    parent.runtime.shutdown().await.expect("parent drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_approval_deny_routes_to_child_and_never_starts_executor() {
    let dir = inspection_tempdir().expect("temp root");
    let (parent, host) = parent_runtime_host_plane(
        &dir,
        "conv_7fef1d27-1af8-7c12-ad03-a38f8e57c071",
        Vec::new(),
    )
    .await;
    let (attachment, initialized) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("root Runtime Client attaches");
    let cursor = match initialized {
        rustx::runtime_client::RuntimeClientResult::Initialized { .. } => {
            attachment_checkpoint(&attachment).cursor
        }
        other => panic!("root attach result: {other:?}"),
    };
    let subscription = attachment
        .subscribe_events(cursor)
        .expect("root event subscription");
    let (tools, calls, started) = child_approval_tools();
    let child_conversation = ConversationId::new("conv_0a5b2055-9982-791e-881a-f4c2e2986d6e");
    let child = child_fixture_with_activation_for_approval(
        &dir,
        &child_conversation,
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-approval-deny",
                tool_id: "tool-approved",
                name: "approved_tool",
                arguments: serde_json::json!({
                    "target": "production",
                }),
            }),
            answer_script("CHILD-APPROVAL-DENY-CONTINUED"),
        ],
        tools,
        Vec::new(),
        SubagentId::for_conversation(parent.plane.store.conversation_id(), 1),
    )
    .await;
    let wired = launch_wired_child_for_approval(&parent.plane, &child, "deny the child tool").await;
    let _inspection = interaction_read::bind(&parent.plane, &child, &wired);
    let routed = await_root_interaction(
        &attachment,
        &subscription,
        |interaction| {
            matches!(
                &interaction.request.kind,
                rustx::runtime::InteractionKind::Approval { .. }
            )
        },
        "the child denial approval",
    )
    .await;

    let response_result = attachment
        .handle_request_async(
            rustx::runtime_client::RuntimeClientRequest::InteractionRespond {
                id: rustx::runtime_client::RequestId::new(1842),
                interaction: routed.interaction.clone(),
                response: rustx::runtime::InteractionResponse::Approval {
                    decision: rustx::runtime::ApprovalDecision::Deny {
                        reason: "human denied this child invocation".to_owned(),
                    },
                },
            },
        )
        .await;
    assert!(matches!(
        response_result.result,
        Some(rustx::runtime_client::RuntimeClientResult::InteractionResponseAccepted {
            interaction
        }) if interaction == routed.interaction
    ));

    let child_events = await_journal_fact(
        &child.store,
        1,
        |event| {
            matches!(
                event,
                RuntimeEvent::InteractionSettled {
                    settlement: rustx::events::interaction::InteractionSettlement::Denied { .. },
                    ..
                }
            )
        },
        "the denied child approval settlement",
    )
    .await;
    let settled = parent
        .plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles after denial");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert!(!*started.borrow(), "denial never enters the child executor");
    assert!(
        calls.borrow().is_empty(),
        "denial produces no executor call"
    );
    assert!(
        child_events
            .iter()
            .all(|event| !matches!(event, RuntimeEvent::ToolExecutionStarted { .. })),
        "the denied child has no ToolExecutionStarted event"
    );
    await_serve(wired.serve).await;
    attachment.detach();
    child.runtime.shutdown().await.expect("child drains");
    parent.runtime.shutdown().await.expect("parent drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn routed_interaction_survives_root_detach_and_reconnect() {
    let dir = inspection_tempdir().expect("temp root");
    let (parent, host) = parent_runtime_host_plane(
        &dir,
        "conv_ff54ad2c-f7b7-73ef-b0d3-70d74674b085",
        Vec::new(),
    )
    .await;
    let (first, initialized) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("first root Runtime Client attaches");
    let cursor = match initialized {
        rustx::runtime_client::RuntimeClientResult::Initialized { .. } => {
            attachment_checkpoint(&first).cursor
        }
        other => panic!("first attach result: {other:?}"),
    };
    let subscription = first
        .subscribe_events(cursor)
        .expect("first root event subscription");
    let child_conversation = ConversationId::new("conv_d2131d77-33c4-7cbe-840c-36beb1bcf1b9");
    let child = child_fixture_with_activation(
        &dir,
        &child_conversation,
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-reconnect-question",
                tool_id: "tool-ask-user",
                name: "ask_user_question",
                arguments: ask_user_arguments("Which environment after reconnect?"),
            }),
            answer_script("CHILD-RECONNECT-CONTINUED"),
        ],
        child_ask_user_tools(),
        Vec::new(),
        SubagentId::for_conversation(parent.plane.store.conversation_id(), 1),
    )
    .await;
    let wired = launch_wired_child(&parent.plane, &child, "reconnect the human surface").await;
    let _inspection = interaction_read::bind(&parent.plane, &child, &wired);
    let routed = await_root_interaction(
        &first,
        &subscription,
        |interaction| {
            matches!(
                &interaction.request.kind,
                rustx::runtime::InteractionKind::Questionnaire { .. }
            )
        },
        "the reconnect questionnaire",
    )
    .await;

    first.detach();
    assert!(
        parent
            .plane
            .registry
            .pending_interaction_head()
            .head
            .iter()
            .any(|pending| pending.interaction == routed.interaction),
        "detach leaves the originating child coordinator's live request pending"
    );
    assert!(
        journal(&child.store)
            .iter()
            .all(|event| !matches!(event, RuntimeEvent::InteractionSettled { .. })),
        "detach does not synthesize a child settlement"
    );

    let (second, initialized) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("reattach root Runtime Client");
    assert!(
        matches!(
            initialized,
            rustx::runtime_client::RuntimeClientResult::Initialized { .. }
        ),
        "reattach did not initialize"
    );
    let snapshot = attachment_checkpoint(&second).snapshot;
    assert!(
        snapshot
            .pending_interactions
            .iter()
            .any(|pending| pending.interaction == routed.interaction),
        "reattach reconstructs the pending presentation from live runtime state"
    );

    let response_result = second
        .handle_request_async(
            rustx::runtime_client::RuntimeClientRequest::InteractionRespond {
                id: rustx::runtime_client::RequestId::new(1843),
                interaction: routed.interaction.clone(),
                response: rustx::runtime::InteractionResponse::Questionnaire {
                    response: rustx::runtime::QuestionnaireResponse::Submitted(
                        rustx::runtime::QuestionnaireSubmission {
                            answers: vec![rustx::runtime::QuestionnaireAnswerEntry {
                                question_index: 0,
                                answer: rustx::runtime::QuestionnaireAnswer::Option(
                                    rustx::runtime::OptionAnswer { option_index: 0 },
                                ),
                            }],
                        },
                    ),
                },
            },
        )
        .await;
    assert!(matches!(
        response_result.result,
        Some(rustx::runtime_client::RuntimeClientResult::InteractionResponseAccepted {
            interaction
        }) if interaction == routed.interaction
    ));
    await_journal_fact(
        &child.store,
        1,
        |event| matches!(event, RuntimeEvent::InteractionSettled { .. }),
        "the reconnected child settlement",
    )
    .await;
    let settled = parent
        .plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles after reconnect");
    assert_eq!(settled.state, SubagentState::Succeeded);
    await_serve(wired.serve).await;
    second.detach();
    child.runtime.shutdown().await.expect("child drains");
    parent.runtime.shutdown().await.expect("parent drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mixed_child_interactions_route_by_full_identity_without_cross_talk() {
    let dir = inspection_tempdir().expect("temp root");
    let (parent, host) = parent_runtime_host_plane(
        &dir,
        "conv_7d27cece-5131-7eb2-b2b5-547ef0cbca24",
        Vec::new(),
    )
    .await;
    let (attachment, initialized) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("root Runtime Client attaches");
    let cursor = match initialized {
        rustx::runtime_client::RuntimeClientResult::Initialized { .. } => {
            attachment_checkpoint(&attachment).cursor
        }
        other => panic!("root attach result: {other:?}"),
    };
    let subscription = attachment
        .subscribe_events(cursor)
        .expect("root event subscription");

    let child_one_conversation = ConversationId::new("conv_b8eb123a-65ed-7bcc-8b0f-803645aaddd6");
    let child_one = child_fixture_with_activation(
        &dir,
        &child_one_conversation,
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-mixed-question",
                tool_id: "tool-ask-user",
                name: "ask_user_question",
                arguments: ask_user_arguments("HITL_PROMPT_ONLY_184"),
            }),
            answer_script("MIXED-QUESTION-ANSWER-OBSERVED-BY-CHILD-ONE"),
        ],
        child_ask_user_tools(),
        Vec::new(),
        SubagentId::for_conversation(parent.plane.store.conversation_id(), 1),
    )
    .await;
    let child_two_conversation = ConversationId::new("conv_1e203843-ca70-7ee7-8612-924f55a9fa53");
    let (child_two_tools, _child_two_calls, _child_two_started) = child_approval_tools();
    let child_two = child_fixture_scoped_at_with_mode(
        &dir,
        &child_two_conversation,
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-mixed-approval",
                tool_id: "tool-approved",
                name: "approved_tool",
                arguments: serde_json::json!({
                    "target": "MIXED-APPROVAL-ARGUMENT",
                }),
            }),
            answer_script("MIXED-APPROVAL-ANSWER-OBSERVED-BY-CHILD-TWO"),
        ],
        child_two_tools,
        Vec::new(),
        dir.path().join("child-artifacts-mixed-two"),
        Some(SubagentId::for_conversation(
            parent.plane.store.conversation_id(),
            2,
        )),
        rustx::runtime::ApprovalMode::Plan,
    )
    .await;
    let first = launch_wired_child(&parent.plane, &child_one, "mixed questionnaire").await;
    let second = launch_wired_child_for_approval(&parent.plane, &child_two, "mixed approval").await;
    let _first_inspection = interaction_read::bind(&parent.plane, &child_one, &first);
    let _second_inspection = interaction_read::bind(&parent.plane, &child_two, &second);

    let routed_interactions = tokio::time::timeout(LIVENESS, async {
        let mut interactions = Vec::new();
        while interactions.len() < 2 {
            match subscription.next().await {
                rustx::runtime_client::EventDelivery::Event(event) => {
                    for fact in event.event.facts() {
                    if let rustx::runtime_client::RuntimeClientEvent::InteractionPending {
                        interaction,
                    } = fact
                        && matches!(
                            &interaction.source,
                            rustx::runtime::InteractionSource::Subagent { subagent_id, .. }
                                if subagent_id.as_str() == first.accepted.subagent_id.as_str()
                                    || subagent_id.as_str() == second.accepted.subagent_id.as_str()
                        )
                    {
                        assert!(interactions.iter().all(|known: &crate::observation::interaction::RuntimeClientInteractionHeader| known.interaction != interaction.interaction));
                        interactions.push(*interaction.clone());
                    }
                    }
                }
                rustx::runtime_client::EventDelivery::Unavailable { message } => {
                    panic!("observation source unavailable: {message}")
                }
                rustx::runtime_client::EventDelivery::ResyncRequired { .. } => {
                    panic!("mixed interactions require an unexpected resync")
                }
                rustx::runtime_client::EventDelivery::Closed
                | rustx::runtime_client::EventDelivery::Exhausted => {
                    panic!("mixed interaction subscription closed")
                }
                rustx::runtime_client::EventDelivery::Pending => {
                    unreachable!("EventSubscription::next never returns Pending")
                }
            }
        }
        interactions
    })
    .await
    .expect("mixed interactions arrive");
    assert_eq!(routed_interactions.len(), 2);
    let questionnaire = routed_interactions
        .iter()
        .find(|interaction| {
            matches!(
                interaction.kind,
                rustx::observation::interaction::RuntimeClientInteractionKind::Questionnaire
            )
        })
        .cloned()
        .expect("one questionnaire");
    let approval = routed_interactions
        .iter()
        .find(|interaction| {
            matches!(
                interaction.kind,
                rustx::observation::interaction::RuntimeClientInteractionKind::Approval
            )
        })
        .cloned()
        .expect("one approval");
    assert!(questionnaire.body_complete);
    assert!(!approval.body_complete);
    assert!(matches!(
        interaction_read::body(&attachment, &questionnaire)
            .await
            .kind,
        rustx::runtime::InteractionKind::Questionnaire { .. }
    ));
    assert!(matches!(
        interaction_read::body(&attachment, &approval).await.kind,
        rustx::runtime::InteractionKind::Approval { .. }
    ));
    assert_ne!(questionnaire.interaction, approval.interaction);

    let approval_result = attachment
        .handle_request_async(
            rustx::runtime_client::RuntimeClientRequest::InteractionRespond {
                id: rustx::runtime_client::RequestId::new(1844),
                interaction: approval.interaction.clone(),
                response: rustx::runtime::InteractionResponse::Approval {
                    decision: rustx::runtime::ApprovalDecision::Allow,
                },
            },
        )
        .await;
    assert!(matches!(
        approval_result.result,
        Some(rustx::runtime_client::RuntimeClientResult::InteractionResponseAccepted {
            interaction
        }) if interaction == approval.interaction
    ));
    let questionnaire_result = attachment
        .handle_request_async(
            rustx::runtime_client::RuntimeClientRequest::InteractionRespond {
                id: rustx::runtime_client::RequestId::new(1845),
                interaction: questionnaire.interaction.clone(),
                response: rustx::runtime::InteractionResponse::Questionnaire {
                    response: rustx::runtime::QuestionnaireResponse::Submitted(
                        rustx::runtime::QuestionnaireSubmission {
                            answers: vec![rustx::runtime::QuestionnaireAnswerEntry {
                                question_index: 0,
                                answer: rustx::runtime::QuestionnaireAnswer::Option(
                                    rustx::runtime::OptionAnswer { option_index: 0 },
                                ),
                            }],
                        },
                    ),
                },
            },
        )
        .await;
    assert!(matches!(
        questionnaire_result.result,
        Some(rustx::runtime_client::RuntimeClientResult::InteractionResponseAccepted {
            interaction
        }) if interaction == questionnaire.interaction
    ));

    await_journal_fact(
        &child_one.store,
        1,
        |event| {
            matches!(
                event,
                RuntimeEvent::InteractionSettled {
                    settlement: rustx::events::interaction::InteractionSettlement::QuestionnaireSubmitted { .. },
                    ..
                }
            )
        },
        "the first child's questionnaire settlement",
    )
    .await;
    await_journal_fact(
        &child_two.store,
        1,
        |event| {
            matches!(
                event,
                RuntimeEvent::ToolExecutionStarted {
                    tool_call_id,
                    ..
                } if *tool_call_id == ToolCallId::new("call-mixed-approval")
            )
        },
        "the second child's approved invocation",
    )
    .await;
    let first_settled = parent
        .plane
        .registry
        .wait_until_settled(&first.accepted.subagent_id)
        .await
        .expect("first child settles");
    let second_settled = parent
        .plane
        .registry
        .wait_until_settled(&second.accepted.subagent_id)
        .await
        .expect("second child settles");
    assert_eq!(first_settled.state, SubagentState::Succeeded);
    assert_eq!(second_settled.state, SubagentState::Succeeded);
    await_serve(first.serve).await;
    await_serve(second.serve).await;

    let first_requests = child_one.model.requests();
    assert!(
        serde_json::to_string(&first_requests)
            .expect("first child requests")
            .contains("staging"),
        "the questionnaire answer reaches only child one"
    );
    let second_requests = child_two.model.requests();
    assert!(
        serde_json::to_string(&second_requests)
            .expect("second child requests")
            .contains("MIXED-APPROVAL-ARGUMENT"),
        "the approval facts stay with child two"
    );
    let parent_wire = serde_json::to_string(&journal(&parent.plane.store)).expect("parent JSON");
    assert!(!parent_wire.contains("HITL_PROMPT_ONLY_184"));
    assert!(!parent_wire.contains("MIXED-APPROVAL-ARGUMENT"));
    let parent_requests = serde_json::to_string(&parent.model.requests()).expect("parent requests");
    assert!(
        !parent_requests.contains("HITL_PROMPT_ONLY_184")
            && !parent_requests.contains("MIXED-APPROVAL-ARGUMENT")
            && !parent_requests.contains("approved_tool")
            && !parent_requests.contains("staging"),
        "the parent may receive an ordinary child terminal answer, but never child HITL facts"
    );
    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("root snapshot");
    assert_eq!(
        snapshot.pending_interactions,
        [] as [crate::observation::interaction::RuntimeClientInteractionHeader; 0]
    );

    attachment.detach();
    child_one
        .runtime
        .shutdown()
        .await
        .expect("first child drains");
    child_two
        .runtime
        .shutdown()
        .await
        .expect("second child drains");
    parent.runtime.shutdown().await.expect("parent drains");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_death_removes_only_its_routed_interactions() {
    let dir = inspection_tempdir().expect("temp root");
    let (parent, host) = parent_runtime_host_plane(
        &dir,
        "conv_54228aad-8ab2-7cbb-b603-2bd2ef743b95",
        Vec::new(),
    )
    .await;
    let (attachment, initialized) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("root Runtime Client attaches");
    let cursor = match initialized {
        rustx::runtime_client::RuntimeClientResult::Initialized { .. } => {
            attachment_checkpoint(&attachment).cursor
        }
        other => panic!("root attach result: {other:?}"),
    };
    let subscription = attachment
        .subscribe_events(cursor)
        .expect("root event subscription");

    let first_conversation = ConversationId::new("conv_cfff5913-af5d-77ab-8a73-c378115262b9");
    let first = child_fixture_at(
        &dir,
        &first_conversation,
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-dead-child-question",
                tool_id: "tool-ask-user",
                name: "ask_user_question",
                arguments: ask_user_arguments("DEAD-CHILD-QUESTION"),
            }),
            answer_script("NEVER-REACHED-DEAD-CHILD"),
        ],
        child_ask_user_tools(),
        Vec::new(),
        dir.path().join("child-artifacts-dead"),
    )
    .await;
    let second_conversation = ConversationId::new("conv_c1c4dc64-e3cb-77dc-8ce1-7f41b01aa4a5");
    let second = child_fixture_at(
        &dir,
        &second_conversation,
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-surviving-child-question",
                tool_id: "tool-ask-user",
                name: "ask_user_question",
                arguments: ask_user_arguments("SURVIVING-CHILD-QUESTION"),
            }),
            answer_script("SURVIVING-CHILD-CONTINUED"),
        ],
        child_ask_user_tools(),
        Vec::new(),
        dir.path().join("child-artifacts-survivor"),
    )
    .await;
    let first_wired =
        launch_wired_child_with_shell(&parent.plane, &first, "dead child", "exec sleep 60").await;
    let second_wired = launch_wired_child(&parent.plane, &second, "surviving child").await;
    let routed_interactions = tokio::time::timeout(LIVENESS, async {
        let mut interactions = Vec::new();
        while interactions.len() < 2 {
            match subscription.next().await {
                rustx::runtime_client::EventDelivery::Event(event) => {
                    for fact in event.event.facts() {
                    if let rustx::runtime_client::RuntimeClientEvent::InteractionPending {
                        interaction,
                    } = fact
                        && matches!(
                            &interaction.source,
                            rustx::runtime::InteractionSource::Subagent { subagent_id, .. }
                                if subagent_id.as_str() == first_wired.accepted.subagent_id.as_str()
                                    || subagent_id.as_str() == second_wired.accepted.subagent_id.as_str()
                        )
                    {
                        assert!(interactions.iter().all(|known: &crate::observation::interaction::RuntimeClientInteractionHeader| known.interaction != interaction.interaction));
                        interactions.push(*interaction.clone());
                    }
                    }
                }
                rustx::runtime_client::EventDelivery::Unavailable { message } => {
                    panic!("observation source unavailable: {message}")
                }
                rustx::runtime_client::EventDelivery::ResyncRequired { .. } => {
                    panic!("child-death interactions require an unexpected resync")
                }
                rustx::runtime_client::EventDelivery::Closed
                | rustx::runtime_client::EventDelivery::Exhausted => {
                    panic!("child-death interaction subscription closed")
                }
                rustx::runtime_client::EventDelivery::Pending => {
                    unreachable!("EventSubscription::next never returns Pending")
                }
            }
        }
        interactions
    })
    .await
    .expect("both child interactions arrive");
    let dead_interaction = routed_interactions
        .iter()
        .find(|interaction| {
            matches!(
                &interaction.source,
                rustx::runtime::InteractionSource::Subagent { subagent_id, .. }
                    if subagent_id.as_str() == first_wired.accepted.subagent_id.as_str()
            )
        })
        .cloned()
        .expect("dead child interaction");
    let surviving_interaction = routed_interactions
        .iter()
        .find(|interaction| {
            matches!(
                &interaction.source,
                rustx::runtime::InteractionSource::Subagent { subagent_id, .. }
                    if subagent_id.as_str() == second_wired.accepted.subagent_id.as_str()
            )
        })
        .cloned()
        .expect("surviving child interaction");

    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(first_wired.pid).expect("pid fits")),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("SIGKILL the dead child process");
    first_wired
        .stop_serve
        .send(())
        .expect("stop the dead child control loop");
    tokio::time::timeout(LIVENESS, first_wired.serve)
        .await
        .expect("dead child control loop shutdown")
        .expect("dead child control task")
        .expect("dead child control loop result");

    await_root_interaction_removed(
        &subscription,
        &dead_interaction.interaction,
        "the dead child interaction removal",
    )
    .await;
    let dead_snapshot = parent
        .plane
        .registry
        .wait_until_settled(&first_wired.accepted.subagent_id)
        .await
        .expect("dead child settles");
    assert_eq!(dead_snapshot.state, SubagentState::Interrupted);
    let (root_snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("root snapshot after child death");
    assert!(
        root_snapshot
            .pending_interactions
            .iter()
            .all(|pending| pending.interaction != dead_interaction.interaction)
    );
    assert!(
        root_snapshot
            .pending_interactions
            .iter()
            .any(|pending| pending.interaction == surviving_interaction.interaction),
        "another child's actionable prompt survives"
    );

    let stale_response = attachment
        .handle_request_async(
            rustx::runtime_client::RuntimeClientRequest::InteractionRespond {
                id: rustx::runtime_client::RequestId::new(1846),
                interaction: dead_interaction.interaction.clone(),
                response: rustx::runtime::InteractionResponse::Questionnaire {
                    response: rustx::runtime::QuestionnaireResponse::Declined,
                },
            },
        )
        .await;
    assert!(matches!(
        stale_response.error,
        Some(rustx::runtime_client::RuntimeClientError::InteractionNotPending {
            interaction
        }) if interaction == dead_interaction.interaction
    ));

    let surviving_response = attachment
        .handle_request_async(
            rustx::runtime_client::RuntimeClientRequest::InteractionRespond {
                id: rustx::runtime_client::RequestId::new(1847),
                interaction: surviving_interaction.interaction.clone(),
                response: rustx::runtime::InteractionResponse::Questionnaire {
                    response: rustx::runtime::QuestionnaireResponse::Submitted(
                        rustx::runtime::QuestionnaireSubmission {
                            answers: vec![rustx::runtime::QuestionnaireAnswerEntry {
                                question_index: 0,
                                answer: rustx::runtime::QuestionnaireAnswer::Option(
                                    rustx::runtime::OptionAnswer { option_index: 0 },
                                ),
                            }],
                        },
                    ),
                },
            },
        )
        .await;
    assert!(matches!(
        surviving_response.result,
        Some(rustx::runtime_client::RuntimeClientResult::InteractionResponseAccepted {
            interaction
        }) if interaction == surviving_interaction.interaction
    ));
    let surviving_snapshot = parent
        .plane
        .registry
        .wait_until_settled(&second_wired.accepted.subagent_id)
        .await
        .expect("surviving child settles");
    assert_eq!(surviving_snapshot.state, SubagentState::Succeeded);
    await_serve(second_wired.serve).await;

    attachment.detach();
    first
        .runtime
        .shutdown()
        .await
        .expect("dead child fixture drains");
    second
        .runtime
        .shutdown()
        .await
        .expect("surviving child drains");
    parent.runtime.shutdown().await.expect("parent drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_questionnaire_fails_closed_without_root_provider() {
    let dir = inspection_tempdir().expect("temp root");
    let parent = standalone_parent_plane(&dir, "conv_0a422f7d-96cd-75e6-85eb-3c293deeb822");
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_d626ca61-f709-7993-83a5-f38129c908fc"),
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-ask-user-unavailable",
                tool_id: "tool-ask-user",
                name: "ask_user_question",
                arguments: ask_user_arguments("This must never reach a human surface."),
            }),
            answer_script("CHILD-FAIL-CLOSED-CONTINUES"),
        ],
        child_ask_user_tools(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&parent, &child, "no provider").await;
    let settled = parent
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    await_serve(wired.serve).await;
    assert!(
        journal(&child.store)
            .iter()
            .all(|event| !matches!(event, RuntimeEvent::InteractionRequested { .. })),
        "unavailable publication fails closed without creating an actionable prompt"
    );
    assert!(
        parent.registry.pending_interaction_head().head.is_empty(),
        "no root projection exists without a capable provider"
    );
    child.runtime.shutdown().await.expect("child drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn root_detach_preserves_headless_child_publication_and_routed_cancellation() {
    let dir = inspection_tempdir().expect("temp root");
    let (parent, host) = parent_runtime_host_plane(
        &dir,
        "conv_a1557c10-e45c-744b-ad71-85d8ae26e91b",
        Vec::new(),
    )
    .await;
    let (attachment, initialized) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("root Runtime Client attaches");
    match initialized {
        rustx::runtime_client::RuntimeClientResult::Initialized { .. } => {}
        other => panic!("root attach result: {other:?}"),
    }

    let (release_model, model_released) = support::fake::model_release();
    let (tools, calls, executor_started) = child_approval_tools();
    let call = support::fake::ScriptedCall {
        id: "call-admission-race",
        tool_id: "tool-approved",
        name: "approved_tool",
        arguments: serde_json::json!({
            "target": "staging",
        }),
    };
    let mut approval_script = vec![
        FakeStep::Emit(started()),
        FakeStep::ParkUntilReleased(model_released),
    ];
    approval_script.extend(
        support::fake::tool_call_events(0, &call)
            .into_iter()
            .map(FakeStep::Emit),
    );
    approval_script.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    let child = child_fixture_scoped_at_with_mode(
        &dir,
        &ConversationId::new("conv_701adfe4-8ac7-7c17-84a5-61f4a67aae8d"),
        vec![approval_script, answer_script("ADMISSION-RACE-CONTINUED")],
        tools,
        Vec::new(),
        dir.path().join("child-artifacts"),
        None,
        rustx::runtime::ApprovalMode::Plan,
    )
    .await;

    let wired =
        launch_wired_child_for_approval(&parent.plane, &child, "headless publication").await;
    await_journal_fact(&child.store, 1, is_request_started, "gated child request").await;
    attachment.detach();
    release_model.send_replace(true);
    tokio::time::timeout(
        LIVENESS,
        parent.plane.registry.interaction_published.notified(),
    )
    .await
    .expect("child publication reaches root with zero attachments");
    assert!(calls.borrow().is_empty());
    assert!(!*executor_started.borrow());
    let (reconnected, initialized) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("reconnect");
    assert!(
        matches!(
            initialized,
            rustx::runtime_client::RuntimeClientResult::Initialized { .. }
        ),
        "snapshot"
    );
    let snapshot = attachment_checkpoint(&reconnected).snapshot;
    assert_eq!(snapshot.pending_interactions.len(), 1);
    let interaction = snapshot.pending_interactions[0].interaction.clone();
    reconnected
        .cancel_interaction(&interaction)
        .await
        .expect("routed cancellation reaches child coordinator");
    let settled = parent
        .plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    await_serve(wired.serve).await;
    assert!(
        calls.borrow().is_empty(),
        "cancelled approval never executes"
    );
    assert!(
        journal(&child.store)
            .iter()
            .any(|event| matches!(event, RuntimeEvent::InteractionRequested { .. }))
    );
    assert_eq!(
        parent.plane.registry.pending_interaction_head().head,
        [] as [crate::observation::interaction::RuntimeClientInteractionHeader; 0]
    );
    reconnected.detach();
    child.runtime.shutdown().await.expect("child drains");
    parent.runtime.shutdown().await.expect("parent drains");
}

fn event_kinds(events: &[RuntimeEvent]) -> Vec<String> {
    events
        .iter()
        .map(|event| {
            serde_json::to_value(event).expect("event json")["type"]
                .as_str()
                .expect("typed event")
                .to_owned()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn model_activity_projects_while_lifecycle_stays_running() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_41e0c081-549d-7ed8-952b-db2deb356df5");
    let (release, released) = support::fake::model_release();
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_a9d4c9a4-68a0-78ff-85f9-b9665c4541a2"),
        vec![vec![
            FakeStep::Emit(started()),
            FakeStep::ParkUntilReleased(released),
            FakeStep::Emit(text("MODEL-ACTIVITY-ANSWER")),
            FakeStep::Emit(completed()),
        ]],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;

    let running = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::Model { .. }
            )
        },
        "the in-flight model request projects Model activity",
    )
    .await;
    assert_eq!(
        running.state,
        SubagentState::Running,
        "activity never moves the lifecycle"
    );
    let SubagentActivity::Model { retry, .. } = &running.observation.activity else {
        unreachable!("the predicate matched a Model activity");
    };
    assert_eq!(*retry, 0, "the first request is not a retry");
    assert_eq!(running.observation.counters.model_requests, 1);
    assert_eq!(running.observation.counters.tool_executions, 0);
    assert!(
        running.observation.last_activity_at.is_some(),
        "an applied transition carries its live observation timestamp"
    );
    assert!(running.detail.is_none(), "no detail while running");

    release.send_replace(true);
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(
        settled.observation.activity,
        SubagentActivity::AwaitingActivity,
        "settlement resets the projection to neutral"
    );
    assert!(
        settled.observation.revision > running.observation.revision,
        "the neutral reset is itself observable"
    );
    assert_eq!(
        settled.observation.counters.model_requests, 1,
        "the counters survive the reset as the final record"
    );
    assert_eq!(settled.detail, None, "the answer never rides the detail");
    await_serve(wired.serve).await;
    assert_parent_terminal_publication(&plane, "MODEL-ACTIVITY-ANSWER");
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tool_activity_projects_identity_scoped_progress_and_counts_executions() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_f5578161-daa5-7b53-98c1-d26358e4e432");
    let mut tools = ToolRegistry::new();
    let (probe, probe_release) = FakeTool::parking(
        common::tool_policies(
            "probe",
            "tool-probe",
            rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
        ),
        support::fake::success_result("probe done"),
    );
    let mut probe_started = probe.started();
    probe.register(&mut tools);
    let (scan, scan_release) = FakeTool::parking(
        common::tool_policies(
            "scan",
            "tool-scan",
            rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
        ),
        support::fake::success_result("scan done"),
    );
    let scan = scan.emitting_progress(3);
    let mut scan_started = scan.started();
    scan.register(&mut tools);
    let (answer_release, answer_released) = support::fake::model_release();
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_cb2a6a47-aa74-7d9a-8817-22bc4c728926"),
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-probe",
                tool_id: "tool-probe",
                name: "probe",
                arguments: serde_json::json!({}),
            }),
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-scan",
                tool_id: "tool-scan",
                name: "scan",
                arguments: serde_json::json!({}),
            }),
            vec![
                FakeStep::Emit(started()),
                FakeStep::ParkUntilReleased(answer_released),
                FakeStep::Emit(text("TOOL-ACTIVITY-ANSWER")),
                FakeStep::Emit(completed()),
            ],
        ],
        tools,
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;

    support::fake::await_started(&mut probe_started, "the probe tool starts").await;
    let probing = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::ToolGroup {
                    active: 1,
                    representative: Some(
                        crate::runtime::subagent::activity::SubagentToolRepresentative { .. }
                    )
                }
            )
        },
        "the parked tool execution projects Tool activity",
    )
    .await;
    assert_eq!(probing.state, SubagentState::Running);
    assert_eq!(
        probing.observation.activity,
        SubagentActivity::ToolGroup {
            active: 1,
            representative: Some(
                crate::runtime::subagent::activity::SubagentToolRepresentative {
                    tool_call_id: ToolCallId::new("call-probe"),
                    tool_id: rustx::runtime::identity::ToolId::new("tool-probe"),
                    progress: None,
                }
            )
        },
        "no progress has been reported for the parked execution"
    );
    assert_eq!(probing.observation.counters.tool_executions, 0);

    probe_release.send_replace(true);
    support::fake::await_started(&mut scan_started, "the scan tool starts").await;
    let scanning = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::ToolGroup { active: 1, representative: Some(crate::runtime::subagent::activity::SubagentToolRepresentative { ref tool_call_id, progress: Some(ref progress), .. }) }
                    if *tool_call_id == ToolCallId::new("call-scan")
                        && progress.message.as_deref() == Some("progress 2")
            )
        },
        "the parked execution projects its Tool identity with the latest live progress",
    )
    .await;
    assert_eq!(scanning.state, SubagentState::Running);
    assert_eq!(
        scanning.observation.activity,
        SubagentActivity::ToolGroup {
            active: 1,
            representative: Some(
                crate::runtime::subagent::activity::SubagentToolRepresentative {
                    tool_call_id: ToolCallId::new("call-scan"),
                    tool_id: rustx::runtime::identity::ToolId::new("tool-scan"),
                    progress: Some(rustx::tools::types::ToolProgress {
                        message: Some("progress 2".to_owned()),
                        completed: None,
                        total: None,
                    }),
                }
            )
        },
        "live foreground progress projects in-flight, coalesced to the latest report"
    );
    assert!(
        scanning.observation.revision > probing.observation.revision,
        "revisions are strictly increasing across applied transitions"
    );
    assert_eq!(scanning.observation.counters.tool_executions, 1);

    scan_release.send_replace(true);
    let answering = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            snapshot.observation.counters.tool_executions == 2
                && snapshot.observation.counters.model_requests == 3
        },
        "both completions and the third request are observably applied",
    )
    .await;
    assert!(
        matches!(
            answering.observation.activity,
            SubagentActivity::Model { .. } | SubagentActivity::AwaitingActivity
        ),
        "no progress outlives the completion it committed with: {:?}",
        answering.observation.activity
    );

    answer_release.send_replace(true);
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(
        settled.observation.activity,
        SubagentActivity::AwaitingActivity
    );
    assert_eq!(settled.observation.counters.tool_executions, 2);
    assert_eq!(settled.observation.counters.model_requests, 3);
    assert!(
        settled.observation.revision > scanning.observation.revision,
        "the completion transition and the terminal reset both advanced the revision"
    );
    await_serve(wired.serve).await;
    assert_parent_terminal_publication(&plane, "TOOL-ACTIVITY-ANSWER");
    let parent_events = journal(&plane.store);
    assert_eq!(count_events(&parent_events, is_request_started), 0);
    assert_eq!(
        count_events(&parent_events, |event| matches!(
            event,
            RuntimeEvent::ToolExecutionStarted { .. } | RuntimeEvent::ToolExecutionCompleted { .. }
        )),
        0,
        "tool activity never enters the parent durable authority"
    );
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_tool_group_never_projects_neutral_while_a_sibling_runs() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_88187cdd-43f7-7645-ab39-921033fd729c");
    let mut tools = ToolRegistry::new();
    let (probe_a, release_a) = FakeTool::parking(
        common::tool_policies(
            "probe-a",
            "tool-probe-a",
            rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
        ),
        support::fake::success_result("a done"),
    );
    let mut a_started = probe_a.started();
    probe_a.register(&mut tools);
    let (probe_b, b_gates) = FakeTool::parking_phases(
        common::tool_policies(
            "probe-b",
            "tool-probe-b",
            rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
        ),
        support::fake::success_result("b done"),
        &["b phase 2"],
    );
    let mut b_started = probe_b.started();
    probe_b.register(&mut tools);
    let (answer_release, answer_released) = support::fake::model_release();
    let mut parallel_turn = vec![FakeStep::Emit(started())];
    parallel_turn.extend(
        support::fake::tool_call_events(
            0,
            &support::fake::ScriptedCall {
                id: "call-a",
                tool_id: "tool-probe-a",
                name: "probe-a",
                arguments: serde_json::json!({}),
            },
        )
        .into_iter()
        .map(FakeStep::Emit),
    );
    parallel_turn.extend(
        support::fake::tool_call_events(
            1,
            &support::fake::ScriptedCall {
                id: "call-b",
                tool_id: "tool-probe-b",
                name: "probe-b",
                arguments: serde_json::json!({}),
            },
        )
        .into_iter()
        .map(FakeStep::Emit),
    );
    parallel_turn.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_67dc1348-af1d-7dad-87ae-d7286640cebf"),
        vec![
            parallel_turn,
            vec![
                FakeStep::Emit(started()),
                FakeStep::ParkUntilReleased(answer_released),
                FakeStep::Emit(text("PARALLEL-ACTIVITY-ANSWER")),
                FakeStep::Emit(completed()),
            ],
        ],
        tools,
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;

    support::fake::await_started(&mut a_started, "call-a starts").await;
    support::fake::await_started(&mut b_started, "call-b starts").await;
    let both_active = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::ToolGroup {
                    active: 2,
                    representative: Some(
                        crate::runtime::subagent::activity::SubagentToolRepresentative { .. }
                    )
                }
            )
        },
        "two concurrently parked calls project one bounded Tool representative",
    )
    .await;
    assert_eq!(both_active.state, SubagentState::Running);
    assert_eq!(both_active.observation.counters.tool_executions, 0);

    release_a.send_replace(true);
    b_gates[0].send_replace(true);
    let phased = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::ToolGroup { active: 1, representative: Some(crate::runtime::subagent::activity::SubagentToolRepresentative { ref tool_call_id, progress: Some(ref progress), .. }) }
                    if *tool_call_id == ToolCallId::new("call-b")
                        && progress.message.as_deref() == Some("b phase 2")
            )
        },
        "the surviving call's live progress projects in-flight",
    )
    .await;
    assert_eq!(
        phased.observation.counters.tool_executions, 1,
        "A is settled while B remains active"
    );

    assert_eq!(
        journal(&child.store)
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::ToolExecutionCompleted { .. }
                    | RuntimeEvent::ToolExecutionFailed { .. }
            ))
            .count(),
        1,
        "A has committed its terminal"
    );
    b_gates[1].send_replace(true);
    let settled_tools = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| snapshot.observation.counters.tool_executions == 2,
        "both completions are observably applied",
    )
    .await;
    assert!(
        !matches!(
            settled_tools.observation.activity,
            SubagentActivity::ToolGroup {
                active: 1,
                representative: Some(
                    crate::runtime::subagent::activity::SubagentToolRepresentative { .. }
                )
            }
        ),
        "no active call remains: {:?}",
        settled_tools.observation.activity
    );

    answer_release.send_replace(true);
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(
        settled.observation.activity,
        SubagentActivity::AwaitingActivity
    );
    assert_eq!(settled.observation.counters.tool_executions, 2);
    assert!(
        settled.observation.revision > phased.observation.revision,
        "every applied transition advanced the revision"
    );
    await_serve(wired.serve).await;
    assert_parent_terminal_publication(&plane, "PARALLEL-ACTIVITY-ANSWER");
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_transient_retry_projects_retrying_model_then_the_retried_request() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_a1951b70-2756-73a9-a86b-ff5a157b1fba");
    let (release, released) = support::fake::model_release();
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_928f47e9-6da3-7762-8780-bff9412aa87f"),
        vec![
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(transient_failure("R0 boom", None)),
            ],
            vec![
                FakeStep::Emit(started()),
                FakeStep::ParkUntilReleased(released),
                FakeStep::Emit(text("RETRY-ACTIVITY-ANSWER")),
                FakeStep::Emit(completed()),
            ],
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = park_child_in_retry_backoff(&child, &plane, "inspect").await;

    let retrying = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::RetryingModel { .. }
            )
        },
        "the committed retry schedule projects RetryingModel activity",
    )
    .await;
    assert_eq!(retrying.state, SubagentState::Running);
    assert_eq!(
        retrying.observation.activity,
        SubagentActivity::RetryingModel { retry: 1 }
    );
    assert_eq!(retrying.observation.counters.model_retries, 1);
    assert_eq!(retrying.observation.counters.model_requests, 1);

    child.clock.advance(10_000);
    let retried = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::Model { .. }
            )
        },
        "the retried request projects Model activity",
    )
    .await;
    assert_eq!(retried.state, SubagentState::Running);
    let SubagentActivity::Model { retry, .. } = &retried.observation.activity else {
        unreachable!("the predicate matched a Model activity");
    };
    assert_eq!(*retry, 1, "the in-flight request is the scheduled retry");
    assert_eq!(retried.observation.counters.model_requests, 2);
    assert!(retried.observation.revision > retrying.observation.revision);

    release.send_replace(true);
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(
        settled.observation.activity,
        SubagentActivity::AwaitingActivity
    );
    assert_eq!(settled.observation.counters.model_retries, 1);
    assert_eq!(settled.observation.counters.model_requests, 2);
    await_serve(wired.serve).await;
    assert_parent_terminal_publication(&plane, "RETRY-ACTIVITY-ANSWER");
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_observation_consumer_topology_never_changes_child_execution() {
    #[derive(Clone, Copy)]
    enum Topology {
        Standalone,
        Draining,
        Stalled,
        /// No runtime client, and the observation channel is broken from
        /// the start: the parent's receiver sees an immediate EOF and every
        /// child-side activity write fails. Observation transport loss is
        /// diagnostics-only; execution must not change.
        ObservationBroken,
    }

    #[derive(Debug, PartialEq)]
    struct ExecutionRecord {
        requests: Vec<serde_json::Value>,
        retries: usize,
        tool_calls: Vec<rustx::tools::types::ToolInvocation>,
        event_kinds: Vec<String>,
    }

    fn strip_timestamps(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                map.remove("timestamp");
                map.values_mut().for_each(strip_timestamps);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(strip_timestamps),
            _ => {}
        }
    }

    async fn run(conversation: &str, topology: Topology) -> ExecutionRecord {
        let dir = inspection_tempdir().expect("temp root");
        let (plane, parent_runtime, host) = match topology {
            Topology::Standalone | Topology::ObservationBroken => {
                (standalone_parent_plane(&dir, conversation), None, None)
            }
            Topology::Draining | Topology::Stalled => {
                let (parent, host) = parent_runtime_host_plane(
                    &dir,
                    conversation,
                    vec![answer_script("PARENT-TOPOLOGY-TURN")],
                )
                .await;
                (
                    parent.plane,
                    Some((parent.runtime, parent.model)),
                    Some(host),
                )
            }
        };
        let bridge = parent_runtime.as_ref().map(|(runtime, _)| {
            runtime
                .installed_observation_bridge()
                .expect("the host installed the observation bridge")
        });
        if let Topology::Stalled = topology {
            bridge.as_ref().expect("the stalled bridge").park();
        }
        let mut tools = ToolRegistry::new();
        let (scan, scan_release) = FakeTool::parking(
            common::tool_policies(
                "scan",
                "tool-scan",
                rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
            ),
            support::fake::success_result("scan done"),
        );
        let scan = scan.emitting_progress(3);
        let mut scan_started = scan.started();
        let scan_calls = scan.calls();
        scan.register(&mut tools);
        let (answer_release, answer_released) = support::fake::model_release();
        let child = child_fixture(
            &dir,
            &ConversationId::new("conv_00000000-0000-7000-8000-000000000002"),
            vec![
                vec![
                    FakeStep::Emit(started()),
                    FakeStep::Emit(transient_failure("R0 boom", Some(0))),
                ],
                tool_call_request(&support::fake::ScriptedCall {
                    id: "call-scan",
                    tool_id: "tool-scan",
                    name: "scan",
                    arguments: serde_json::json!({"mode": "deep"}),
                }),
                vec![
                    FakeStep::Emit(started()),
                    FakeStep::ParkUntilReleased(answer_released),
                    FakeStep::Emit(text("TOPOLOGY-ANSWER")),
                    FakeStep::Emit(completed()),
                ],
            ],
            tools,
            Vec::new(),
        )
        .await;
        let wiring = match topology {
            Topology::ObservationBroken => ObservationWiring::Broken,
            _ => ObservationWiring::Live,
        };
        let wired = launch_wired_child_full(
            &plane,
            &child,
            "inspect the workspace",
            None,
            "true",
            wiring,
            rustx::runtime::ApprovalMode::FullAccess,
        )
        .await;
        let subagent_id = wired.accepted.subagent_id.clone();

        let baseline = if let Topology::Stalled = topology {
            await_snapshot(
                &plane,
                &subagent_id,
                |snapshot| snapshot.state == SubagentState::Running,
                "the child record commits",
            )
            .await;
            Some(bridge.as_ref().expect("the stalled bridge").queued_total())
        } else {
            None
        };

        support::fake::await_started(&mut scan_started, "the scan tool starts").await;
        if matches!(topology, Topology::ObservationBroken) {
            let current = await_snapshot(
                &plane,
                &subagent_id,
                |snapshot| snapshot.state == SubagentState::Running,
                "the child record commits",
            )
            .await;
            assert_eq!(
                current.observation,
                rustx::runtime::subagent::SubagentObservation::default(),
                "a broken observation channel leaves the read model at the initial observation"
            );
        } else {
            let working = await_snapshot(
                &plane,
                &subagent_id,
                |snapshot| {
                    matches!(
                        snapshot.observation.activity,
                        SubagentActivity::ToolGroup { active: 1, representative: Some(crate::runtime::subagent::activity::SubagentToolRepresentative { ref tool_call_id, progress: Some(_), .. }) }
                            if *tool_call_id == ToolCallId::new("call-scan")
                    )
                },
                "the parked execution's live progress reaches the registry read model",
            )
            .await;
            assert_eq!(working.state, SubagentState::Running);
        }
        if let Some(baseline) = baseline {
            let bridge = bridge.as_ref().expect("the stalled bridge");
            assert_eq!(
                bridge.queued_activity(),
                1,
                "the parked activity lane retains one latest snapshot"
            );
            assert!(
                bridge.queued_total() <= baseline + 1,
                "the parked queue holds the reliable baseline plus at most one coalesced \
                 activity entry — pending observation state is O(active subagents), not \
                 O(activity updates): baseline {baseline}, queued {}",
                bridge.queued_total()
            );
        }

        scan_release.send_replace(true);
        answer_release.send_replace(true);
        let settled = plane
            .registry
            .wait_until_settled(&subagent_id)
            .await
            .expect("child settles");
        assert_eq!(settled.state, SubagentState::Succeeded);
        assert_eq!(
            settled.observation.activity,
            SubagentActivity::AwaitingActivity,
            "settlement resets the projection to neutral"
        );
        await_serve(wired.serve).await;
        assert_eq!(
            terminal_publications(&journal(&plane.store)),
            vec![SubagentTerminalState::Succeeded],
            "exactly one terminal publication in every topology"
        );

        match topology {
            Topology::Standalone | Topology::ObservationBroken => {
                assert_parent_terminal_publication(&plane, "TOPOLOGY-ANSWER");
            }
            Topology::Draining | Topology::Stalled => {
                await_journal_fact(
                    &plane.store,
                    1,
                    |event| matches!(event, RuntimeEvent::AttemptCompleted { .. }),
                    "the parent consumes the terminal inbound in an ordinary turn",
                )
                .await;
                let (_, parent_model) = parent_runtime.as_ref().expect("runtime plane");
                let mut sightings = 0_usize;
                for request in &parent_model.requests() {
                    for message in &request.messages {
                        let serialized = serde_json::to_string(message).expect("message json");
                        if serialized.contains("TOPOLOGY-ANSWER") {
                            sightings += 1;
                            assert!(
                                matches!(
                                    message,
                                    rustx::model::input::ModelInputMessage::Canonical(
                                        MessageBlock::User(user)
                                    ) if matches!(user.source, UserSource::Agent { .. })
                                ),
                                "the answer enters the parent context only as the canonical \
                                 Agent-authored terminal inbound: {serialized}"
                            );
                        }
                    }
                }
                assert_eq!(
                    sightings, 1,
                    "the canonical answer was adopted exactly once"
                );
            }
        }

        if let Topology::Stalled = topology {
            bridge.as_ref().expect("the stalled bridge").unpark();
        }
        if let Some(host) = &host {
            tokio::time::timeout(LIVENESS, async {
                loop {
                    let (snapshot, _) = host
                        .checkpoint()
                        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
                        .expect("projection snapshot");
                    if snapshot.agents.iter().any(|view| {
                        view.activation_id == subagent_id && view.observation == settled.observation
                    }) {
                        return;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the projection converges to the registry's latest observation");
        }

        let record = ExecutionRecord {
            requests: child
                .model
                .requests()
                .iter()
                .map(|request| {
                    let mut messages: Vec<serde_json::Value> = request
                        .messages
                        .iter()
                        .filter_map(|message| message.as_canonical())
                        .filter(|message| {
                            !matches!(
                                message,
                                MessageBlock::User(user)
                                    if matches!(user.kind, InboundKind::Context(_))
                            )
                        })
                        .map(|message| serde_json::to_value(message).expect("message json"))
                        .collect();
                    for message in &mut messages {
                        strip_timestamps(message);
                    }
                    serde_json::json!({
                        "model": request.model(),
                        "messages": messages,
                    })
                })
                .collect(),
            retries: count_events(&journal(&child.store), is_retry_scheduled),
            tool_calls: scan_calls.borrow().clone(),
            event_kinds: event_kinds(&journal(&child.store)),
        };
        child
            .runtime
            .shutdown()
            .await
            .expect("child runtime drains");
        if let Some((runtime, _)) = parent_runtime {
            runtime.shutdown().await.expect("parent runtime drains");
        }
        record
    }

    let standalone = Box::pin(run(
        "conv_11117c63-28d3-7f8d-88ff-b49c8225bfc1",
        Topology::Standalone,
    ))
    .await;
    let drained = Box::pin(run(
        "conv_11117c63-28d3-7f8d-88ff-b49c8225bfc1",
        Topology::Draining,
    ))
    .await;
    let stalled = Box::pin(run(
        "conv_11117c63-28d3-7f8d-88ff-b49c8225bfc1",
        Topology::Stalled,
    ))
    .await;
    let observation_broken = Box::pin(run(
        "conv_11117c63-28d3-7f8d-88ff-b49c8225bfc1",
        Topology::ObservationBroken,
    ))
    .await;

    assert_eq!(standalone.requests.len(), 3, "R0, R1, R2 all ran");
    assert_eq!(standalone.retries, 1, "one durable retry schedule");
    assert_eq!(standalone.tool_calls.len(), 1, "one tool execution");
    assert_eq!(
        standalone.tool_calls[0].arguments,
        serde_json::json!({"mode": "deep"})
    );
    assert_eq!(
        standalone, drained,
        "a draining runtime-client consumer changes nothing about the child's execution"
    );
    assert_eq!(
        standalone, stalled,
        "a stalled observation consumer changes nothing about the child's execution"
    );
    assert_eq!(
        standalone, observation_broken,
        "a broken observation transport changes nothing about the child's execution"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_parent_projection_coalesces_activity_and_converges() {
    let dir = inspection_tempdir().expect("temp root");
    let (parent, host) = parent_runtime_host_plane(
        &dir,
        "conv_a302f249-af50-7289-942e-c166d04125a4",
        vec![answer_script("PARENT-BACKPRESSURE-TURN")],
    )
    .await;
    let bridge = parent
        .runtime
        .installed_observation_bridge()
        .expect("the host installed the observation bridge");
    bridge.park();
    let mut tools = ToolRegistry::new();
    let (scan, scan_release) = FakeTool::parking(
        common::tool_policies(
            "scan",
            "tool-scan",
            rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
        ),
        support::fake::success_result("scan done"),
    );
    let scan = scan.emitting_progress(200);
    let mut scan_started = scan.started();
    scan.register(&mut tools);
    let (request_release, request_released) = support::fake::model_release();
    let mut first_request = vec![
        FakeStep::Emit(started()),
        FakeStep::ParkUntilReleased(request_released),
    ];
    first_request.extend(
        support::fake::tool_call_events(
            0,
            &support::fake::ScriptedCall {
                id: "call-scan",
                tool_id: "tool-scan",
                name: "scan",
                arguments: serde_json::json!({}),
            },
        )
        .into_iter()
        .map(FakeStep::Emit),
    );
    first_request.push(FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_39892d1e-9c40-71ba-8297-579c5f21bff7"),
        vec![first_request, answer_script("BACKPRESSURE-ANSWER")],
        tools,
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&parent.plane, &child, "inspect").await;
    let subagent_id = wired.accepted.subagent_id.clone();

    await_snapshot(
        &parent.plane,
        &subagent_id,
        |snapshot| snapshot.state == SubagentState::Running,
        "the child record commits",
    )
    .await;
    let baseline = bridge.queued_total();

    request_release.send_replace(true);
    support::fake::await_started(&mut scan_started, "the scan tool starts").await;
    let working = await_snapshot(
        &parent.plane,
        &subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::ToolGroup { active: 1, representative: Some(crate::runtime::subagent::activity::SubagentToolRepresentative { progress: Some(ref progress), .. }) }
                    if progress.message.as_deref() == Some("progress 199")
            )
        },
        "the newest reported revision reaches the registry read model",
    )
    .await;
    assert!(
        working.observation.revision >= 2,
        "activity really flowed across the wire: {:?}",
        working.observation
    );
    assert_eq!(
        bridge.queued_activity(),
        1,
        "200 revisions retain one latest activity snapshot"
    );
    assert!(
        bridge.queued_total() <= baseline + 1,
        "200 reported revisions, at most one queued activity entry: baseline {baseline}, queued {}",
        bridge.queued_total()
    );

    bridge.unpark();
    let converged = tokio::time::timeout(LIVENESS, async {
        loop {
            let latest = parent
                .plane
                .registry
                .snapshot(&subagent_id)
                .expect("child record")
                .observation;
            let (snapshot, _) = host
                .checkpoint()
                .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
                .expect("projection snapshot");
            let view = snapshot
                .agents
                .iter()
                .find(|view| view.activation_id == subagent_id)
                .expect("the child is in the projection");
            if view.observation.revision == latest.revision {
                break latest;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the projection converges to the registry's latest revision");
    let (snapshot, _) = host
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("projection snapshot");
    let view = snapshot
        .agents
        .iter()
        .find(|view| view.activation_id == subagent_id)
        .expect("the child is in the projection");
    assert_eq!(
        view.observation, converged,
        "the projected observation is the registry's latest, intermediates skipped"
    );

    scan_release.send_replace(true);
    let settled = parent
        .plane
        .registry
        .wait_until_settled(&subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(
        settled.observation.activity,
        SubagentActivity::AwaitingActivity,
        "settlement resets the projection to neutral"
    );
    await_serve(wired.serve).await;
    assert_eq!(
        terminal_publications(&journal(&parent.plane.store)),
        vec![SubagentTerminalState::Succeeded],
        "exactly one terminal publication"
    );
    await_journal_fact(
        &parent.plane.store,
        1,
        |event| matches!(event, RuntimeEvent::AttemptCompleted { .. }),
        "the parent consumes the terminal inbound in an ordinary turn",
    )
    .await;
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
    parent
        .runtime
        .shutdown()
        .await
        .expect("parent runtime drains");
}

async fn await_child_publication_fact<T>(
    subscription: &rustx::runtime_client::EventSubscription,
    conversation: &ConversationId,
    activation: &SubagentId,
    description: &str,
    predicate: impl Fn(&rustx::runtime_client::RuntimeClientEvent) -> Option<T>,
) -> T {
    tokio::time::timeout(LIVENESS, async {
        loop {
            let rustx::runtime_client::EventDelivery::Event(record) = subscription.next().await
            else {
                panic!("{description}: Child publication stopped or requires repair");
            };
            let (actual_conversation, actual_activation) = match record.event.as_ref() {
                rustx::runtime_client::RuntimeClientEvent::ProjectionTransition {
                    metadata,
                    ..
                } => (
                    &metadata.read_cut.conversation_id,
                    metadata.read_cut.activation_id.as_ref(),
                ),
                rustx::runtime_client::RuntimeClientEvent::ProjectionDelta { metadata, .. } => (
                    &metadata.read_cut.conversation_id,
                    metadata.read_cut.activation_id.as_ref(),
                ),
                _ => panic!("complete native Child transition"),
            };
            assert_eq!(actual_conversation, conversation);
            assert_eq!(actual_activation, Some(activation));
            if let Some(value) = record.event.facts().iter().find_map(&predicate) {
                return value;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{description}: Child publication did not arrive"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn foreground_tool_progress_projects_live_and_returns_to_neutral() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_fd5f1ca7-c1e6-7664-9d06-c5d40791b868");
    let catalog = rustx::local_runtime::session::SessionCatalog::create(
        &plane.runtime_root,
        &rustx::local_runtime::session::SessionPersistentState::from_input(
            &rustx::local_runtime::SessionConfigInput::new(dir.path().join("child-workspace")),
        ),
    )
    .unwrap();
    let session = catalog.persisted_session_ids()[0].clone();
    let child_conversation_id = catalog.lineage(&session, None).unwrap().0.conversation_id;
    let mut tools = ToolRegistry::new();
    let (phased, gates) = FakeTool::parking_phases(
        common::tool_policies(
            "phased",
            "tool-phased",
            rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
        ),
        support::fake::success_result("phased done"),
        &["phase 1", "phase 2"],
    );
    let mut phased_started = phased.started();
    phased.register(&mut tools);
    let (answer_release, answer_released) = support::fake::model_release();
    let child_artifacts = ChildFixtureStorage {
        artifacts: catalog.allocation_path(&session, &child_conversation_id),
        database: Some(catalog.database_path(&session)),
    };
    let child = child_fixture_scoped_at(
        &dir,
        &child_conversation_id,
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-phased",
                tool_id: "tool-phased",
                name: "phased",
                arguments: serde_json::json!({}),
            }),
            vec![
                FakeStep::Emit(started()),
                FakeStep::ParkUntilReleased(answer_released),
                FakeStep::Emit(text("LIVE-PROGRESS-ANSWER")),
                FakeStep::Emit(completed()),
            ],
        ],
        tools,
        Vec::new(),
        child_artifacts,
        Some(SubagentId::for_conversation(
            plane.store.conversation_id(),
            1,
        )),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;
    let subagent_id = wired.accepted.subagent_id.clone();

    support::fake::await_started(&mut phased_started, "the phased tool starts").await;
    await_journal_fact(
        &child.store,
        1,
        |event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }),
        "the tool start fact commits",
    )
    .await;
    let initial = await_snapshot(
        &plane,
        &subagent_id,
        |snapshot| {
            snapshot.observation.activity
                == SubagentActivity::ToolGroup {
                    active: 1,
                    representative: Some(
                        crate::runtime::subagent::activity::SubagentToolRepresentative {
                            tool_call_id: ToolCallId::new("call-phased"),
                            tool_id: rustx::runtime::identity::ToolId::new("tool-phased"),
                            progress: None,
                        },
                    ),
                }
        },
        "the parked execution projects its Tool identity without progress",
    )
    .await;
    assert_eq!(initial.state, SubagentState::Running);
    assert_eq!(initial.observation.counters.tool_executions, 0);

    let (progress_observer, _) = child
        .host
        .attach_read_only(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("read-only Child publication observer");
    let progress_events = progress_observer
        .subscribe_events(rustx::runtime_client::RuntimeClientCursor::new(0))
        .expect("Child native publication subscription");
    let (progress_attempt, progress_occurrence) = await_child_publication_fact(
        &progress_events,
        &child_conversation_id,
        &subagent_id,
        "the Child publishes its actual Started occurrence",
        |fact| match fact {
            rustx::runtime_client::RuntimeClientEvent::ToolExecutionStarted {
                attempt_id,
                occurrence: Some(occurrence),
                tool_call_id: Some(call),
                ..
            } if call.as_str() == "call-phased" => Some((attempt_id.clone(), occurrence.clone())),
            _ => None,
        },
    )
    .await;
    assert!(matches!(
        progress_occurrence.locator,
        rustx::observation::content::CanonicalContentLocator::ByLedgerPosition { .. }
    ));

    gates[0].send_replace(true);
    let phase_one = await_snapshot(
        &plane,
        &subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::ToolGroup { active: 1, representative: Some(crate::runtime::subagent::activity::SubagentToolRepresentative { ref tool_call_id, progress: Some(ref progress), .. }) }
                    if *tool_call_id == ToolCallId::new("call-phased")
                        && progress.message.as_deref() == Some("phase 1")
            )
        },
        "the first phase projects live while the tool is unfinished",
    )
    .await;
    assert_eq!(phase_one.state, SubagentState::Running);
    await_child_publication_fact(
        &progress_events,
        &child_conversation_id,
        &subagent_id,
        "the Child publishes phase 1 at its exact occurrence",
        |fact| match fact {
            rustx::runtime_client::RuntimeClientEvent::ToolExecutionProgress {
                attempt_id,
                occurrence: Some(occurrence),
                progress,
                execution_id: None,
                ..
            } if *attempt_id == progress_attempt
                && *occurrence == progress_occurrence
                && progress.message.as_deref() == Some("phase 1") =>
            {
                Some(())
            }
            _ => None,
        },
    )
    .await;
    child.host.detach(progress_observer.attachment_id());
    let mid_execution = journal(&child.store);
    assert_eq!(
        count_events(&mid_execution, |event| matches!(
            event,
            RuntimeEvent::ToolExecutionCompleted { .. } | RuntimeEvent::ToolExecutionFailed { .. }
        )),
        0,
        "the tool is provably unfinished while its live progress projects"
    );
    assert_eq!(
        count_events(&mid_execution, |event| matches!(
            event,
            RuntimeEvent::ToolExecutionProgress { .. }
        )),
        0,
        "live progress is never durable before batch settlement"
    );

    // The retained internal inspection route: the child-owned read-only
    // Runtime Client JSONL endpoint on the identity-derived Unix socket,
    // attached while the child is still running. The durable store
    // intentionally has no progress fact yet, so only the child's live
    // projection can answer the snapshot below.
    let socket_path = crate::runtime::subagent::child_conversation_inspection_socket_path(
        &plane.runtime_root,
        &child_conversation_id,
    );
    let mut live_server =
        rustx::local_runtime::live_inspection::LiveConversationInspectionServer::bind(
            socket_path.clone(),
            child.host.clone(),
            subagent_id.clone(),
        )
        .expect("child live inspection endpoint");
    let model_requests = child.model.requests().len();
    let (mut client_lines, mut client_writer) = connect_live_inspection(&socket_path).await;
    let response = live_inspection_call(
        &mut client_lines,
        &mut client_writer,
        rustx::runtime_client::RuntimeClientRequest::Initialize {
            id: rustx::runtime_client::RequestId::new(1),
            protocol_version: rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
        },
    )
    .await;
    let rustx::runtime_client::RuntimeClientResult::Initialized {
        conversation_id: attached_id,
        ..
    } = response.result.expect("live inspection initialized")
    else {
        panic!("live inspection returned an unexpected initialization result");
    };
    assert_eq!(
        attached_id, child_conversation_id,
        "the exact running child"
    );

    for (id, request) in [
        (
            2,
            rustx::runtime_client::RuntimeClientRequest::CancelCurrentAttempt {
                id: rustx::runtime_client::RequestId::new(2),
            },
        ),
        (
            3,
            rustx::runtime_client::RuntimeClientRequest::SubmitInbound {
                id: rustx::runtime_client::RequestId::new(3),
                content: vec![rustx::message::types::UserContentBlock::Text(
                    rustx::message::content::TextBlock {
                        text: "an inspector must not start a turn".to_owned(),
                    },
                )],
            },
        ),
    ] {
        let response = live_inspection_call(&mut client_lines, &mut client_writer, request).await;
        assert_eq!(response.id.get(), id);
        assert!(matches!(
            response.error,
            Some(rustx::runtime_client::RuntimeClientError::InvalidState { message })
                if message == "conversation inspection is read-only"
        ));
    }

    let snapshot = live_inspection_snapshot(&mut client_lines, &mut client_writer, 4).await;
    let Some(attempt) = snapshot.attempt.as_ref() else {
        panic!("the live inspection snapshot has no running attempt");
    };
    assert!(matches!(
        &attempt.phase,
        rustx::runtime_client::RuntimeClientAttemptPhase::Running
    ));
    assert!(
        attempt.foreground.iter().any(|execution| {
            execution.call_id == Some(ToolCallId::new("call-phased"))
                && matches!(
                    &execution.state,
                    rustx::observation::tool::ForegroundToolState::Running {
                        progress: Some(progress),
                        ..
                    } if progress.message.as_deref() == Some("phase 1")
                )
        }),
        "the running inspector reads non-durable foreground progress from the child's live projection: slots={:?}, source={}",
        attempt.foreground,
        child.host.inner.projection_source_debug(),
    );

    drop(client_lines);
    drop(client_writer);
    let (mut client_lines, mut client_writer) = connect_live_inspection(&socket_path).await;
    let response = live_inspection_call(
        &mut client_lines,
        &mut client_writer,
        rustx::runtime_client::RuntimeClientRequest::Initialize {
            id: rustx::runtime_client::RequestId::new(5),
            protocol_version: rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION,
        },
    )
    .await;
    assert!(matches!(
        response.result,
        Some(rustx::runtime_client::RuntimeClientResult::Initialized { ref conversation_id, .. })
            if *conversation_id == child_conversation_id
    ));
    let snapshot = live_inspection_snapshot(&mut client_lines, &mut client_writer, 6).await;
    assert!(matches!(
        snapshot.attempt.as_ref().map(|attempt| &attempt.phase),
        Some(rustx::runtime_client::RuntimeClientAttemptPhase::Running)
    ));
    let response = live_inspection_call(
        &mut client_lines,
        &mut client_writer,
        rustx::runtime_client::RuntimeClientRequest::Detach {
            id: rustx::runtime_client::RequestId::new(7),
        },
    )
    .await;
    assert_eq!(
        response.result,
        Some(rustx::runtime_client::RuntimeClientResult::Detached)
    );
    drop(client_lines);
    drop(client_writer);
    assert_eq!(
        child.model.requests().len(),
        model_requests,
        "inspection never issues a model request"
    );
    let (mut held_lines, _held_writer) = connect_live_inspection(&socket_path).await;

    gates[1].send_replace(true);
    let phase_two = await_snapshot(
        &plane,
        &subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::ToolGroup { active: 1, representative: Some(crate::runtime::subagent::activity::SubagentToolRepresentative { ref tool_call_id, progress: Some(ref progress), .. }) }
                    if *tool_call_id == ToolCallId::new("call-phased")
                        && progress.message.as_deref() == Some("phase 2")
            )
        },
        "the second phase becomes the latest live projection",
    )
    .await;
    assert!(
        phase_two.observation.revision > phase_one.observation.revision,
        "revisions are strictly increasing across applied transitions"
    );

    gates[2].send_replace(true);
    let completing = await_snapshot(
        &plane,
        &subagent_id,
        |snapshot| snapshot.observation.counters.tool_executions == 1,
        "the tool completion counter applies",
    )
    .await;
    assert!(
        !matches!(
            completing.observation.activity,
            SubagentActivity::ToolGroup {
                active: 1,
                representative: Some(
                    crate::runtime::subagent::activity::SubagentToolRepresentative { .. }
                )
            }
        ),
        "no progress outlives the completion: {:?}",
        completing.observation.activity
    );

    answer_release.send_replace(true);
    let settled = plane
        .registry
        .wait_until_settled(&subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(
        settled.observation.activity,
        SubagentActivity::AwaitingActivity
    );
    assert_eq!(settled.observation.counters.tool_executions, 1);
    await_serve(wired.serve).await;
    // Shutdown settles every connection task: the held connection observes
    // EOF, the exact routing socket is removed, and nothing can attach.
    tokio::time::timeout(LIVENESS, live_server.shutdown())
        .await
        .expect("live inspection shutdown settles held connections")
        .expect("the listener joins successfully");
    assert!(
        tokio::time::timeout(LIVENESS, held_lines.next_line())
            .await
            .expect("the held connection closes")
            .expect("clean close")
            .is_none(),
        "shutdown closes a held inspection connection"
    );
    assert!(!socket_path.exists(), "shutdown removes the routing socket");
    assert!(
        tokio::net::UnixStream::connect(&socket_path).await.is_err(),
        "nothing attaches after shutdown"
    );
    assert_eq!(
        terminal_publications(&journal(&plane.store)),
        vec![SubagentTerminalState::Succeeded]
    );
    assert_parent_terminal_publication(&plane, "LIVE-PROGRESS-ANSWER");

    let events = journal(&child.store);
    let started_pos = events
        .iter()
        .position(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
        .expect("the start fact committed");
    let completed_pos = events
        .iter()
        .position(|event| matches!(event, RuntimeEvent::ToolExecutionCompleted { .. }))
        .expect("the completion fact committed");
    let progress_positions: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| matches!(event, RuntimeEvent::ToolExecutionProgress { .. }))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        progress_positions,
        vec![completed_pos - 2, completed_pos - 1],
        "the durable progress facts commit immediately before the completion fact: {:?}",
        event_kinds(&events)
    );
    assert!(
        started_pos < progress_positions[0],
        "the durable progress facts commit after the start fact"
    );
    let payloads: Vec<Option<String>> = progress_positions
        .iter()
        .map(|&index| match &events[index] {
            RuntimeEvent::ToolExecutionProgress { progress, .. } => progress.message.clone(),
            _ => unreachable!("the positions were selected on this variant"),
        })
        .collect();
    assert_eq!(
        payloads,
        vec![Some("phase 1".to_owned()), Some("phase 2".to_owned())],
        "the durable payloads are the bounded reports, in observation order"
    );
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fresh_request_after_a_retry_projects_retry_zero() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_9e749cd5-a623-7c43-aa5e-5806aaa85b40");
    let mut tools = ToolRegistry::new();
    FakeTool::new(
        common::tool_policies(
            "probe",
            "tool-probe",
            rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
        ),
        support::fake::success_result("probe done"),
    )
    .register(&mut tools);
    let (answer_release, answer_released) = support::fake::model_release();
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_2f56b3b0-6029-794e-8b2f-f7ba78375068"),
        vec![
            vec![
                FakeStep::Emit(started()),
                FakeStep::Emit(transient_failure("R0 boom", Some(0))),
            ],
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-probe",
                tool_id: "tool-probe",
                name: "probe",
                arguments: serde_json::json!({}),
            }),
            vec![
                FakeStep::Emit(started()),
                FakeStep::ParkUntilReleased(answer_released),
                FakeStep::Emit(text("RETRY-ZERO-ANSWER")),
                FakeStep::Emit(completed()),
            ],
        ],
        tools,
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;

    let fresh = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::Model { .. }
            ) && snapshot.observation.counters.model_requests == 3
        },
        "the fresh answer request projects Model activity",
    )
    .await;
    assert_eq!(fresh.state, SubagentState::Running);
    let SubagentActivity::Model { retry, .. } = &fresh.observation.activity else {
        unreachable!("the predicate matched a Model activity");
    };
    assert_eq!(
        *retry, 0,
        "a fresh request never inherits an earlier retry's ordinal"
    );
    assert_eq!(
        fresh.observation.counters.model_retries, 1,
        "the retry counter is genuinely cumulative"
    );
    assert_eq!(
        count_events(&journal(&child.store), is_retry_scheduled),
        1,
        "the durable authority agrees: exactly one retry was scheduled"
    );

    answer_release.send_replace(true);
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(settled.observation.counters.model_requests, 3);
    assert_eq!(settled.observation.counters.model_retries, 1);
    await_serve(wired.serve).await;
    assert_parent_terminal_publication(&plane, "RETRY-ZERO-ANSWER");
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn activity_frames_commit_no_parent_journal_facts() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_d933f2dd-c757-73db-978b-5a0eb50843e8");
    let mut tools = ToolRegistry::new();
    let (scan, scan_release) = FakeTool::parking(
        common::tool_policies(
            "scan",
            "tool-scan",
            rustx::tools::types::ToolExecutionPolicy::ForegroundOnly,
        ),
        support::fake::success_result("scan done"),
    );
    let mut scan_started = scan.started();
    scan.register(&mut tools);
    let (answer_release, answer_released) = support::fake::model_release();
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_cc4fcedc-f877-7abd-8028-2d88e9d079b7"),
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-scan",
                tool_id: "tool-scan",
                name: "scan",
                arguments: serde_json::json!({}),
            }),
            vec![
                FakeStep::Emit(started()),
                FakeStep::ParkUntilReleased(answer_released),
                FakeStep::Emit(text("JOURNAL-ISOLATION-ANSWER")),
                FakeStep::Emit(completed()),
            ],
        ],
        tools,
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;
    support::fake::await_started(&mut scan_started, "the scan tool starts").await;
    let running = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::ToolGroup { active: 1, representative: Some(crate::runtime::subagent::activity::SubagentToolRepresentative { ref tool_call_id, .. }) }
                    if *tool_call_id == ToolCallId::new("call-scan")
            )
        },
        "the parked tool execution projects Tool activity",
    )
    .await;
    assert!(running.observation.revision > 1);
    scan_release.send_replace(true);
    let completing = await_snapshot(
        &plane,
        &wired.accepted.subagent_id,
        |snapshot| snapshot.observation.counters.tool_executions == 1,
        "the tool completion counter is applied before the terminal",
    )
    .await;
    answer_release.send_replace(true);
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert!(
        settled.observation.revision > completing.observation.revision,
        "completion and the terminal reset advanced the revision further"
    );
    assert_eq!(settled.observation.counters.tool_executions, 1);
    await_serve(wired.serve).await;

    let parent_events = journal(&plane.store);
    assert_eq!(
        event_kinds(&parent_events),
        vec![
            "subagent_ownership_committed".to_owned(),
            "subagent_terminal_published".to_owned(),
        ],
        "the parent journal holds the lifecycle facts and nothing else"
    );
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_activity_never_enters_the_parent_model_context() {
    let dir = inspection_tempdir().expect("temp root");
    let parent = parent_runtime_plane(
        &dir,
        "conv_789c0434-30c8-7ad9-bd0b-8ca0693eac95",
        vec![answer_script("PARENT-178-TURN")],
    )
    .await;
    let mut tools = ToolRegistry::new();
    FakeTool::new(
        common::tool_policies(
            "scan178",
            "tool-178-secret",
            rustx::tools::types::ToolExecutionPolicy::BackgroundOnly,
        ),
        support::fake::success_result("scan done"),
    )
    .register(&mut tools);
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_31d90518-8792-7046-8a88-c89d2bc0d324"),
        vec![
            tool_call_request(&support::fake::ScriptedCall {
                id: "call-178-secret",
                tool_id: "tool-178-secret",
                name: "scan178",
                arguments: serde_json::json!({}),
            }),
            answer_script("CHILD-178-ANSWER-MARKER"),
        ],
        tools,
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&parent.plane, &child, "inspect").await;
    let settled = parent
        .plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    await_serve(wired.serve).await;

    await_journal_fact(
        &parent.plane.store,
        1,
        |event| matches!(event, RuntimeEvent::AttemptCompleted { .. }),
        "the parent consumes the terminal inbound in an ordinary turn",
    )
    .await;

    let requests = parent.model.requests();
    assert!(
        !requests.is_empty(),
        "the parent really called its model for the continuation"
    );
    let mut answer_sightings = 0_usize;
    for request in &requests {
        let serialized = serde_json::to_string(request).expect("request json");
        for marker in ["call-178-secret", "tool-178-secret", "scan178"] {
            assert!(
                !serialized.contains(marker),
                "child activity identifiers never enter the parent model context: {serialized}"
            );
        }
        for message in &request.messages {
            let serialized = serde_json::to_string(message).expect("message json");
            if serialized.contains("CHILD-178-ANSWER-MARKER") {
                answer_sightings += 1;
                assert!(
                    matches!(
                        message,
                        rustx::model::input::ModelInputMessage::Canonical(
                            MessageBlock::User(user)
                        ) if matches!(user.source, UserSource::Agent { .. })
                    ),
                    "the child answer enters the parent context only as the canonical \
                     Agent-authored terminal inbound: {serialized}"
                );
            }
        }
    }
    assert!(
        answer_sightings > 0,
        "the parent really consumed the child answer through the canonical inbound"
    );
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
    parent
        .runtime
        .shutdown()
        .await
        .expect("parent runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_successful_answer_never_enters_the_observation_plane() {
    const ANSWER: &str = "OBS-178-RESULT-SECRET";

    #[derive(Default)]
    struct RecordingObserver(std::sync::Mutex<Vec<SubagentSnapshot>>);
    impl SubagentObserver for RecordingObserver {
        fn on_snapshot(
            &self,
            _agent: Option<&rustx::runtime::subagent::AgentSnapshot>,
            snapshot: &SubagentSnapshot,
            _cut: crate::runtime::identity::ObservationCollectionCut,
            _ordinal: Option<u64>,
        ) {
            self.0
                .lock()
                .expect("recording lock")
                .push(snapshot.clone());
        }
    }

    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_36a1b005-528a-75f5-ae6b-5beb5ceb7829");
    let recorded = Arc::new(RecordingObserver::default());
    plane
        .registry
        .install_observer_and_agent_snapshots(Arc::clone(&recorded) as Arc<dyn SubagentObserver>);
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_ece31631-4cc9-772b-8aab-e3433f26747a"),
        vec![answer_script(ANSWER)],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    await_serve(wired.serve).await;

    let snapshots = recorded.0.lock().expect("recording lock").clone();
    assert!(
        snapshots
            .iter()
            .any(|snapshot| snapshot.observation.revision > 0),
        "activity frames were really applied during the run"
    );
    for snapshot in &snapshots {
        let serialized = serde_json::to_string(snapshot).expect("snapshot json");
        assert!(
            !serialized.contains(ANSWER),
            "no published snapshot — lifecycle or activity — ever carries the answer: {serialized}"
        );
    }

    let view = crate::runtime_client::projection::views::agent_view(
        &plane
            .registry
            .agent_snapshot(&settled.child_agent_id)
            .expect("Agent owner"),
        &settled,
    );
    let serialized = serde_json::to_string(&view).expect("client view json");
    assert!(
        !serialized.contains(ANSWER),
        "the Runtime Client subagent view never carries the answer: {serialized}"
    );
    assert_eq!(view.detail, None);
    assert_eq!(
        view.observation.activity,
        SubagentActivity::AwaitingActivity
    );

    assert_parent_terminal_publication(&plane, ANSWER);
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn snapshot_repair_serves_the_latest_subagent_observation() {
    let dir = inspection_tempdir().expect("temp root");
    let (parent, host) = parent_runtime_host_plane(
        &dir,
        "conv_112418f3-578e-706b-b917-7950d19a8036",
        vec![answer_script("PARENT-178-DONE")],
    )
    .await;
    let (release, released) = support::fake::model_release();
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_368c0d6b-0358-74ae-8fa5-14e38e60c42a"),
        vec![vec![
            FakeStep::Emit(started()),
            FakeStep::ParkUntilReleased(released),
            FakeStep::Emit(text("REPAIR-ANSWER")),
            FakeStep::Emit(completed()),
        ]],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&parent.plane, &child, "inspect").await;

    let live = await_snapshot(
        &parent.plane,
        &wired.accepted.subagent_id,
        |snapshot| {
            matches!(
                snapshot.observation.activity,
                SubagentActivity::Model { .. }
            )
        },
        "the in-flight model request projects Model activity",
    )
    .await;
    tokio::time::timeout(LIVENESS, async {
        loop {
            let (snapshot, _) = host
                .checkpoint()
                .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
                .expect("projection snapshot");
            if snapshot
                .agents
                .iter()
                .any(|view| view.observation == live.observation)
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the host projection folds the activity observation");

    let (attachment, initialized) = host
        .attach(rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION)
        .expect("attach");
    assert!(
        matches!(
            initialized,
            rustx::runtime_client::RuntimeClientResult::Initialized { .. }
        ),
        "attach initializes: {initialized:?}"
    );
    let snapshot = attachment_checkpoint(&attachment).snapshot;
    let view = snapshot
        .agents
        .iter()
        .find(|view| view.activation_id == wired.accepted.subagent_id)
        .expect("the child is in the snapshot");
    assert_eq!(
        view.observation, live.observation,
        "the repaired snapshot serves the latest observation"
    );
    assert_eq!(
        view.execution_profile,
        Some(SubagentExecutionProfile {
            model: "local/model".to_owned(),
            profile: None,
        }),
        "the redacted profile repairs with the snapshot"
    );
    assert_eq!(view.started_at, live.started_at);
    assert_eq!(
        view.activation_state,
        rustx::runtime::subagent::SubagentState::Running
    );

    let response =
        attachment.handle_request(rustx::runtime_client::RuntimeClientRequest::CheckpointGet {
            id: rustx::runtime_client::RequestId::new(1),
        });
    let Some(rustx::runtime_client::RuntimeClientResult::Checkpoint { checkpoint }) =
        response.result
    else {
        panic!("checkpoint succeeds: {response:?}");
    };
    assert_eq!(
        checkpoint
            .snapshot
            .agents
            .iter()
            .find(|view| view.activation_id == wired.accepted.subagent_id)
            .expect("the child is in the snapshot")
            .observation,
        live.observation
    );

    release.send_replace(true);
    let settled = parent
        .plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    await_serve(wired.serve).await;
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
    parent
        .runtime
        .shutdown()
        .await
        .expect("parent runtime drains");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_snapshot_projects_only_the_frozen_execution_profile() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_4781943a-d0c2-79ab-a6e5-d4790aed5fdb");
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_6a793afb-327f-7220-8a50-c38b7b8a04c9"),
        vec![answer_script("PROFILE-ANSWER")],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "inspect").await;

    let snapshot = plane
        .registry
        .snapshot(&wired.accepted.subagent_id)
        .expect("child record");
    let expected = SubagentExecutionProfile::from_frozen(&resolved_child_spec("conformance").model);
    assert_eq!(
        snapshot.profile.as_deref(),
        Some(&expected),
        "the profile is derived from the frozen child specification"
    );
    let serialized = serde_json::to_string(&snapshot.profile).expect("profile json");
    for secret in ["test-only-secret", "127.0.0.1"] {
        assert!(
            !serialized.contains(secret),
            "no credential or endpoint material crosses into the profile: {serialized}"
        );
    }

    let view = crate::runtime_client::projection::views::agent_view(
        &plane
            .registry
            .agent_snapshot(&snapshot.child_agent_id)
            .expect("Agent owner"),
        &snapshot,
    );
    assert_eq!(view.execution_profile, snapshot.profile.as_deref().cloned());
    let wire = serde_json::to_value(&view).expect("view json");
    assert_eq!(wire["execution_profile"]["model"], "local/model");
    assert!(
        wire.get("profile").is_none(),
        "the obsolete profile key is absent: {wire}"
    );

    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("child settles");
    assert_eq!(settled.state, SubagentState::Succeeded);
    assert_eq!(
        settled.profile, snapshot.profile,
        "the frozen profile survives settlement unchanged"
    );
    await_serve(wired.serve).await;
    child
        .runtime
        .shutdown()
        .await
        .expect("child runtime drains");
}

fn parking_answer_script(
    answer: &str,
    release: tokio::sync::watch::Receiver<bool>,
) -> Vec<FakeStep> {
    vec![
        FakeStep::Emit(started()),
        FakeStep::Emit(text(answer)),
        FakeStep::ParkUntilReleased(release),
        FakeStep::Emit(completed()),
    ]
}

async fn await_model_parks(model: &Arc<FakeModel>, count: u64) {
    let mut parks = model.parks();
    tokio::time::timeout(LIVENESS, parks.wait_for(|parked| *parked >= count))
        .await
        .expect("child model park liveness")
        .expect("child model park watch");
}

fn child_parent_authored_texts(child: &ChildFixture) -> Vec<String> {
    child_canonical_messages(child)
        .into_iter()
        .filter_map(|block| match block {
            MessageBlock::User(user) if matches!(user.source, UserSource::Agent { .. }) => Some(
                user.content
                    .iter()
                    .filter_map(|content| match content {
                        UserContentBlock::Text(text) => Some(text.text.as_str()),
                        _ => None,
                    })
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect()
}

fn request_carries_user_text(request: &rustx::model::ModelRequest, wanted: &str) -> bool {
    request.messages.iter().any(|message| {
        matches!(
            message,
            rustx::model::input::ModelInputMessage::Canonical(MessageBlock::User(user))
                if user.content.iter().any(|content| matches!(
                    content,
                    UserContentBlock::Text(text) if text.text == wanted
                ))
        )
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_steer_is_consumed_by_the_same_child_conversation_and_agent_loop() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_70bbecdd-3617-7fdf-b79d-bb3881570201");
    let (release, released) = support::fake::model_release();
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_ff01502f-ec03-77a1-8ef2-596a71855fe5"),
        vec![
            parking_answer_script("working", released),
            answer_script("final answer after steering"),
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "survey the cancellation plane").await;
    await_model_parks(&child.model, 1).await;

    let accepted = plane
        .registry
        .send_message(
            &wired.accepted.child_agent_id,
            "Focus on cancellation ownership and ignore TUI code.",
            crate::runtime::subagent::AgentActivationOrigin::ClientControl,
            rustx::runtime::subagent::ActivationPermissions::new(
                rustx::runtime::types::ApprovalMode::FullAccess,
                &std::collections::BTreeMap::new(),
            ),
            CancellationSignal::new(),
        )
        .await
        .expect("the running child durably accepts the guidance");
    assert_eq!(
        accepted.activation_id, wired.accepted.subagent_id,
        "steering names the SAME child; it never allocates another identity"
    );
    assert_eq!(accepted.agent_id, wired.accepted.child_agent_id);

    release.send(true).expect("release the parked child model");
    await_serve(wired.serve).await;
    let settled = plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("terminal settlement");
    assert_eq!(settled.state, SubagentState::Succeeded);

    assert_eq!(
        child_parent_authored_texts(&child),
        vec![
            "survey the cancellation plane".to_owned(),
            "Focus on cancellation ownership and ignore TUI code.".to_owned(),
        ],
    );
    let requests = child.model.requests();
    assert_eq!(requests.len(), 2, "exactly one further ordinary model turn");
    assert!(
        !request_carries_user_text(
            &requests[0],
            "Focus on cancellation ownership and ignore TUI code."
        ),
        "the in-flight turn is never rewritten: v1 steering interrupts nothing"
    );
    assert!(
        request_carries_user_text(
            &requests[1],
            "Focus on cancellation ownership and ignore TUI code."
        ),
        "the steer becomes visible at the next ordinary Agent Loop boundary"
    );

    let child_events = journal(&child.store);
    assert_eq!(
        count_events(&child_events, |event| matches!(
            event,
            RuntimeEvent::AttemptStarted { .. }
        )),
        1,
        "the steer is consumed by the ORDINARY loop of the existing attempt: \
         no second attempt, no second Agent Loop"
    );
    assert_eq!(
        plane.registry.all_snapshots().len(),
        1,
        "steering creates no second registry record"
    );
    let parent_events = journal(&plane.store);
    assert_eq!(
        count_events(&parent_events, |event| matches!(
            event,
            RuntimeEvent::SubagentOwnershipCommitted { .. }
        )),
        1,
        "steering commits no second ownership and spawns no second child"
    );
    assert_eq!(
        terminal_publications(&parent_events),
        vec![SubagentTerminalState::Succeeded],
        "exactly one terminal publication"
    );
    assert_parent_terminal_publication(&plane, "final answer after steering");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn accepted_steers_are_observed_in_their_durable_acceptance_order() {
    let dir = inspection_tempdir().expect("temp root");
    let plane = standalone_parent_plane(&dir, "conv_804e7c5c-0eb9-761c-87f8-2f107fa4d3cd");
    let (release, released) = support::fake::model_release();
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_a513094f-a62a-75be-8e69-25d0c1c86794"),
        vec![
            parking_answer_script("working", released),
            answer_script("done"),
        ],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let wired = launch_wired_child(&plane, &child, "the delegated task").await;
    await_model_parks(&child.model, 1).await;

    for message in ["steer A", "steer B", "steer C"] {
        plane
            .registry
            .send_message(
                &wired.accepted.child_agent_id,
                message,
                crate::runtime::subagent::AgentActivationOrigin::ClientControl,
                rustx::runtime::subagent::ActivationPermissions::new(
                    rustx::runtime::types::ApprovalMode::FullAccess,
                    &std::collections::BTreeMap::new(),
                ),
                CancellationSignal::new(),
            )
            .await
            .unwrap_or_else(|error| panic!("{message} is accepted: {error}"));
    }

    release.send(true).expect("release the parked child model");
    await_serve(wired.serve).await;
    plane
        .registry
        .wait_until_settled(&wired.accepted.subagent_id)
        .await
        .expect("terminal settlement");

    assert_eq!(
        child_parent_authored_texts(&child),
        vec![
            "the delegated task".to_owned(),
            "steer A".to_owned(),
            "steer B".to_owned(),
            "steer C".to_owned(),
        ],
        "the child observes the accepted steers in acceptance order, never reordered"
    );
    let requests = child.model.requests();
    assert_eq!(requests.len(), 2);
    for message in ["steer A", "steer B", "steer C"] {
        assert!(
            request_carries_user_text(&requests[1], message),
            "the ordinary continuation turn observed {message}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goal350_subagent_terminal_publication_wakes_next_continuation() {
    let dir = inspection_tempdir().unwrap();
    let (parent, _) = compose_parent_runtime_plane(
        &dir,
        "conv_45000000-0000-7000-8000-000000000005",
        vec![
            answer_script("Owned result received"),
            vec![FakeStep::ParkUntilCancelled],
        ],
        false,
        true,
        None,
        crate::runtime::conversation_runtime::ConversationRole::Root,
    )
    .await;
    let (finish, wait) = support::fake::model_release();
    let mut script = vec![FakeStep::ParkUntilReleased(wait)];
    script.extend(answer_script("Owned child finished"));
    let child = child_fixture(
        &dir,
        &ConversationId::new("conv_45000000-0000-7000-8000-000000000006"),
        vec![script],
        ToolRegistry::new(),
        Vec::new(),
    )
    .await;
    let mut child_parked = child.model.parked();
    let wired = launch_wired_child(&parent.plane, &child, "owned progress").await;
    tokio::time::timeout(LIVENESS, child_parked.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    parent
        .runtime
        .control_goal(rustx::goal::GoalControl::Create {
            objective: "Use the child result".into(),
            budget: 2,
        })
        .unwrap();
    parent.runtime.admit_now_for_test();
    assert_eq!(
        parent.model.requests(),
        [] as [crate::model::types::ModelRequest; 0]
    );
    assert_eq!(
        parent
            .plane
            .store
            .load_goal()
            .unwrap()
            .unwrap()
            .autonomous_rounds_consumed,
        0
    );
    let mut parked = parent.model.parked();
    finish.send(true).unwrap();
    tokio::time::timeout(LIVENESS, parked.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(parent.model.requests().len(), 2);
    assert_eq!(
        parent
            .plane
            .store
            .load_goal()
            .unwrap()
            .unwrap()
            .autonomous_rounds_consumed,
        1
    );
    assert!(parent.model.requests()[1].messages.iter().any(|m| matches!(m.as_canonical(), Some(MessageBlock::User(u)) if matches!(u.kind, InboundKind::GoalContinuation(_)))));
    assert_eq!(
        terminal_publications(&journal(&parent.plane.store)),
        vec![SubagentTerminalState::Succeeded]
    );
    await_serve(wired.serve).await;
    child.runtime.shutdown().await.unwrap();
    parent.runtime.shutdown().await.unwrap();
}

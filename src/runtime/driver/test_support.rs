use rustx_session::observation::EnvelopeNativeObservation;
pub(super) use std::sync::Arc;

pub(super) fn fixture_activation(
    runtime: &crate::tools::runtime::ConversationToolRuntime,
) -> crate::capabilities::AgentActivation {
    let mut activation = crate::capabilities::AgentActivation::default();
    crate::scripted_suites::common::select_extensions(
        &mut activation.profile,
        runtime.extensions(),
    );
    activation.profile.admitted_skills =
        Some(crate::runtime::agent_profile::AgentSkillSelection::All);
    activation
}

pub(super) fn test_resolved_subagent(
    agent: &str,
) -> crate::runtime::subagent::ResolvedSubagentSpec {
    crate::runtime::subagent::ResolvedSubagentSpec {
        resource_sources: std::collections::BTreeSet::new(),
        environment: Vec::new(),
        generation: crate::runtime::identity::RuntimeResourceRevision::new(1),
        skill_roots: Vec::new(),

        selection: crate::runtime::agent_profile::FrozenAgentSelection::default(),
        agent: rustx_events::runtime::subagent::SubagentName::parse(agent).expect("canonical name"),
        definition_digest: serde_json::from_value(serde_json::json!(
            "sha256:0000000000000000000000000000000000000000000000000000000000000000"
        ))
        .expect("digest"),
        instructions: "instructions".to_owned(),
        model: crate::model::frozen::test_frozen_model_spec(
            serde_json::from_value(serde_json::json!("local/model")).expect("model reference"),
        ),
        tools: Vec::new(),
        skills: Vec::new(),
        project_instructions: Vec::new(),
        materialization:
            crate::runtime::subagent::resolver::ResolvedSubagentMaterialization::default(),
        extensions: crate::extensions::NativeAgentExtensions::none(),
    }
}

pub(super) use crate::agent::{LifecycleError, PreToolDecision, PreToolPolicy, PreToolView};
pub(super) use {
    crate::context::AgentStatusEngine,
    rustx_host::tokens::{ClosureTokenEstimator, DefaultTokenEstimator, TokenEstimator},
};

pub(super) use crate::runtime::driver::{
    CancelAttemptError, ConversationContextConfig, ConversationRole, CoordinatorProbe, Gate,
    InboundAdmissionError, ManualCompactionError, ModelUpdateError, PendingObservations,
    SessionConfig, SessionDriver, SessionDriverError,
};
pub(super) use crate::runtime::identity::{
    AgentId, AttemptId, ConversationId, SubagentId, ToolCallId, ToolId, TurnId,
};
pub(super) use crate::runtime::interaction::{
    InteractionSettleGate, InteractionWaitCancellationGate,
};
pub(super) use crate::runtime::observation::ConversationObservation;
pub(super) use crate::runtime::request_history::RequestHistory;
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
use rustx_events::types::RuntimeEvent;
pub(super) use rustx_host::adapter::ModelAdapter;
use rustx_transcript::message::content::TextBlock;
use rustx_transcript::message::types::{InboundKind, MessageBlock, UserContentBlock, UserSource};
use rustx_transcript::runtime::types::CancellationReason;

pub(super) use crate::scripted_suites::support::fake::{
    FakeModel, FakeStep, FakeTool, model_release, success_result,
};
pub(super) use crate::scripted_suites::support::model::scripted_session_model;
pub(super) use crate::session_view::host::{ViewDelivery, ViewHost, ViewHostConfig};
pub(super) use crate::session_view::types::ViewError;
pub(super) use crate::tools::executor::{ToolExecutionContext, ToolExecutor, ToolRegistry};
pub(super) use futures_util::future::BoxFuture;
use rustx_transcript::tools::types::{ToolExecutionStatus, ToolInvocation};

pub(super) fn adopt_accepted(
    store: &rustx_session::Session,
    accepted: &rustx_session::AcceptedInbound,
) {
    store
        .adopt_pending_batch(accepted.sequence, None)
        .expect("adopt");
}

pub(super) fn test_resources(
    capability: &crate::capabilities::CapabilityCoordinator,
) -> Arc<crate::runtime::RuntimeResourceSnapshot> {
    Arc::new(crate::runtime::RuntimeResourceSnapshot::new(
        crate::runtime::RuntimeResourceRevision::new(1),
        Vec::new(),
        None,
        crate::context::ContextAssembly::new(),
        capability.current_snapshot(),
    ))
}

pub(super) fn request_snapshots(history: &RequestHistory) -> Vec<crate::model::RequestSnapshot> {
    let mut snapshots = Vec::new();
    let mut cursor = None;
    loop {
        let page = history.page(cursor, 32).expect("request snapshot page");
        if page.snapshots.is_empty() {
            break;
        }
        cursor = page.next_sequence;
        snapshots.extend(page.snapshots);
    }
    snapshots
}

pub(super) struct HeadlessFixture {
    pub(super) _dir: tempfile::TempDir,
    pub(super) runtime: SessionDriver,
    pub(super) model: Arc<FakeModel>,
    pub(super) pending: Option<Arc<PendingObservations>>,
}

pub(super) async fn within_liveness_guard<F: std::future::Future>(
    label: &str,
    future: F,
) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(20), future)
        .await
        .unwrap_or_else(|_| panic!("liveness guard exceeded while waiting for {label}"))
}

pub(super) async fn started_foreground_deadline_fixture(
    dir: &tempfile::TempDir,
    conversation_id: ConversationId,
    registry: crate::tools::executor::ToolRegistry,
    script: Vec<FakeStep>,
    started: &mut tokio::sync::watch::Receiver<bool>,
) -> (
    SessionDriver,
    Arc<rustx_transcript::runtime::monotonic::ManualMonotonicClock>,
) {
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let tool_runtime = crate::tools::runtime::ConversationToolRuntime::from_config(
        conversation_id.clone(),
        crate::tools::runtime::ToolRuntimeConfig::new(&workspace, dir.path().join("artifacts"))
            .with_extensions(crate::extensions::NativeAgentExtensions::with_agent_status(
                crate::context::AgentStatusConfig::default(),
            )),
    )
    .expect("tool runtime");
    let coordinator = crate::capabilities::CapabilityCoordinator::new(
        crate::capabilities::CapabilityCoordinatorConfig {
            source_demand: crate::capabilities::source::ToolSourceDemand::default(),
            conversation_id,
            workspace: tool_runtime.workspace().clone(),
            agent_activation: {
                let mut activation = fixture_activation(&tool_runtime);
                let selection = crate::scripted_suites::common::fixture_tool_selection(&registry);
                activation.profile.tools.mode = selection.mode;
                activation.profile.tools.native.extend(selection.native);
                activation
            },
            base_tool_registry: Arc::new(registry),
            extension_tools: tool_runtime.extension_tool_plane(),
            skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: tool_runtime.environment().clone(),
            environment_store_root: dir.path().join("skill-env"),
        },
    )
    .expect("coordinator");
    let candidate = coordinator.prepare_candidate().await.expect("prepare");
    coordinator.commit(candidate).expect("commit");
    let model = Arc::new(FakeModel::new(vec![script, one_turn_script()]));
    let adapter: Arc<dyn ModelAdapter> = model.clone();
    let clock = Arc::new(rustx_transcript::runtime::monotonic::ManualMonotonicClock::new());
    let config = SessionConfig {
        explicit_model: true,
        agent_id: AgentId::new("agent-a"),
        model: scripted_session_model(adapter),
        approval_mode: ApprovalMode::FullAccess,
        model_timeout_policy: rustx_model::deadline::ModelTimeoutPolicy::default(),
        tool_deadline_policy: rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::new(
            std::time::Duration::from_secs(10),
            None,
        ),
        context: ConversationContextConfig {
            status_clock: std::sync::Arc::new(crate::context::SystemClock),

            estimator: Arc::new(DefaultTokenEstimator),
            status_engine: Some(AgentStatusEngine::default()),
        },
        tool_runtime,
        resources: test_resources(&coordinator),
        capability: coordinator,
        clock: None,
        initial_messages: Vec::new(),
        subagents: None,
        role: ConversationRole::Root,
    };
    let runtime = SessionDriver::with_test_monotonic_clock(
        config,
        clock.clone() as Arc<dyn rustx_transcript::runtime::monotonic::MonotonicClock>,
    )
    .expect("runtime composition");
    runtime.activate();
    runtime
        .submit_inbound(text_content("start the foreground tool"))
        .await
        .expect("accepted");
    within_liveness_guard(
        "the foreground tool to start at its executor-start frontier",
        started.wait_for(|is_started| *is_started),
    )
    .await
    .expect("start channel stays open");
    (runtime, clock)
}

pub(super) fn text_content(text: &str) -> Vec<UserContentBlock> {
    vec![UserContentBlock::Text(TextBlock {
        text: text.to_owned(),
    })]
}

pub(super) struct RuntimeAskPolicy;

impl PreToolPolicy for RuntimeAskPolicy {
    fn evaluate<'a>(
        &'a self,
        _view: &'a PreToolView<'a>,
        _cancellation: &'a rustx_transcript::runtime::cancellation::ExecutionCancellation,
    ) -> BoxFuture<'a, Result<PreToolDecision, LifecycleError>> {
        Box::pin(async {
            Ok(PreToolDecision::Ask {
                reason: "runtime shutdown regression".to_owned(),
            })
        })
    }
}

pub(super) fn one_turn_script() -> Vec<FakeStep> {
    text_turn_script("done")
}

pub(super) fn text_turn_script(text: &str) -> Vec<FakeStep> {
    use rustx_model::event::ModelEvent;
    use rustx_transcript::message::types::ContentBlockIndex;
    use rustx_transcript::model::finish::ModelFinishReason;
    vec![
        FakeStep::Emit(ModelEvent::Started),
        FakeStep::Emit(ModelEvent::TextDelta {
            block_index: ContentBlockIndex::new(0),
            text: text.to_owned(),
        }),
        FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::Stop,
            usage: None,
        }),
    ]
}

pub(super) fn summary_turn_script(goal: &str) -> Vec<FakeStep> {
    let response = serde_json::json!({
        "goal": goal,
        "constraints_and_preferences": [],
        "progress": { "done": [], "in_progress": [], "blocked": [] },
        "key_decisions": [],
        "next_steps": [],
        "critical_context": [],
        "retrieval_cues": [],
    });
    text_turn_script(&response.to_string())
}

pub(super) async fn headless_runtime(
    dir: &tempfile::TempDir,
    scripts: Vec<Vec<FakeStep>>,
    base_tool_registry: Option<crate::tools::executor::ToolRegistry>,
    probe: Option<CoordinatorProbe>,
) -> (SessionDriver, Arc<FakeModel>) {
    headless_runtime_with_options(
        dir,
        scripts,
        base_tool_registry,
        probe,
        HeadlessRuntimeOptions::default(),
    )
    .await
}

pub(super) struct HeadlessRuntimeOptions {
    pub(super) tool_mode: rustx_declarations::capabilities::selection::CodeMode,
    pub(super) source_policy: rustx_declarations::capabilities::selection::SourcePolicyDocument,
    pub(super) script_builtins: Vec<String>,
    pub(super) execution_scope:
        Option<crate::local_runtime::session_runtime_manager::SessionExecutionScope>,
    pub(super) approval_mode: ApprovalMode,
    pub(super) skill_discovery: crate::skills::SkillDiscoveryConfig,
    pub(super) estimator: Arc<dyn TokenEstimator>,
    pub(super) status_engine: AgentStatusEngine,
    pub(super) initial_messages: Vec<MessageBlock>,
    pub(super) project_context_files: Vec<crate::runtime::ProjectContextFile>,
    pub(super) agent_profile: Option<String>,
    pub(super) workflow_catalog: crate::runtime::WorkflowCatalog,
    pub(super) with_native_bash: bool,
    pub(super) with_subagents: bool,
    pub(super) mcp_servers: std::collections::BTreeMap<
        crate::runtime::identity::McpServerId,
        crate::tools::mcp::McpServerBinding,
    >,
    pub(super) pre_activation_mcp_close_probe:
        Option<Arc<crate::tools::mcp::test_sync::CloseProbe>>,
}

impl Default for HeadlessRuntimeOptions {
    fn default() -> Self {
        Self {
            tool_mode: rustx_declarations::capabilities::selection::CodeMode::default(),
            source_policy:
                rustx_declarations::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
            script_builtins: Vec::new(),
            execution_scope: None,
            approval_mode: ApprovalMode::FullAccess,
            skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
            estimator: Arc::new(DefaultTokenEstimator),
            status_engine: AgentStatusEngine::default(),
            initial_messages: Vec::new(),
            project_context_files: Vec::new(),
            agent_profile: None,
            workflow_catalog: crate::runtime::WorkflowCatalog::empty(),
            with_native_bash: false,
            with_subagents: false,
            mcp_servers: std::collections::BTreeMap::new(),
            pre_activation_mcp_close_probe: None,
        }
    }
}

pub(super) fn with_native_read(mut registry: ToolRegistry) -> ToolRegistry {
    let read = crate::tools::native::subagent_child_definition(
        "read",
        crate::tools::NativeToolPolicies::default().read,
    )
    .unwrap();
    crate::tools::native::register_subagent_child_tools(
        &mut registry,
        &[read],
        rustx_transcript::tools::types::TerminalPolicy::Background,
    )
    .unwrap();
    registry
}

#[allow(
    clippy::too_many_lines,
    reason = "complete headless runtime fixture composition"
)]
pub(super) async fn headless_runtime_with_options(
    dir: &tempfile::TempDir,
    scripts: Vec<Vec<FakeStep>>,
    base_tool_registry: Option<crate::tools::executor::ToolRegistry>,
    probe: Option<CoordinatorProbe>,
    options: HeadlessRuntimeOptions,
) -> (SessionDriver, Arc<FakeModel>) {
    let conversation_id = ConversationId::new("conv_d9e0ddde-2c51-755b-8a4e-1932c402870e");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let artifacts = dir.path().join("artifacts");
    std::fs::create_dir_all(&artifacts).expect("artifacts");
    let store = Arc::new(
        rustx_session::Session::open(
            conversation_id.clone(),
            &artifacts.join("conversation.sqlite"),
        )
        .expect("fixture store"),
    );
    let mut config = crate::tools::runtime::ToolRuntimeConfig::new(&workspace, &artifacts)
        .with_extensions(
            crate::extensions::NativeAgentExtensions::with_todo()
                .and_agent_status(options.status_engine.config().clone()),
        );
    config.durable_binding = Some(store);
    config.execution_scope = options.execution_scope;
    let tool_runtime = crate::tools::runtime::ConversationToolRuntime::from_config(
        conversation_id.clone(),
        config,
    )
    .expect("tool runtime");
    let mut base_tool_registry = base_tool_registry.unwrap_or_default();
    if options.with_native_bash {
        base_tool_registry
            .register_registration(crate::tools::native::test_bash_registration())
            .unwrap();
        for job in crate::tools::native::jobs::registrations(tool_runtime.background()) {
            base_tool_registry
                .register_registration(job.into_tool_registration())
                .unwrap();
        }
    }
    let fixture = crate::scripted_suites::common::fixture_tool_selection(&base_tool_registry);
    let mut selected_builtin = fixture.native;
    for name in options.script_builtins {
        selected_builtin.insert(
            name,
            rustx_declarations::capabilities::selection::SourceExposure::CodeMode,
        );
    }
    let source_selection: std::collections::BTreeMap<_, _> = base_tool_registry
        .definitions()
        .into_iter()
        .filter_map(|definition| definition.origin.source())
        .chain(
            options
                .mcp_servers
                .keys()
                .cloned()
                .map(rustx_declarations::capabilities::source::ToolSourceId::Mcp),
        )
        .map(|source| (source, options.source_policy.clone()))
        .collect();
    let mut activation = fixture_activation(&tool_runtime);
    activation.profile.tools.mode =
        if options.tool_mode == rustx_declarations::capabilities::selection::CodeMode::default() {
            fixture.mode
        } else {
            options.tool_mode
        };
    activation.profile.tools.native.extend(selected_builtin);
    activation.profile.tools.sources = source_selection;
    let coordinator = crate::capabilities::CapabilityCoordinator::new(
        crate::capabilities::CapabilityCoordinatorConfig {
            source_demand: crate::capabilities::source::ToolSourceDemand::new(
                options
                    .mcp_servers
                    .keys()
                    .filter(|_| {
                        options.source_policy.demands(
                            rustx_declarations::capabilities::selection::SourceExposure::Direct,
                        )
                    })
                    .cloned()
                    .map(rustx_declarations::capabilities::source::ToolSourceId::Mcp),
                crate::runtime::resources::ManagedPythonCatalog::default(),
            ),
            conversation_id: conversation_id.clone(),
            workspace: tool_runtime.workspace().clone(),
            base_tool_registry: Arc::new(base_tool_registry),
            extension_tools: tool_runtime.extension_tool_plane(),
            agent_activation: activation,
            skill_discovery: options.skill_discovery,
            mcp_servers: options.mcp_servers.clone(),
            base_environment: tool_runtime.environment().clone(),
            environment_store_root: dir.path().join("skill-env"),
        },
    )
    .expect("coordinator");
    let candidate = coordinator.prepare_candidate().await.expect("prepare");
    coordinator.commit(candidate).expect("commit");
    if let Some(probe) = options.pre_activation_mcp_close_probe.clone() {
        for server_id in options.mcp_servers.keys() {
            if let Some(runtime) = coordinator.current_mcp_runtime(server_id) {
                runtime.install_close_probe(probe.clone());
            }
        }
        coordinator.retire_current_mcp_runtimes();
        assert!(
            coordinator.settle_ready_mcp_runtimes().await.is_err(),
            "the pre-activation close probe must publish an authoritative failure"
        );
    }
    let model = Arc::new(FakeModel::new(scripts));
    let adapter: Arc<dyn ModelAdapter> = model.clone();
    let resources = crate::runtime::RuntimeResourceSnapshot::new(
        crate::runtime::RuntimeResourceRevision::new(1),
        options.project_context_files,
        options.agent_profile,
        crate::context::ContextAssembly::new(),
        coordinator.current_snapshot(),
    )
    .with_workflow_catalog(options.workflow_catalog);
    let resources = if resources.workflows().entries().is_empty() {
        Arc::new(resources)
    } else {
        let resources = resources.with_test_root_workflows();
        coordinator.replace_snapshot_for_test(resources.capability().clone());
        Arc::new(resources)
    };
    let subagents = options.with_subagents.then(|| {
        crate::runtime::subagent::SubagentRegistry::new(
            crate::runtime::subagent::SubagentRegistryConfig {
                conversation_id: conversation_id.clone(),
                agent_id: AgentId::new("agent-a"),
                mailbox: tool_runtime.mailbox(),
                clock: Arc::new(rustx_transcript::runtime::types::SystemClock),
                monotonic_clock: Arc::new(
                    rustx_transcript::runtime::monotonic::ManualMonotonicClock::new(),
                ),
                spawn: crate::runtime::subagent::SubagentSpawnPlan {
                    session_id: crate::runtime::identity::SessionId::new(
                        "ses_01900000-0000-7000-8000-000000000001",
                    ),
                    program: std::path::PathBuf::from("/nonexistent/rustx"),
                    product_root: crate::runtime::local_storage::ProductRoot::create(
                        &dir.path().join("subagents"),
                    )
                    .expect("product root"),
                },
                workspace: workspace.clone(),
                max_active: 4,
            },
        )
    });
    let config = SessionConfig {
        explicit_model: true,
        agent_id: AgentId::new("agent-a"),
        model: scripted_session_model(adapter),
        approval_mode: options.approval_mode,
        model_timeout_policy: rustx_model::deadline::ModelTimeoutPolicy::default(),
        tool_deadline_policy:
            rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        context: ConversationContextConfig {
            status_clock: std::sync::Arc::new(crate::context::SystemClock),

            estimator: options.estimator,
            status_engine: Some(options.status_engine),
        },
        tool_runtime,
        resources,
        capability: coordinator,
        clock: None,
        initial_messages: options.initial_messages,
        subagents,
        role: ConversationRole::Root,
    };
    let runtime = match probe {
        Some(probe) => SessionDriver::with_probe(config, probe).expect("runtime"),
        None => SessionDriver::new(config).expect("runtime"),
    };
    (runtime, model)
}

pub(super) async fn headless_runtime_over_store(
    dir: &tempfile::TempDir,
    conversation_id: &str,
    store: Arc<rustx_session::Session>,
) -> (SessionDriver, Arc<FakeModel>) {
    headless_runtime_over_store_with(dir, conversation_id, store, vec![one_turn_script()], None)
        .await
}

pub(super) async fn headless_runtime_over_store_with(
    dir: &tempfile::TempDir,
    conversation_id: &str,
    store: Arc<rustx_session::Session>,
    scripts: Vec<Vec<FakeStep>>,
    probe: Option<CoordinatorProbe>,
) -> (SessionDriver, Arc<FakeModel>) {
    headless_runtime_over_store_with_policy(
        dir,
        conversation_id,
        store,
        scripts,
        probe,
        rustx_model::deadline::ModelTimeoutPolicy::default(),
    )
    .await
}

pub(super) async fn headless_runtime_over_store_with_policy(
    dir: &tempfile::TempDir,
    conversation_id: &str,
    store: Arc<rustx_session::Session>,
    scripts: Vec<Vec<FakeStep>>,
    probe: Option<CoordinatorProbe>,
    model_timeout_policy: rustx_model::deadline::ModelTimeoutPolicy,
) -> (SessionDriver, Arc<FakeModel>) {
    let conversation_id = ConversationId::new(conversation_id);
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let tool_runtime = crate::tools::runtime::ConversationToolRuntime::from_config(
        conversation_id.clone(),
        crate::tools::runtime::ToolRuntimeConfig {
            durable_binding: Some(store.clone()),
            ..crate::tools::runtime::ToolRuntimeConfig::new(
                &workspace,
                dir.path().join("artifacts"),
            )
            .with_extensions(
                crate::extensions::NativeAgentExtensions::with_agent_status(
                    crate::context::AgentStatusConfig::default(),
                ),
            )
        },
    )
    .expect("tool runtime");
    let coordinator = crate::capabilities::CapabilityCoordinator::new(
        crate::capabilities::CapabilityCoordinatorConfig {
            source_demand: crate::capabilities::source::ToolSourceDemand::default(),
            conversation_id: conversation_id.clone(),
            workspace: tool_runtime.workspace().clone(),
            base_tool_registry: Arc::new(crate::tools::executor::ToolRegistry::new()),
            extension_tools: tool_runtime.extension_tool_plane(),
            agent_activation: fixture_activation(&tool_runtime),
            skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: tool_runtime.environment().clone(),
            environment_store_root: dir.path().join("skill-env"),
        },
    )
    .expect("coordinator");
    let candidate = coordinator.prepare_candidate().await.expect("prepare");
    coordinator.commit(candidate).expect("commit");
    let model = Arc::new(FakeModel::new(scripts));
    let adapter: Arc<dyn ModelAdapter> = model.clone();
    let estimator: Arc<dyn TokenEstimator> = Arc::new(DefaultTokenEstimator);
    let config = SessionConfig {
        explicit_model: true,
        agent_id: AgentId::new("agent-a"),
        model: scripted_session_model(adapter),
        approval_mode: ApprovalMode::FullAccess,
        model_timeout_policy,
        tool_deadline_policy:
            rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        context: ConversationContextConfig {
            status_clock: std::sync::Arc::new(crate::context::SystemClock),

            estimator,
            status_engine: Some(AgentStatusEngine::default()),
        },
        tool_runtime,
        resources: test_resources(&coordinator),
        capability: coordinator,
        clock: None,
        initial_messages: Vec::new(),
        subagents: None,
        role: ConversationRole::Root,
    };
    let runtime = match probe {
        Some(probe) => SessionDriver::with_probe(config, probe).expect("runtime"),
        None => SessionDriver::new(config).expect("runtime"),
    };
    (runtime, model)
}

pub(super) async fn headless_runtime_over_store_with_subagents(
    dir: &tempfile::TempDir,
    conversation_id: &str,
    store: Arc<rustx_session::Session>,
    admission_gate: Option<Arc<crate::runtime::driver::Gate>>,
) -> (
    SessionDriver,
    Arc<FakeModel>,
    crate::runtime::subagent::SubagentRegistry,
) {
    let conversation = ConversationId::new(conversation_id);
    let agent = AgentId::new("agent-a");
    let (subagents, config, model) = subagent_runtime_config_with_registry(
        dir,
        conversation_id,
        store,
        &conversation,
        &agent,
        &agent,
    )
    .await;
    let runtime = match admission_gate {
        Some(admission_gate) => SessionDriver::with_probe(
            config,
            CoordinatorProbe {
                admission_gate: Some(admission_gate),
                ..CoordinatorProbe::default()
            },
        )
        .expect("runtime"),
        None => SessionDriver::new(config).expect("runtime"),
    };
    (runtime, model, subagents)
}

#[allow(clippy::too_many_lines)]
pub(super) async fn subagent_runtime_config_with_registry(
    dir: &tempfile::TempDir,
    conversation_id: &str,
    store: Arc<rustx_session::Session>,
    registry_conversation: &ConversationId,
    registry_agent: &AgentId,
    runtime_agent: &AgentId,
) -> (
    crate::runtime::subagent::SubagentRegistry,
    SessionConfig,
    Arc<FakeModel>,
) {
    let conversation_id = ConversationId::new(conversation_id);
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let tool_runtime = crate::tools::runtime::ConversationToolRuntime::from_config(
        conversation_id.clone(),
        crate::tools::runtime::ToolRuntimeConfig {
            durable_binding: Some(store),
            ..crate::tools::runtime::ToolRuntimeConfig::new(
                &workspace,
                dir.path().join("artifacts"),
            )
            .with_extensions(
                crate::extensions::NativeAgentExtensions::with_agent_status(
                    crate::context::AgentStatusConfig::default(),
                ),
            )
        },
    )
    .expect("tool runtime");
    let coordinator = crate::capabilities::CapabilityCoordinator::new(
        crate::capabilities::CapabilityCoordinatorConfig {
            source_demand: crate::capabilities::source::ToolSourceDemand::default(),
            conversation_id: conversation_id.clone(),
            workspace: tool_runtime.workspace().clone(),
            base_tool_registry: Arc::new(crate::tools::executor::ToolRegistry::new()),
            extension_tools: tool_runtime.extension_tool_plane(),
            agent_activation: fixture_activation(&tool_runtime),
            skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: tool_runtime.environment().clone(),
            environment_store_root: dir.path().join("skill-env"),
        },
    )
    .expect("coordinator");
    let candidate = coordinator.prepare_candidate().await.expect("prepare");
    coordinator.commit(candidate).expect("commit");
    let subagents = crate::runtime::subagent::SubagentRegistry::new(
        crate::runtime::subagent::SubagentRegistryConfig {
            conversation_id: registry_conversation.clone(),
            agent_id: registry_agent.clone(),
            mailbox: tool_runtime.mailbox(),
            clock: Arc::new(rustx_transcript::runtime::types::SystemClock),
            monotonic_clock: Arc::new(
                rustx_transcript::runtime::monotonic::ManualMonotonicClock::new(),
            ),
            spawn: crate::runtime::subagent::SubagentSpawnPlan {
                session_id: crate::runtime::identity::SessionId::new(
                    "ses_01900000-0000-7000-8000-000000000001",
                ),

                program: std::path::PathBuf::from("/nonexistent/rustx"),
                product_root: crate::runtime::local_storage::ProductRoot::create(
                    &dir.path().join("subagents"),
                )
                .expect("product root"),
            },
            workspace: std::path::PathBuf::from(&workspace),
            max_active: 4,
        },
    );
    let model = Arc::new(FakeModel::new(Vec::new()));
    let adapter: Arc<dyn ModelAdapter> = model.clone();
    let config = SessionConfig {
        explicit_model: true,
        agent_id: runtime_agent.clone(),
        model: scripted_session_model(adapter),
        approval_mode: ApprovalMode::FullAccess,
        model_timeout_policy: rustx_model::deadline::ModelTimeoutPolicy::default(),
        tool_deadline_policy:
            rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        context: ConversationContextConfig {
            status_clock: std::sync::Arc::new(crate::context::SystemClock),

            estimator: Arc::new(DefaultTokenEstimator),
            status_engine: Some(AgentStatusEngine::default()),
        },
        tool_runtime,
        resources: test_resources(&coordinator),
        capability: coordinator,
        clock: None,
        initial_messages: Vec::new(),
        subagents: Some(subagents.clone()),
        role: ConversationRole::Root,
    };
    (subagents, config, model)
}

/// Stages a stubborn real child for a registry test; the driver must
/// escalate to SIGKILL after the scripted terminal frame and then reap it.
pub(super) fn stage_runtime_test_child(
    runtime_root: &std::path::Path,
) -> (
    crate::runtime::subagent::process::StagedChild,
    tokio::net::UnixStream,
) {
    std::fs::create_dir_all(runtime_root).expect("runtime root");
    let (driver_end, test_end) = tokio::net::UnixStream::pair().expect("control pair");
    let (observation_end, _observation_peer) =
        tokio::net::UnixStream::pair().expect("observation pair");
    let child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg("trap '' TERM; exec sleep 60")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .expect("staged child");
    (
        crate::runtime::subagent::process::StagedChild::for_test(
            child,
            driver_end,
            observation_end,
            runtime_root.to_path_buf(),
        ),
        test_end,
    )
}

pub(super) async fn headless_fixture_with(probe: Option<CoordinatorProbe>) -> HeadlessFixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let (runtime, model) = headless_runtime(&dir, vec![one_turn_script()], None, probe).await;
    let pending = Arc::new(PendingObservations::new());
    runtime
        .install_fixture_observation_bridge(&pending)
        .expect("first bridge install");
    runtime.activate();
    HeadlessFixture {
        _dir: dir,
        runtime,
        model,
        pending: Some(pending),
    }
}

pub(super) async fn headless_fixture() -> HeadlessFixture {
    headless_fixture_with(None).await
}

pub(super) fn runtime_inbound_message(
    id: &str,
) -> rustx_transcript::message::types::UserMessageBlock {
    rustx_transcript::message::types::UserMessageBlock {
        id: crate::runtime::identity::MessageId::new(id),
        content: text_content("async"),
        source: UserSource::Runtime,
        kind: rustx_transcript::message::types::InboundKind::Message,
        timestamp: Some(
            chrono::DateTime::parse_from_rfc3339("2026-08-07T12:00:00Z")
                .expect("parse")
                .with_timezone(&chrono::Utc),
        ),
    }
}

pub(super) fn assert_recovered_manual_publication(
    host: &crate::session_view::ViewHost,
    subscription: &crate::session_view::ViewSubscription,
    before: &crate::session_view::checkpoint::ViewCheckpoint,
    original: &rustx_session::projection::ProjectionCommitReceipt,
) {
    let after = host.checkpoint().unwrap();
    let native = original.completed.observation.native_batch().unwrap();
    assert!(!native.source_unavailable);
    assert_eq!(after.read_cut.source_cut.as_ref(), Some(&native.read_cut));
    assert_eq!(after.read_cut.through, original.completed.sequence);
    assert!(after.cursor > before.cursor);
    let latest = after.snapshot.context.latest_compaction.as_ref().unwrap();
    assert_eq!(
        latest.checkpoint_id,
        original.checkpoint.candidate.checkpoint_id
    );
    assert_eq!(
        latest.activation_id,
        original.checkpoint.activation.activation
    );
    let head = after.snapshot.context.projection_head.as_ref().unwrap();
    assert_eq!(head.checkpoint_id, latest.checkpoint_id);
    assert_eq!(head.activation_id, latest.activation_id);
    let (ViewDelivery::View { view, .. } | ViewDelivery::Delta { view, .. }) =
        subscription.try_next()
    else {
        panic!("committed compaction view")
    };
    assert_eq!(view.cursor, after.cursor);
    assert_eq!(
        view.snapshot.context.latest_compaction.as_ref(),
        Some(latest)
    );
    assert!(matches!(subscription.try_next(), ViewDelivery::Pending));
}

pub(super) fn recovered_manual_receipt(
    sqlite: &rustx_session::Session,
    host: &crate::session_view::ViewHost,
) -> rustx_session::projection::ProjectionCommitReceipt {
    let completed = sqlite
        .read_events(None, 64)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| {
            matches!(
                event.event,
                rustx_events::types::RuntimeEvent::CompactionCompleted { .. }
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(completed.len(), 1);
    let rustx_events::types::RuntimeEvent::CompactionCompleted { operation_id, .. } =
        &completed[0].event
    else {
        unreachable!()
    };
    let checkpoint = sqlite.projection_head().unwrap().unwrap();
    let original = sqlite
        .projection_receipt(operation_id, &checkpoint.candidate.fingerprint())
        .unwrap()
        .unwrap();
    assert_eq!(original.completed.sequence, completed[0].sequence);
    assert!(original.completed.observation.is_some());
    assert!(
        host.checkpoint()
            .unwrap()
            .snapshot
            .context
            .latest_compaction
            .is_none()
    );
    original
}

pub(super) async fn await_observation(
    pending: &PendingObservations,
    mut predicate: impl FnMut(&ConversationObservation) -> bool,
) -> Vec<ConversationObservation> {
    let mut folded = Vec::new();
    loop {
        while let Some(observation) = pending.next_fixture_fact() {
            let matched = predicate(&observation);
            folded.push(observation);
            if matched {
                return folded;
            }
        }
        pending.wait().await;
    }
}

/// Waits for the settlement handoff (the runtime-owned settlement
/// signal) and returns the authoritative ledger.
pub(super) async fn await_settled_ledger(runtime: &SessionDriver, after: u64) -> Vec<MessageBlock> {
    // Original terminal Journal commitment can precede this physical
    // coordinator handoff. Its retained native receipt prevents a lost
    // Notify edge when the execution settles before the assertion waits.
    runtime.attempt_settlement(after).await;
    runtime
        .coordinator_ledger()
        .expect("the settlement handoff restored the conversation state")
}

pub(super) fn project_file(
    path: &std::path::Path,
    content: &str,
) -> crate::runtime::ProjectContextFile {
    crate::runtime::ProjectContextFile {
        path: path.to_path_buf(),
        content: content.to_owned(),
    }
}

pub(super) fn is_terminal_event(event: &rustx_events::types::RuntimeEvent) -> bool {
    matches!(
        event,
        rustx_events::types::RuntimeEvent::AttemptCompleted { .. }
            | rustx_events::types::RuntimeEvent::AttemptCancelled { .. }
            | rustx_events::types::RuntimeEvent::AttemptTimedOut { .. }
            | rustx_events::types::RuntimeEvent::AttemptLimitExceeded { .. }
            | rustx_events::types::RuntimeEvent::AttemptFailed { .. }
    )
}

pub(super) fn count_terminal(observations: &[ConversationObservation]) -> usize {
    observations
        .iter()
        .filter(|observation| {
            matches!(
                observation,
                ConversationObservation::Event { event, .. } if is_terminal_event(event)
            )
        })
        .count()
}

/// A gated background executor for the owning-runtime degradation
/// regression: signals its start, parks until released, then returns a
/// fixed success result.
pub(super) struct GatedBackgroundExecutor {
    pub(super) started: tokio::sync::watch::Sender<bool>,
    pub(super) release: tokio::sync::watch::Sender<bool>,
}

impl GatedBackgroundExecutor {
    pub(super) fn new() -> (
        Self,
        tokio::sync::watch::Receiver<bool>,
        tokio::sync::watch::Sender<bool>,
    ) {
        let (started, started_rx) = tokio::sync::watch::channel(false);
        let (release, _release_rx) = tokio::sync::watch::channel(false);
        (
            Self {
                started,
                release: release.clone(),
            },
            started_rx,
            release,
        )
    }
}

impl crate::tools::executor::ToolExecutor for GatedBackgroundExecutor {
    fn start<'a>(
        &'a self,
        _invocation: rustx_transcript::tools::types::ToolInvocation,
        context: crate::tools::executor::ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        let started = self.started.clone();
        let mut release = self.release.subscribe();
        rustx_host::tools::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                started.send_replace(true);
                release
                    .wait_for(|released| *released)
                    .await
                    .expect("release channel stays open");
                rustx_transcript::tools::types::ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: rustx_transcript::tools::types::ToolExecutionStatus::Success,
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

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

pub(super) fn commit_background(
    runtime: &SessionDriver,
    executor: &Arc<dyn crate::tools::executor::ToolExecutor>,
    call_id: &str,
) -> crate::runtime::identity::ToolExecutionId {
    let invocation = rustx_transcript::tools::types::ToolInvocation {
        id: rustx_transcript::tools::types::ToolInvocationId::Agent {
            call_id: ToolCallId::new(call_id),
        },
        tool_id: crate::runtime::identity::ToolId::new("tool-bash"),
        tool_name: "bash".into(),
        mode: rustx_transcript::tools::types::ToolInvocationMode::Background,
        arguments: serde_json::json!({}),
    };
    let prepared = runtime
        .tool_runtime()
        .background()
        .prepare_dispatch(
            &invocation,
            executor,
            crate::tools::environment::ToolEnvironment::new(),
        )
        .expect("prepare");
    let crate::tools::background::BackgroundDispatchOutcome::Accepted { execution_id, .. } =
        runtime
            .tool_runtime()
            .background()
            .commit_dispatch(
                prepared,
                &rustx_transcript::runtime::cancellation::CancellationSignal::new(),
            )
            .expect("commit")
    else {
        panic!("accepted");
    };
    execution_id
}

pub(super) fn assert_pending_mutation_preserves_child(
    runtime: &SessionDriver,
    subagents: &crate::runtime::subagent::SubagentRegistry,
    child_id: &crate::runtime::identity::SubagentId,
) {
    let _admission = runtime.inner.state.lock().expect("coordinator");
    let before = subagents.snapshot(child_id).unwrap();
    let item = runtime
        .tool_runtime()
        .durable_store()
        .accept_inbound(rustx_session::InboundDraft {
            message_id: None,
            source: UserSource::Human,
            kind: InboundKind::Message,
            content: vec![rustx_transcript::message::types::UserContentBlock::Text(
                TextBlock {
                    text: "pending user control".into(),
                },
            )],
            timestamp: chrono::Utc::now(),
            correlation: None,
        })
        .unwrap();
    let expected = rustx_session::PendingInboundRef {
        sequence: item.sequence,
        revision: 0,
    };
    assert!(matches!(
    runtime
                    .tool_runtime()
                    .mailbox()
                    .edit_pending(&expected, "edited pending", None)
                    .unwrap(),
    rustx_session::PendingMutationOutcome::Applied { read_cut, .. } if read_cut.pending_total <= read_cut.pending_through
    ));
    assert!(matches!(
    runtime
                    .tool_runtime()
                    .mailbox()
                    .remove_pending(&rustx_session::PendingInboundRef {
                        revision: 1,
                        ..expected
                    })
                    .unwrap(),
    rustx_session::PendingMutationOutcome::Applied { read_cut, .. } if read_cut.pending_total <= read_cut.pending_through
    ));
    assert_eq!(subagents.snapshot(child_id).unwrap(), before);
}

pub(super) struct CauseProbeTool {
    pub(super) started: tokio::sync::watch::Sender<bool>,
    pub(super) observed: Arc<std::sync::Mutex<Option<CancellationReason>>>,
}

impl CauseProbeTool {
    pub(super) fn new() -> (
        Self,
        tokio::sync::watch::Receiver<bool>,
        Arc<std::sync::Mutex<Option<CancellationReason>>>,
    ) {
        let (started, started_rx) = tokio::sync::watch::channel(false);
        let observed = Arc::new(std::sync::Mutex::new(None));
        (
            Self {
                started,
                observed: observed.clone(),
            },
            started_rx,
            observed,
        )
    }
}

impl crate::tools::executor::ToolExecutor for CauseProbeTool {
    fn start<'a>(
        &'a self,
        _invocation: rustx_transcript::tools::types::ToolInvocation,
        context: crate::tools::executor::ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        let started = self.started.clone();
        let observed = self.observed.clone();
        let cancellation = context.cancellation.clone();
        rustx_host::tools::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                // The context is built at tool start, before any cancellation
                // exists: a start-time copy of the cause could only ever be
                // the attempt's default.
                assert!(!context.cancellation.is_cancelled());
                started.send_replace(true);
                context.cancellation.cancelled().await;
                let reason = context.cancellation.reason();
                *observed.lock().expect("observed cause lock") = Some(reason);
                rustx_transcript::tools::types::ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: rustx_transcript::tools::types::ToolExecutionStatus::Cancelled {
                        reason,
                        phase:
                            rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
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
            cancellation,
        )
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

pub(super) fn cause_probe_registry_and_script(
    tool: Arc<dyn ToolExecutor>,
) -> (crate::tools::executor::ToolRegistry, Vec<FakeStep>) {
    use rustx_transcript::tools::types::{ToolDefinition, ToolExecutionPolicy, ToolReplayPolicy};
    let definition = ToolDefinition {
        output_schema: None,
        id: crate::runtime::identity::ToolId::new("tool-cause-probe"),
        name: "cause_probe".to_owned(),
        description: "park until cancellation and report the winning cause".to_owned(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        })
        .into(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: crate::scripted_suites::common::fixture_origin("cause_probe"),
    };
    let mut registry = crate::tools::executor::ToolRegistry::new();
    registry
        .register(definition.clone(), tool)
        .expect("cause probe registration");
    let call_id = ToolCallId::new("call-cause-probe");
    let script = vec![
        FakeStep::Emit(rustx_model::event::ModelEvent::Started),
        FakeStep::Emit(rustx_model::event::ModelEvent::ToolCallStarted {
            block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
            call: rustx_transcript::tools::types::ToolCallStart {
                id: call_id.clone(),
                tool_id: definition.id.clone(),
                name: definition.name.clone(),
            },
        }),
        FakeStep::Emit(rustx_model::event::ModelEvent::ToolCallArgumentsDelta {
            block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
            call_id: call_id.clone(),
            arguments_delta: "{}".to_owned(),
        }),
        FakeStep::Emit(rustx_model::event::ModelEvent::ToolCallCompleted {
            block_index: rustx_transcript::message::types::ContentBlockIndex::new(0),
            call: rustx_transcript::tools::types::ToolCall {
                id: call_id,
                tool_id: definition.id,
                name: definition.name,
                arguments: serde_json::json!({}),
                arguments_error: None,
            },
        }),
        FakeStep::Emit(rustx_model::event::ModelEvent::Completed {
            finish_reason: rustx_transcript::model::finish::ModelFinishReason::ToolCalls,
            usage: None,
        }),
    ];
    (registry, script)
}

/// A foreground executor whose physical settlement evidence arrives
/// late: it signals `started`, observes the cancellation request,
/// signals `cancel_observed`, then parks on a settle gate before
/// returning its `Cancelled` result — exactly the Issue #204 case-M cut
/// where runtime drain must keep awaiting the executor's real terminal
/// evidence.
pub(super) struct SettleGateProbeTool {
    pub(super) started: tokio::sync::watch::Sender<bool>,
    pub(super) cancel_observed: tokio::sync::watch::Sender<bool>,
    pub(super) settle_gate: tokio::sync::watch::Sender<bool>,
}

impl SettleGateProbeTool {
    pub(super) fn new() -> (
        Self,
        tokio::sync::watch::Receiver<bool>,
        tokio::sync::watch::Receiver<bool>,
        tokio::sync::watch::Sender<bool>,
    ) {
        let (started, started_rx) = tokio::sync::watch::channel(false);
        let (cancel_observed, cancel_observed_rx) = tokio::sync::watch::channel(false);
        let (settle_gate, _) = tokio::sync::watch::channel(false);
        (
            Self {
                started,
                cancel_observed,
                settle_gate: settle_gate.clone(),
            },
            started_rx,
            cancel_observed_rx,
            settle_gate,
        )
    }
}

impl ToolExecutor for SettleGateProbeTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        let started = self.started.clone();
        let cancel_observed = self.cancel_observed.clone();
        let settle_gate = self.settle_gate.clone();
        let cancellation = context.cancellation.clone();
        rustx_host::tools::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                assert!(!context.cancellation.is_cancelled());
                started.send_replace(true);
                context.cancellation.cancelled().await;
                cancel_observed.send_replace(true);
                let mut released = settle_gate.subscribe();
                released
                    .wait_for(|is_released| *is_released)
                    .await
                    .expect("settle gate stays open");
                let reason = context.cancellation.reason();
                rustx_transcript::tools::types::ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Cancelled {
                        reason,
                        phase:
                            rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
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
            cancellation,
        )
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

/// A foreground executor with a genuinely split handle (Issue #204
/// drain cut, confirmed path): the physical completion plane parks
/// forever, so only the independent cancellation/settlement control
/// plane can report. The settlement plane observes the cancellation
/// request, signals `cancel_observed`, then parks on the settle gate
/// before reporting `Confirmed` with its proven cancellation result —
/// the case where runtime drain must keep awaiting the settlement
/// authority even though the completion plane can never return.
pub(super) struct DetachedConfirmGateTool {
    pub(super) started: tokio::sync::watch::Sender<bool>,
    pub(super) cancel_observed: tokio::sync::watch::Sender<bool>,
    pub(super) settle_gate: tokio::sync::watch::Sender<bool>,
}

impl DetachedConfirmGateTool {
    pub(super) fn new() -> (
        Self,
        tokio::sync::watch::Receiver<bool>,
        tokio::sync::watch::Receiver<bool>,
        tokio::sync::watch::Sender<bool>,
    ) {
        let (started, started_rx) = tokio::sync::watch::channel(false);
        let (cancel_observed, cancel_observed_rx) = tokio::sync::watch::channel(false);
        let (settle_gate, _) = tokio::sync::watch::channel(false);
        (
            Self {
                started,
                cancel_observed,
                settle_gate: settle_gate.clone(),
            },
            started_rx,
            cancel_observed_rx,
            settle_gate,
        )
    }
}

impl ToolExecutor for DetachedConfirmGateTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        self.started.send_replace(true);
        let completion: BoxFuture<'a, rustx_transcript::tools::types::ToolExecutionResult> =
            Box::pin(std::future::pending());
        let cancel_observed = self.cancel_observed.clone();
        let settle_gate = self.settle_gate.clone();
        let settlement: BoxFuture<'a, rustx_host::tools::ToolSettlement> = Box::pin(async move {
            context.cancellation.cancelled().await;
            cancel_observed.send_replace(true);
            let mut released = settle_gate.subscribe();
            released
                .wait_for(|is_released| *is_released)
                .await
                .expect("settle gate stays open");
            let reason = context.cancellation.reason();
            rustx_host::tools::ToolSettlement::Confirmed(
                rustx_transcript::tools::types::ToolExecutionResult {
                    todo_effects: Vec::new(),
                    deliveries: Vec::new(),
                    status: ToolExecutionStatus::Cancelled {
                        reason,
                        phase:
                            rustx_transcript::tools::types::ToolCancellationPhase::DuringExecution,
                    },
                    content: Vec::new(),
                    duration_ms: 0,
                    exit_code: None,
                    artifacts: Vec::new(),
                    truncation: None,
                    workflow: None,
                    managed_output: None,
                },
            )
        });
        rustx_host::tools::ToolExecutionHandle::new(completion, settlement)
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

pub(super) struct DetachedUnconfirmedTool {
    pub(super) started: tokio::sync::watch::Sender<bool>,
    pub(super) cancel_observed: tokio::sync::watch::Sender<bool>,
}

impl DetachedUnconfirmedTool {
    pub(super) fn new() -> (
        Self,
        tokio::sync::watch::Receiver<bool>,
        tokio::sync::watch::Receiver<bool>,
    ) {
        let (started, started_rx) = tokio::sync::watch::channel(false);
        let (cancel_observed, cancel_observed_rx) = tokio::sync::watch::channel(false);
        (
            Self {
                started,
                cancel_observed,
            },
            started_rx,
            cancel_observed_rx,
        )
    }
}

impl ToolExecutor for DetachedUnconfirmedTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        self.started.send_replace(true);
        // No local task or process exists outside the handle's futures:
        // the entire local ownership of this execution is the parked
        // completion shell and the settlement plane below.
        let completion: BoxFuture<'a, rustx_transcript::tools::types::ToolExecutionResult> =
            Box::pin(std::future::pending());
        let cancel_observed = self.cancel_observed.clone();
        let settlement: BoxFuture<'a, rustx_host::tools::ToolSettlement> = Box::pin(async move {
            context.cancellation.cancelled().await;
            cancel_observed.send_replace(true);
            rustx_host::tools::ToolSettlement::Unconfirmed {
                detail: "the dispatched operation crossed the external-effect frontier; \
                             remote terminality cannot be proven"
                    .to_owned(),
            }
        });
        rustx_host::tools::ToolExecutionHandle::new(completion, settlement)
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

pub(super) fn drain_call_facts(events: &[RuntimeEvent], call_id: &ToolCallId) -> Vec<&'static str> {
    events
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ToolExecutionStarted { tool_call_id, .. } if tool_call_id == call_id => {
                Some("started")
            }
            RuntimeEvent::ToolExecutionProgress { tool_call_id, .. } if tool_call_id == call_id => {
                Some("progress")
            }
            RuntimeEvent::ToolExecutionDeadlineFired { tool_call_id, .. }
                if tool_call_id == call_id =>
            {
                Some("deadline")
            }
            RuntimeEvent::ToolExecutionCancellationRequested { tool_call_id, .. }
                if tool_call_id == call_id =>
            {
                Some("cancellation-requested")
            }
            RuntimeEvent::ToolExecutionSettlementObserved { tool_call_id, .. }
                if tool_call_id == call_id =>
            {
                Some("settlement")
            }
            RuntimeEvent::ToolExecutionSettlementControlFailed { tool_call_id, .. }
                if tool_call_id == call_id =>
            {
                Some("settlement-control-failed")
            }
            RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
                if tool_call_id == call_id =>
            {
                Some("completed")
            }
            _ => None,
        })
        .collect()
}

/// A foreground executor that violates the settlement contract at the
/// runtime level (Issue #204 drain cut, control-plane failure): it
/// signals `started`, records the drain's cancellation request through
/// `cancel_observed`, and then never settles — its operation parks
/// forever, so the settlement plane driving it never returns. The
/// operation future holds a drop guard flipping `operation_dropped`:
/// the fixture keeps all local ownership inside the handle's futures
/// (the `settled_by_operation` contract), so when the settlement
/// control-plane guard expires and the lifecycle drops the handle, the
/// drop provably consumes the operation — the bounded ownership rule of
/// the guard path.
pub(super) struct GuardViolationTool {
    pub(super) started: tokio::sync::watch::Sender<bool>,
    pub(super) cancel_observed: tokio::sync::watch::Sender<bool>,
    pub(super) operation_dropped: Arc<std::sync::atomic::AtomicBool>,
}

impl GuardViolationTool {
    pub(super) fn new() -> (
        Self,
        tokio::sync::watch::Receiver<bool>,
        tokio::sync::watch::Receiver<bool>,
        Arc<std::sync::atomic::AtomicBool>,
    ) {
        let (started, started_rx) = tokio::sync::watch::channel(false);
        let (cancel_observed, cancel_observed_rx) = tokio::sync::watch::channel(false);
        let operation_dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        (
            Self {
                started,
                cancel_observed,
                operation_dropped: operation_dropped.clone(),
            },
            started_rx,
            cancel_observed_rx,
            operation_dropped,
        )
    }
}

impl ToolExecutor for GuardViolationTool {
    fn start<'a>(
        &'a self,
        _invocation: ToolInvocation,
        context: ToolExecutionContext<'a>,
    ) -> rustx_host::tools::ToolExecutionHandle<'a> {
        struct OperationDropGuard(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for OperationDropGuard {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::Release);
            }
        }
        let started = self.started.clone();
        let cancel_observed = self.cancel_observed.clone();
        let drop_guard = OperationDropGuard(self.operation_dropped.clone());
        let cancellation = context.cancellation.clone();
        rustx_host::tools::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                let _drop_guard = drop_guard;
                started.send_replace(true);
                context.cancellation.cancelled().await;
                cancel_observed.send_replace(true);
                std::future::pending::<()>().await;
                unreachable!("the contract-violating execution never settles")
            }),
            cancellation,
        )
    }

    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

/// Builds a conversation runtime over an existing artifacts directory
/// (whose `conversation.sqlite` may already be populated), returning the
/// construction result so recovery-gate tests can assert the typed error.
pub(super) async fn runtime_with_model_at(
    dir: &tempfile::TempDir,
    conversation_id: &str,
    initial_messages: Vec<MessageBlock>,
    scripts: Vec<Vec<FakeStep>>,
) -> Result<(SessionDriver, Arc<FakeModel>), SessionDriverError> {
    runtime_with_model_probe_at(dir, conversation_id, initial_messages, scripts, None).await
}

#[tokio::test]
async fn missing_native_event_receipt_reports_observation_failure() {
    let dir = tempfile::tempdir().unwrap();
    let conversation = ConversationId::new("conv_436572e9-e9e5-7ce9-a5bb-dd7e28c1d862");
    let runtime = runtime_at(&dir, conversation.as_str(), Vec::new(), Vec::new())
        .await
        .unwrap();
    let pending = Arc::new(PendingObservations::new());
    runtime.install_observation_bridge(pending.clone()).unwrap();
    let store = &runtime.inner.store;
    let attempt = AttemptId::for_conversation(&conversation, 0);
    let started = store
        .append_fixture_event(attempt_event(
            &conversation,
            "missing-receipt-start",
            &attempt,
            RuntimeEvent::AttemptStarted {
                attempt_id: attempt.clone(),
            },
        ))
        .unwrap();
    let failed = store
        .append_fixture_event(attempt_event(
            &conversation,
            "missing-receipt-failed",
            &attempt,
            RuntimeEvent::AttemptFailed {
                attempt_id: attempt.clone(),
                error: rustx_events::types::AttemptFailure::Runtime {
                    error: rustx_transcript::runtime::types::RuntimeError::Internal {
                        message: "missing terminal receipt fixture".into(),
                    },
                },
            },
        ))
        .unwrap();
    let cut = store.observation_read_cut().unwrap();
    let terminal_cursor = store
        .event_transcript_cursor_at_sequence(failed.sequence)
        .unwrap()
        .expect("failed terminal owns a real transcript position");
    assert_eq!(terminal_cursor.get(), cut.read.transcript);
    let observer = super::RuntimeObserver::new(&runtime.inner);
    for event in [&started, &failed] {
        assert!(
            event.observation.is_some(),
            "the real durable writer supplies evidence"
        );
        let mut missing = event.clone();
        missing.observation = None;
        observer.committed_event(&missing);
        assert!(
            matches!(
                pending.drain().as_slice(),
                [ConversationObservation::JournalBatch { through: None, .. }]
            ),
            "missing native evidence reports source failure instead of releasing a row"
        );
    }
    assert_eq!(store.read_events(None, 8).unwrap().events.len(), 2);
}

pub(super) async fn runtime_with_model_probe_at(
    dir: &tempfile::TempDir,
    conversation_id: &str,
    initial_messages: Vec<MessageBlock>,
    scripts: Vec<Vec<FakeStep>>,
    probe: Option<CoordinatorProbe>,
) -> Result<(SessionDriver, Arc<FakeModel>), SessionDriverError> {
    let conversation_id = ConversationId::new(conversation_id);
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let artifacts = dir.path().join("artifacts");
    std::fs::create_dir_all(&artifacts).expect("artifacts");
    let store = Arc::new(
        rustx_session::Session::open(
            conversation_id.clone(),
            &artifacts.join("conversation.sqlite"),
        )
        .expect("fixture store"),
    );
    let tool_runtime = crate::tools::runtime::ConversationToolRuntime::from_config(
        conversation_id.clone(),
        crate::tools::runtime::ToolRuntimeConfig {
            durable_binding: Some(store),
            ..crate::tools::runtime::ToolRuntimeConfig::new(&workspace, &artifacts).with_extensions(
                crate::extensions::NativeAgentExtensions::with_agent_status(
                    crate::context::AgentStatusConfig::default(),
                ),
            )
        },
    )
    .expect("tool runtime");
    let coordinator = crate::capabilities::CapabilityCoordinator::new(
        crate::capabilities::CapabilityCoordinatorConfig {
            source_demand: crate::capabilities::source::ToolSourceDemand::default(),
            conversation_id: conversation_id.clone(),
            workspace: tool_runtime.workspace().clone(),
            base_tool_registry: Arc::new(crate::tools::executor::ToolRegistry::new()),
            extension_tools: tool_runtime.extension_tool_plane(),
            agent_activation: fixture_activation(&tool_runtime),
            skill_discovery: crate::skills::SkillDiscoveryConfig::default(),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: tool_runtime.environment().clone(),
            environment_store_root: dir.path().join("skill-env"),
        },
    )
    .expect("coordinator");
    let candidate = coordinator.prepare_candidate().await.expect("prepare");
    coordinator.commit(candidate).expect("commit");
    let model = Arc::new(FakeModel::new(scripts));
    let adapter: Arc<dyn ModelAdapter> = model.clone();
    let estimator: Arc<dyn TokenEstimator> = Arc::new(DefaultTokenEstimator);
    let config = SessionConfig {
        explicit_model: true,
        agent_id: AgentId::new("agent-a"),
        model: scripted_session_model(adapter),
        approval_mode: ApprovalMode::FullAccess,
        model_timeout_policy: rustx_model::deadline::ModelTimeoutPolicy::default(),
        tool_deadline_policy:
            rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        context: ConversationContextConfig {
            status_clock: std::sync::Arc::new(crate::context::SystemClock),

            estimator,
            status_engine: Some(AgentStatusEngine::default()),
        },
        tool_runtime,
        resources: test_resources(&coordinator),
        capability: coordinator,
        clock: None,
        initial_messages,
        subagents: None,
        role: ConversationRole::Root,
    };
    match probe {
        Some(probe) => SessionDriver::with_probe(config, probe),
        None => SessionDriver::new(config),
    }
    .map(|runtime| (runtime, model))
}

pub(super) async fn runtime_at(
    dir: &tempfile::TempDir,
    conversation_id: &str,
    initial_messages: Vec<MessageBlock>,
    scripts: Vec<Vec<FakeStep>>,
) -> Result<SessionDriver, SessionDriverError> {
    runtime_with_model_at(dir, conversation_id, initial_messages, scripts)
        .await
        .map(|(runtime, _)| runtime)
}

pub(super) fn fixed_time() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-08-07T12:00:00Z")
        .expect("parse")
        .with_timezone(&chrono::Utc)
}

pub(super) fn assistant_tool_block(id: &str, call: &str) -> MessageBlock {
    MessageBlock::Assistant(rustx_transcript::message::types::AssistantMessageBlock {
        aborted: false,
        id: crate::runtime::identity::MessageId::new(id),
        content: vec![
            rustx_transcript::message::types::AssistantContentBlock::ToolCall(
                rustx_transcript::tools::types::ToolCall {
                    id: crate::runtime::identity::ToolCallId::new(call),
                    tool_id: crate::runtime::identity::ToolId::new("tool-a"),
                    name: "alpha".to_owned(),
                    arguments: serde_json::json!({}),
                    arguments_error: None,
                },
            ),
        ],
    })
}

pub(super) fn tool_result_block(call: &str) -> MessageBlock {
    MessageBlock::Tool(rustx_transcript::message::types::ToolMessageBlock {
        occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
            crate::runtime::identity::MessageId::new("assistant-tool"),
            rustx_transcript::message::types::ContentBlockIndex::new(0),
        ),
        id: crate::runtime::identity::MessageId::new(format!("tool-{call}")),
        tool_call_id: crate::runtime::identity::ToolCallId::new(call),
        tool_id: crate::runtime::identity::ToolId::new("tool-a"),
        result: rustx_transcript::tools::types::ToolExecutionResult {
            todo_effects: Vec::new(),
            deliveries: Vec::new(),
            status: rustx_transcript::tools::types::ToolExecutionStatus::Success,
            content: Vec::new(),
            duration_ms: 1,
            exit_code: None,
            artifacts: Vec::new(),
            truncation: None,
            workflow: None,
            managed_output: None,
        }
        .into(),
    })
}

pub(super) fn seed_user(id: &str, text: &str) -> MessageBlock {
    MessageBlock::User(rustx_transcript::message::types::UserMessageBlock {
        id: crate::runtime::identity::MessageId::new(id),
        content: text_content(text),
        source: UserSource::Human,
        kind: InboundKind::Message,
        timestamp: Some(fixed_time()),
    })
}

pub(super) fn seed_crash_prefix(
    dir: &tempfile::TempDir,
    conversation_id: &str,
    seed: &[MessageBlock],
    commit: impl FnOnce(&rustx_session::Session, &ConversationId),
) -> std::path::PathBuf {
    let conversation_id = ConversationId::new(conversation_id);
    std::fs::create_dir_all(dir.path().join("workspace")).expect("workspace");
    let artifacts = dir.path().join("artifacts");
    std::fs::create_dir_all(&artifacts).expect("artifacts");
    let store_path = artifacts.join("conversation.sqlite");
    {
        let store =
            rustx_session::Session::open(conversation_id.clone(), &store_path).expect("open");
        store.initialize(seed).expect("seed");
        commit(&store, &conversation_id);
    }
    store_path
}

pub(super) fn attempt_event(
    conversation_id: &ConversationId,
    event_id: &str,
    attempt_id: &AttemptId,
    event: rustx_events::types::RuntimeEvent,
) -> rustx_events::types::RuntimeEventEnvelope {
    rustx_events::types::RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: crate::runtime::identity::EventId::new(event_id),
        sequence: 0,
        conversation_id: conversation_id.clone(),
        attempt_id: Some(attempt_id.clone()),
        turn_id: None,
        timestamp: fixed_time(),
        event,
    }
}

pub(super) fn append_completed_request(
    store: &rustx_session::Session,
    conversation_id: &ConversationId,
    attempt_id: &AttemptId,
    request_id: &crate::runtime::identity::RequestId,
) {
    let mut event = attempt_event(
        conversation_id,
        "request-completed",
        attempt_id,
        rustx_events::types::RuntimeEvent::ModelRequestCompleted {
            owner: rustx_model::snapshot::ModelRequestOwner::Agent {
                identity: rustx_model::snapshot::RequestIdentity {
                    attempt_id: attempt_id.clone(),
                    turn: TurnId::new("0"),
                    retry_number: 0,
                },
            },
            request_id: request_id.clone(),
            finish_reason: rustx_transcript::model::finish::ModelFinishReason::Stop,
            usage: None,
            generation: None,
        },
    );
    event.turn_id = Some(TurnId::new("0"));
    store
        .append_fixture_event(event)
        .expect("request completed");
}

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
        ResolvedSubagentSpec, ResolvedSubagentTool, SubagentResolution, SubagentResolutionError,
        SubagentResolver,
    },
    rustx_events::runtime::subagent::SubagentName,
};

const KEY_ENV: &str = "RUSTX_ISSUE144_KEY";

const MODELS: &str = r#"[providers.local]
protocol = "openai_chat_completions"
base_url = "http://127.0.0.1:9/v1"
api_key = "$RUSTX_ISSUE144_KEY"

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

[models."local/model-b"]
provider = "local"
id = "model-b"
context_window = 128000
max_output_tokens = 512

[models."local/model-b".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."local/model-b".compat]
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

fn resolve(
    resources: &RuntimeResourceSnapshot,
    name: &SubagentName,
    attempt_model: &SessionModelConfig,
    models: &ModelBindingRegistry,
) -> Result<ResolvedSubagentSpec, SubagentResolutionError> {
    SubagentResolver::resolve(&SubagentResolution {
        resources,
        agent: name,
        attempt_model,
        models,
    })
}

fn inherited_model() -> SessionModelConfig {
    SessionModelConfig::of(ModelRef::parse("local/model-a").expect("model reference"))
}

struct Lab {
    dir: tempfile::TempDir,
}

impl Lab {
    fn new() -> Self {
        let lab = Self {
            dir: tempfile::tempdir().expect("lab directory"),
        };
        std::fs::create_dir_all(lab.workspace()).unwrap();
        std::fs::write(
            lab.workspace().join("AGENTS.md"),
            "workspace instructions\n",
        )
        .unwrap();
        std::fs::write(
            lab.root().join("rustx.toml"),
            format!("[agent.model]\nmodel = 'local/model-a'\n{MODELS}"),
        )
        .unwrap();
        lab
    }

    fn root(&self) -> &std::path::Path {
        self.dir.path()
    }

    fn workspace(&self) -> std::path::PathBuf {
        self.root().join("workspace")
    }

    fn role(&self, name: &str, capabilities: &str) -> std::path::PathBuf {
        let directory = self.workspace().join(".agents/agents");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("{name}.md"));
        std::fs::write(
            &path,
            format!(
                "---\ndescription: Review\ncapabilities: {capabilities}\n---\nReview the task."
            ),
        )
        .unwrap();
        path
    }

    fn write_skill(&self, name: &str, description: &str) {
        let directory = self.workspace().join(".agents/skills").join(name);
        std::fs::create_dir_all(&directory).expect("skill directory");
        std::fs::write(
            directory.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n\n{name} body\n"),
        )
        .expect("SKILL.md");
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
async fn clean_workspace_has_two_immutable_roles_without_creating_files() {
    let lab = Lab::new();
    let product = lab.compose().await;
    let resources = product.runtime().runtime_resources();
    assert_eq!(resources.delegatable_agents().len(), 2);
    assert!(!lab.workspace().join(".agents/agents").exists());
    let read = resolve(
        &resources,
        &agent("explore"),
        &inherited_model(),
        &model_registry(),
    )
    .unwrap();
    let mut names = read.tool_names();
    names.sort_unstable();
    assert_eq!(names, ["find", "grep", "ls", "read"]);
    assert!(read.materialization.is_empty());
    assert!(read.resource_sources.is_empty());
    assert_eq!(
        read.skills,
        [] as [rustx::runtime::subagent::ResolvedSubagentSkill; 0]
    );
    assert!(read.selection.hooks.is_empty());
    for name in ["write", "edit", "bash", "present", "ask_user_question"] {
        assert!(!read.selection.routes.native[name].reachable());
    }
    let inherited = SessionModelConfig::of(ModelRef::parse("local/model-b").unwrap());
    let general = resolve(
        &resources,
        &SubagentName::general_purpose(),
        &inherited,
        &model_registry(),
    )
    .unwrap();
    assert_eq!(general.model.configured, inherited);
    assert!(general.tool_names().contains(&"bash"));
    assert!(!general.tool_names().contains(&"grep"));
    assert_ne!(general.definition_digest, read.definition_digest);
    assert_eq!(
        read,
        serde_json::from_slice::<ResolvedSubagentSpec>(&serde_json::to_vec(&read).unwrap())
            .unwrap()
    );
    product.shutdown().await.unwrap();
}

#[tokio::test]
async fn profile_edits_and_removal_affect_only_new_admissions() {
    let lab = Lab::new();
    let admit = |resources: &RuntimeResourceSnapshot| {
        resolve(
            resources,
            &agent("reviewer"),
            &inherited_model(),
            &model_registry(),
        )
    };
    lab.role("reviewer", "[read]");
    let first = lab.compose().await;
    let initial = first.runtime().runtime_resources();
    let retained = admit(&initial).unwrap();
    assert!(retained.tool_names().contains(&"read"));
    let path = lab.role("reviewer", "[]");
    let mut paths = lab.paths();
    paths.runtime_root = lab.root().join("edited-runtime");
    let edited = paths.compose(&dependencies()).await.unwrap();
    let next = edited.runtime().runtime_resources();
    let fresh = admit(&next).unwrap();
    assert_eq!(fresh.tool_names(), [] as [&str; 0]);
    assert_ne!(fresh.profile_digest(), retained.profile_digest());
    assert_ne!(fresh.definition_digest, retained.definition_digest);
    std::fs::remove_file(path).unwrap();
    paths.runtime_root = lab.root().join("removed-runtime");
    let removed = paths.compose(&dependencies()).await.unwrap();
    assert!(matches!(
        admit(&removed.runtime().runtime_resources()),
        Err(SubagentResolutionError::UnknownAgent { .. })
    ));
    assert_eq!(admit(&initial).unwrap(), retained);
    assert_eq!(admit(&next).unwrap(), fresh);
    removed.shutdown().await.unwrap();
    edited.shutdown().await.unwrap();
    first.shutdown().await.unwrap();
}

#[test]
fn invalid_agent_names_are_rejected_deterministically() {
    for spelling in ["Explore", "2explore", "explore/child", "explore agent", ""] {
        assert!(
            SubagentName::parse(spelling).is_err(),
            "{spelling:?} must not be a canonical agent name"
        );
    }
    assert_eq!(agent("deep-research_2").as_str(), "deep-research_2");
}

#[test]
fn the_committed_identity_survives_a_durable_round_trip() {
    use rustx::runtime::identity::{AgentId, ConversationId, EventId, SubagentId, ToolCallId};
    use rustx_events::types::{RuntimeEvent, RuntimeEventEnvelope};
    use rustx_session::Session;

    let dir = tempfile::tempdir().expect("durable directory");
    let conversation_id = ConversationId::new("conv_dda706ba-ff58-725c-8279-ed898926fc1b");
    let store = Session::open(
        conversation_id.clone(),
        &dir.path().join("conversation.sqlite"),
    )
    .expect("durable store");
    store.initialize(&[]).expect("bootstrap");

    let subagent_id = SubagentId::for_conversation(&conversation_id, 1);
    let committed = RuntimeEventEnvelope {
        tool_occurrence: None,
        observation: None,
        event_id: EventId::new(format!("subagent-committed-event:{subagent_id}")),
        sequence: 0,
        conversation_id: conversation_id.clone(),
        attempt_id: None,
        turn_id: None,
        timestamp: chrono::Utc::now(),
        event: RuntimeEvent::SubagentOwnershipCommitted {
            task_name: Some(
                rustx_events::runtime::subagent::AgentTaskName::parse("explore_1").unwrap(),
            ),
            parent_agent_id: rustx::runtime::identity::AgentId::new("agent-parent"),
            admitted_authority: None,
            expires_at: chrono::Utc::now() + chrono::TimeDelta::hours(1),
            subagent_id: subagent_id.clone(),
            child_agent_id: AgentId::new(format!("agent-{subagent_id}")),
            child_conversation_id: crate::common::identity::child_conversation_id(
                subagent_id.as_str(),
            ),
            origin: rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool {
                delivery: None,
                invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                    call_id: ToolCallId::new("call-sub"),
                },
            },
            agent: "explore".to_owned(),
            definition_digest: "sha256:d1".to_owned(),
            profile_digest: "sha256:profile".to_owned(),
            ownership: rustx_events::types::SubagentOwnershipKind::Normal,
            workspace: std::path::PathBuf::from("/shared-workspace"),
        },
    };
    let (committed, authority) = crate::agent_authority::admit_agent(committed);
    store
        .admit_agent_fixture(committed, &authority)
        .expect("durable ownership commit");

    let events = store.read_events(None, 64).expect("read events").events;
    let fact = events
        .iter()
        .find_map(|envelope| match &envelope.event {
            RuntimeEvent::SubagentOwnershipCommitted {
                agent,
                definition_digest,
                profile_digest,
                ..
            } => Some((
                agent.clone(),
                definition_digest.clone(),
                profile_digest.clone(),
            )),
            _ => None,
        })
        .expect("the ownership fact round-trips");
    assert_eq!(
        fact,
        (
            "explore".to_owned(),
            "sha256:d1".to_owned(),
            "sha256:profile".to_owned()
        ),
        "both the source-definition identity and the effective execution-profile identity are \
         durable facts"
    );
}

#[test]
fn the_session_view_projection_carries_the_named_identity() {
    use rustx::runtime::identity::{AgentId, ConversationId, SubagentId, ToolCallId};
    use rustx::runtime::subagent::{SubagentSnapshot, SubagentState};
    use rustx::session_view::snapshot::ViewAgent;

    let snapshot = SubagentSnapshot {
        ownership: rustx_events::types::SubagentOwnershipKind::Normal,
        parent_agent_id: AgentId::new("parent"),
        subagent_id: SubagentId::new("conv-1-subagent-1"),
        child_agent_id: AgentId::new("agent-child"),
        child_conversation_id: ConversationId::new("conv_57d68983-5497-771e-8aaa-5f1356061697"),
        origin: rustx_events::runtime::subagent::AgentActivationOrigin::CreationTool {
            delivery: None,
            invocation_id: rustx_transcript::tools::types::ToolInvocationId::Agent {
                call_id: ToolCallId::new("call-1"),
            },
        },
        agent: "explore".to_owned(),
        definition_digest: "sha256:d1".to_owned(),
        profile_digest: "sha256:p1".to_owned(),
        workspace: std::path::PathBuf::from("/shared-workspace"),
        state: SubagentState::Running,
        cancel_reason: None,
        detail: None,
        observation: rustx::runtime::subagent::SubagentObservation::default(),
        profile: None,
        settlement: rustx::runtime::subagent::SubagentSettlement::default(),
        started_at: chrono::Utc::now(),
    };
    let view = ViewAgent {
        once: false,
        deferred_fields: Vec::new(),
        title: "Explore task".to_owned(),
        activation_id: snapshot.subagent_id.clone(),
        agent_id: snapshot.child_agent_id.clone(),
        child_conversation_id: snapshot.child_conversation_id.clone(),
        agent: snapshot.agent.clone(),
        definition_digest: snapshot.definition_digest.clone(),
        profile_digest: snapshot.profile_digest.clone(),
        state: rustx::runtime::subagent::AgentState::Active,
        activation_state: snapshot.state,
        current_activation: Some(snapshot.subagent_id.clone()),
        parent_agent_id: snapshot.parent_agent_id.clone(),
        detail: None,
        observation: snapshot.observation.clone(),
        execution_profile: None,
        started_at: snapshot.started_at,
        workspace: snapshot.workspace.clone(),
    };
    let wire = serde_json::to_value(&view).expect("serialize the projection");
    assert_eq!(wire["agent"], "explore");
    assert_eq!(wire["definition_digest"], "sha256:d1");
    assert_eq!(
        wire["profile_digest"], "sha256:p1",
        "the effective execution profile identity is projected beside the definition identity"
    );
    assert!(
        wire.get("profile").is_none(),
        "the obsolete profile field is absent from the wire shape: {wire}"
    );
    assert_eq!(wire["workspace"], "/shared-workspace");
    let mut retired = wire.clone();
    retired["workspace"] = serde_json::json!({
        "logical_workspace": "/shared-workspace",
        "isolation": {"type": "shared"},
        "resource_state": "none"
    });
    assert!(
        serde_json::from_value::<ViewAgent>(retired).is_err(),
        "the retired Agent workspace object is refused at the wire boundary"
    );

    let obsolete = serde_json::json!({
        "subagent_id": "conv-1-subagent-1",
        "child_agent_id": "agent-child",
        "child_conversation_id": "conv-1-subagent-1",
        "profile": "explore",
        "state": "running"
    });
    assert!(
        serde_json::from_value::<ViewAgent>(obsolete).is_err(),
        "the profile-shaped contract must fail"
    );
}

/// A `rustx.toml` whose `local/model-a` has materially different semantics
/// from [`MODELS`]: a different endpoint, protocol, context window, output
/// budget, compat metadata, and request parameters — and no `model-b` at
/// all, so a re-resolving child would also *fail* where the parent
/// succeeded.
const MODELS_MUTATED: &str = r#"[providers.local]
protocol = "anthropic_messages"
base_url = "http://127.0.0.1:10/v2"
api_key = "$RUSTX_ISSUE144_KEY"

[models."local/model-a"]
provider = "local"
id = "model-a"
context_window = 1000
max_output_tokens = 64
request_params = '{"temperature":0.9}'

[models."local/model-a".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
"#;

/// Blocker 1: the child's model semantics are frozen by the parent, so a
/// `rustx.toml` edit that lands between the freeze and the child's
/// composition cannot be observed by that child.
///
/// The race is driven by two explicit linearizations — the resolver call
/// returns before the file is rewritten, and the child model authority is
/// composed after it — never by a sleep.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_frozen_child_model_never_observes_a_later_rustx_toml_edit() {
    use rustx::model::session::SessionModelState;
    use rustx_declarations::model::protocol::ModelProtocol;

    let lab = Lab::new();
    let product = lab.compose().await;
    let resources = product.runtime().runtime_resources();

    let resolved = resolve(
        &resources,
        &agent("explore"),
        &inherited_model(),
        &model_registry(),
    )
    .expect("the child resolves under M1");
    let frozen = resolved.model.clone();
    assert_eq!(
        frozen.primary.protocol,
        ModelProtocol::OpenAiChatCompletions
    );
    assert_eq!(frozen.primary.context_window, 128_000);
    assert_eq!(frozen.primary.max_output_tokens, 512);
    assert_eq!(frozen.primary.binding.base_url, "http://127.0.0.1:9/v1");
    assert!(frozen.primary.request_params.is_empty());

    let over_the_wire: rustx::runtime::subagent::ResolvedSubagentSpec =
        serde_json::from_slice(&serde_json::to_vec(&resolved).expect("encode"))
            .expect("decode the frozen specification");
    assert_eq!(over_the_wire, resolved);

    let path = lab.root().join("rustx.toml");
    let original = std::fs::read_to_string(&path).unwrap();
    assert!(original.contains(MODELS));
    std::fs::write(path, original.replace(MODELS, MODELS_MUTATED))
        .expect("mutate authored Provider/Model domains");

    let mutated = ModelCatalog::from_toml_slice(MODELS_MUTATED.as_bytes()).expect("M2 parses");
    let mutated_registry = ModelBindingRegistry::new(
        mutated
            .resolve(dependencies().credentials.as_deref().unwrap())
            .expect("M2 resolves"),
    )
    .expect("M2 binds");
    let reresolved = mutated_registry
        .resolve(&inherited_model().selection())
        .expect("M2 still has local/model-a");
    assert_eq!(reresolved.protocol(), ModelProtocol::AnthropicMessages);
    assert_eq!(reresolved.context_window(), 1_000);
    assert!(
        mutated_registry
            .resolve(
                &SessionModelConfig::of(ModelRef::parse("local/model-b").expect("reference"))
                    .selection()
            )
            .is_err(),
        "M2 really did remove a model the parent could resolve"
    );

    let child = SessionModelState::frozen(
        &over_the_wire.model,
        dependencies().credentials.as_deref().unwrap(),
    )
    .expect("the child materializes the frozen authority");
    let attempt = child.snapshot().unwrap();
    assert_eq!(
        attempt.primary().protocol(),
        ModelProtocol::OpenAiChatCompletions,
        "the child speaks the protocol the parent froze, not M2's"
    );
    assert_eq!(attempt.primary().context_window(), 128_000);
    assert_eq!(attempt.primary().max_output_tokens(), 512);
    assert_eq!(attempt.primary().model_ref().to_string(), "local/model-a");
    assert!(
        attempt.primary().request_params().is_empty(),
        "M2's model default request parameters are never observed: {:?}",
        attempt.primary().request_params()
    );
    assert_eq!(
        child.catalog_view().models.len(),
        1,
        "a frozen authority publishes exactly the model it froze"
    );
    assert!(
        child.registry().is_none(),
        "a frozen authority owns no mutable catalog to re-resolve against"
    );

    let pinned_frozen = rustx::model::frozen::FrozenModelSpec::freeze(
        &model_registry(),
        &SessionModelConfig::of(ModelRef::parse("local/model-b").expect("reference")),
    )
    .expect("the parent froze model-b under M1");
    assert!(
        SessionModelState::frozen(
            &pinned_frozen,
            dependencies().credentials.as_deref().unwrap()
        )
        .is_ok(),
        "a child frozen on a model M2 removed still starts"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_product_default_builtin_policy_survives_child_materialization_exactly() {
    use rustx::tools::executor::ToolRegistry;
    use rustx::tools::native::register_subagent_child_tools;
    use rustx_transcript::tools::types::ToolExecutionPolicy;

    let lab = Lab::new();
    lab.role("reviewer", "[terminal]");
    let product = lab.compose().await;
    let resources = product.runtime().runtime_resources();

    let resolved = resolve(
        &resources,
        &agent("reviewer"),
        &inherited_model(),
        &model_registry(),
    )
    .expect("the child resolves");
    let frozen = match &resolved.tools[0] {
        ResolvedSubagentTool::Builtin { definition, .. } => definition.clone(),
        other @ ResolvedSubagentTool::Source { .. } => {
            panic!("expected a frozen Builtin, found {other:?}")
        }
    };
    assert_eq!(
        frozen.execution_policy,
        ToolExecutionPolicy::ForegroundOnly,
        "Bash product default is ForegroundOnly"
    );

    let over_the_wire: rustx::runtime::subagent::ResolvedSubagentSpec =
        serde_json::from_slice(&serde_json::to_vec(&resolved).expect("encode")).expect("decode");
    let wire_definitions: Vec<_> = over_the_wire
        .tools
        .iter()
        .map(|tool| tool.definition().clone())
        .collect();
    let mut registry = ToolRegistry::new();
    register_subagent_child_tools(
        &mut registry,
        &wire_definitions,
        over_the_wire.selection.terminal,
    )
    .expect("the child materializes the frozen definitions");

    let child_definition = registry
        .definitions()
        .into_iter()
        .find(|definition| definition.name == "bash")
        .expect("the child registered bash")
        .clone();
    assert_eq!(
        child_definition, frozen,
        "the child holds the whole parent-frozen definition, not a rebuilt default"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skill_version_identity_is_frozen_across_the_boundary() {
    let lab = Lab::new();
    lab.write_skill("alpha", "the first skill");
    lab.role("reviewer", "[extensions]");
    let product = lab.compose().await;
    let resources = product.runtime().runtime_resources();

    let admitted = resources
        .capability()
        .skills()
        .packages()
        .iter()
        .find(|package| package.name() == "alpha")
        .expect("the generation admitted alpha")
        .clone();

    let resolved = resolve(
        &resources,
        &agent("reviewer"),
        &inherited_model(),
        &model_registry(),
    )
    .expect("the allowlist resolves");
    assert_eq!(resolved.skills.len(), 1);
    assert_eq!(&resolved.skills[0].binding.skill_id, admitted.id());
    assert_eq!(
        &resolved.skills[0].binding.version_id,
        admitted.version_id()
    );

    let over_the_wire: rustx::runtime::subagent::ResolvedSubagentSpec =
        serde_json::from_slice(&serde_json::to_vec(&resolved).expect("encode")).expect("decode");
    assert_eq!(over_the_wire.skills, resolved.skills);
    assert_eq!(&over_the_wire.skills[0].binding.skill_id, admitted.id());
    assert_eq!(
        &over_the_wire.skills[0].binding.version_id,
        admitted.version_id()
    );

    assert_eq!(over_the_wire.skills[0].catalog_entry.name, "alpha");
    assert_eq!(
        over_the_wire.skills[0].catalog_entry.description,
        "the first skill"
    );
    let encoded = serde_json::to_string(&over_the_wire.skills).expect("encode the frozen skills");
    assert!(
        !encoded.contains("beta"),
        "an unselected Skill stays invisible: {encoded}"
    );

    assert!(
        !encoded.contains("alpha body"),
        "progressive disclosure is preserved: no body crosses the boundary"
    );

    lab.write_skill("alpha", "a completely different description");
    std::fs::write(
        lab.workspace()
            .join(".agents/skills/alpha")
            .join("SKILL.md"),
        "---\nname: alpha\ndescription: a completely different description\n---\n\nrewritten body\n",
    )
    .expect("rewrite SKILL.md");
    product.shutdown().await.expect("settle the original owner");
    drop(resources);
    drop(product);
    let reloaded = (lab.paths())
        .compose(&dependencies())
        .await
        .expect("the rewritten workspace composes");
    let rewritten = reloaded
        .runtime()
        .runtime_resources()
        .capability()
        .skills()
        .packages()
        .iter()
        .find(|package| package.name() == "alpha")
        .expect("alpha is still admitted")
        .clone();
    assert_ne!(
        rewritten.version_id(),
        admitted.version_id(),
        "the rewritten Skill really is a different version"
    );
    assert_eq!(
        &over_the_wire.skills[0].binding.version_id,
        admitted.version_id(),
        "the old frozen specification still names the version it froze"
    );
    assert_eq!(
        over_the_wire.skills[0].catalog_entry.description, "the first skill",
        "and its frozen metadata is not reinterpreted either"
    );
}

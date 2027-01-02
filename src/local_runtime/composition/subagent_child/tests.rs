use rustx_declarations::capabilities::selection::{
    CodeMode, SourceExposure, SourcePolicyDocument, SourceToolSelection,
};

use std::sync::Arc;

use super::super::{ChildPreparation, LocalConversationCore, LocalRuntimeDependencies};
use crate::model::catalog::MapCredentialEnvironment;
use crate::runtime::identity::{AgentId, ConversationId, SubagentId, ToolId};
use crate::runtime::resources::ProjectContextFile;
use crate::runtime::subagent::ipc::{SUBAGENT_IPC_VERSION, SubagentChildSpec};
use crate::runtime::subagent::resolver::{ResolvedSubagentSpec, ResolvedSubagentTool};
use rustx_events::runtime::subagent::SubagentName;
use rustx_transcript::tools::types::{
    ToolDefinition, ToolExecutionPolicy, ToolInvocationPolicy, ToolOrigin, ToolReplayPolicy,
};

#[cfg(feature = "mcp-fixture")]
mod resources;

const MODELS: &str = r#"[providers.local]
protocol = "openai_chat_completions"
base_url = "http://127.0.0.1:9/v1"
api_key = "$RUSTX_CHILD_KEY"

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
            "RUSTX_CHILD_KEY".to_owned(),
            "test-only-secret".to_owned(),
        )]))),
        ..LocalRuntimeDependencies::default()
    }
}

fn builtin_with_policy(name: &str, policy: ToolInvocationPolicy) -> ResolvedSubagentTool {
    let definition = crate::tools::native::subagent_child_definition(name, policy)
        .expect("the child plane implements this native capability");
    ResolvedSubagentTool::Builtin {
        tool_id: definition.id.clone(),
        name: definition.name.clone(),
        definition,
    }
}

fn builtin(name: &str) -> ResolvedSubagentTool {
    builtin_with_policy(name, ToolInvocationPolicy::default())
}

#[tokio::test]
async fn child_model_inventory_contains_present_only_when_frozen_admission_selects_it() {
    let directory = lab();
    let core = LocalConversationCore::compose_subagent_child(
        &spec(
            directory.path(),
            vec![builtin("read")],
            Vec::new(),
            Vec::new(),
        ),
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .unwrap();
    let snapshot = core.capability().current_snapshot();
    assert!(
        snapshot
            .tool_registry()
            .model_definitions()
            .iter()
            .all(|tool| tool.name != "present")
    );
    let present = crate::tools::native::definitions(
        crate::tools::native::NativeToolPolicies::default(),
        &crate::runtime::subagent::AgentCatalog::empty(),
    )
    .into_iter()
    .map(|(tool, _)| tool)
    .find(|tool| tool.name == "present")
    .unwrap();
    let forced = ResolvedSubagentTool::Builtin {
        tool_id: present.id.clone(),
        name: present.name.clone(),
        definition: present,
    };
    drop(core);
    let result = LocalConversationCore::compose_subagent_child(
        &spec(directory.path(), vec![forced], Vec::new(), Vec::new()),
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await;
    assert!(
        result.is_ok(),
        "an admitted child can declare files through its own conversation"
    );
}

fn spec(
    root: &std::path::Path,
    tools: Vec<ResolvedSubagentTool>,
    project_instructions: Vec<ProjectContextFile>,
    skills: Vec<crate::runtime::subagent::ResolvedSubagentSkill>,
) -> SubagentChildSpec {
    spec_with_extensions(
        root,
        tools,
        project_instructions,
        skills,
        crate::extensions::NativeAgentExtensions::none(),
    )
}

fn spec_with_extensions(
    root: &std::path::Path,
    tools: Vec<ResolvedSubagentTool>,
    project_instructions: Vec<ProjectContextFile>,
    skills: Vec<crate::runtime::subagent::ResolvedSubagentSkill>,
    extensions: crate::extensions::NativeAgentExtensions,
) -> SubagentChildSpec {
    crate::runtime::local_storage::ProductRoot::create(root).unwrap();
    std::fs::create_dir_all(root.join("sessions/ses_01900000-0000-7000-8000-000000000001/conversations/conv_c89c766b-0004-76cb-8baf-0d5b1a677c1e/incarnation-test")).unwrap();
    let mut child = SubagentChildSpec {
        session_id: crate::runtime::identity::SessionId::new(
            "ses_01900000-0000-7000-8000-000000000001",
        ),

        protocol_version: SUBAGENT_IPC_VERSION,
        product_root: root.to_path_buf(),
        mcp_oauth_home: None,
        subagent_id: SubagentId::new("conv_c89c766b-0004-76cb-8baf-0d5b1a677c1e"),
        child_conversation_id: ConversationId::new("conv_c89c766b-0004-76cb-8baf-0d5b1a677c1e"),
        child_agent_id: AgentId::new("agent-child"),
        parent_agent_id: AgentId::new("agent-parent"),
        resolved: ResolvedSubagentSpec {
            resource_sources: std::collections::BTreeSet::new(),
            environment: Vec::new(),
            generation: crate::runtime::identity::RuntimeResourceRevision::new(1),
            skill_roots: Vec::new(),

            selection: crate::runtime::agent_profile::FrozenAgentSelection::default(),
            agent: SubagentName::parse("explore").expect("canonical name"),
            definition_digest: serde_json::from_value::<
                crate::runtime::subagent::NamedAgentDefinitionDigest,
            >(serde_json::json!("sha256:frozen"))
            .expect("digest"),
            instructions: "frozen child instructions".to_owned(),
            model: crate::model::frozen::test_frozen_model_spec(
                serde_json::from_value(serde_json::json!("local/model-a")).expect("model ref"),
            ),
            tools,
            skills,
            project_instructions,
            materialization:
                crate::runtime::subagent::resolver::ResolvedSubagentMaterialization::default(),
            extensions,
        },
        approval_mode:
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::FullAccess,
        model_timeout_policy: rustx_model::deadline::ModelTimeoutPolicy::default(),
        tool_deadline_policy:
            rustx_transcript::tools::deadline::ToolExecutionDeadlinePolicy::default(),
        execution: None,
        workspace: root.join("workspace"),
        incarnation: "incarnation-test".to_owned(),
        terminal: crate::runtime::subagent::ipc::ChildTerminalMode::Normal,
    };
    freeze_selection(&mut child, CodeMode::Direct, false);
    child
}

fn freeze_selection(child: &mut SubagentChildSpec, mode: CodeMode, background: bool) {
    use crate::runtime::agent_profile::{AgentProfileAuthority, AgentScope, resolve_agent_profile};
    use {
        crate::capabilities::AvailableToolCatalog,
        rustx_declarations::capabilities::availability::CapabilitySourceState,
    };
    let resolved = &mut child.resolved;
    let mut profile = crate::local_runtime::config::builtin_root_profile()
        .lower()
        .unwrap();
    profile.extensions = resolved.extensions.clone();
    if let Some(todo) = profile.extensions.todo() {
        profile.tools.native.insert(
            "todo".into(),
            todo.exposure.map_or(SourceExposure::Direct, Into::into),
        );
    }
    profile.tools.mode = mode;
    if background {
        profile
            .tools
            .native
            .insert("background".into(), SourceExposure::Direct);
    }
    let mut exact = std::collections::BTreeMap::<_, Vec<String>>::new();
    for tool in &resolved.tools {
        match tool {
            ResolvedSubagentTool::Builtin { name, .. } => {
                profile
                    .tools
                    .native
                    .insert(name.clone(), SourceExposure::Direct);
            }
            ResolvedSubagentTool::Source {
                source_id,
                definition,
                ..
            } => {
                exact
                    .entry(source_id.clone())
                    .or_default()
                    .push(definition.source_local_name().to_owned());
            }
        }
    }
    for (source, names) in exact {
        profile.tools.sources.insert(
            source,
            SourcePolicyDocument::direct(SourceToolSelection::exact(names).unwrap()),
        );
    }
    for source in &resolved.resource_sources {
        profile
            .tools
            .sources
            .insert(source.clone(), SourcePolicyDocument::DIRECT_ALL);
    }
    let catalog =
        AvailableToolCatalog::metadata(resolved.tools.iter().map(|tool| tool.definition().clone()))
            .with_resource_sources(resolved.resource_sources.clone());
    let availability = profile
        .tools
        .sources
        .keys()
        .map(|source| (source.clone(), CapabilitySourceState::Ready))
        .collect();
    resolved.selection = resolve_agent_profile(
        &profile,
        &AgentProfileAuthority {
            tools: &catalog,
            availability: &availability,
            skills: &crate::skills::SkillSnapshot::default(),
            workflows: &std::collections::BTreeMap::new(),
            scope: AgentScope::OneShotChild,
        },
    )
    .frozen_selection();
}

#[tokio::test]
async fn foreground_child_has_identical_limits_in_direct_and_script_registries() {
    use rustx_transcript::tools::types::TerminalPolicy;
    let dir = lab();
    let mut shell = builtin("bash");
    let ResolvedSubagentTool::Builtin { definition, .. } = &mut shell else {
        unreachable!()
    };
    crate::tools::native::project_bash_definition(definition, TerminalPolicy::Foreground, false);
    let mut child = spec(dir.path(), vec![shell], Vec::new(), Vec::new());
    freeze_selection(&mut child, CodeMode::Hybrid, false);
    let core = LocalConversationCore::compose_subagent_child(
        &child,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .unwrap();
    let lease = core.capability().acquire_attempt_lease();
    assert!(!lease.background_authority()());
    let snapshot = lease.snapshot();
    assert_eq!(
        snapshot.resolved_profile().unwrap().terminal,
        TerminalPolicy::Foreground
    );
    for registry in [snapshot.tool_registry(), snapshot.script_registry()] {
        let bash = registry
            .definition_refs()
            .find(|tool| tool.name == "bash")
            .unwrap();
        assert!(
            bash.input_schema["properties"]
                .get("timeout_seconds")
                .is_some()
        );
        for key in crate::tools::native::BACKGROUND_FIELDS {
            assert!(bash.input_schema["properties"].get(key).is_none());
        }
        for name in crate::tools::native::jobs::NAMES {
            assert!(!registry.names().contains(&name));
        }
    }
}

#[tokio::test]
async fn only_child_routes_bash_jobs_and_todo_without_parent_controls_or_recursion() {
    let dir = lab();
    let mut child = spec_with_extensions(
        dir.path(),
        vec![builtin("bash")],
        Vec::new(),
        Vec::new(),
        crate::extensions::NativeAgentExtensions::with_todo(),
    );
    freeze_selection(&mut child, CodeMode::CodeOnly, true);
    let core = LocalConversationCore::compose_subagent_child(
        &child,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .unwrap();
    let snapshot = core.capability().current_snapshot();
    assert_eq!(
        snapshot.tool_registry().names(),
        ["tool_search", crate::tools::code_mode::NAME]
    );
    assert!(core
        .capability()
        .acquire_attempt_lease()
        .background_authority()());
    let mut script = snapshot.script_registry().names();
    script.sort_unstable();
    assert_eq!(
        script,
        ["bash", "job_kill", "job_list", "job_output", "todo_write"]
    );
    assert_eq!(
        snapshot.tool_routes(),
        Some(&child.resolved.selection.routes)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_binding_gates_historical_guidance_before_activation() {
    use {
        rustx_transcript::message::content::TextBlock,
        rustx_transcript::message::types::UserContentBlock,
    };

    let dir = lab();
    let child_spec = spec(dir.path(), Vec::new(), Vec::new(), Vec::new());
    let path = crate::runtime::subagent::session_store_path(dir.path(), &child_spec.session_id);
    let store =
        rustx_session::Session::open(child_spec.child_conversation_id.clone(), &path).unwrap();
    let accepted = rustx_session::Session::accept_inbound(
        &store,
        rustx_session::InboundDraft {
            message_id: None,
            source: rustx_transcript::message::types::UserSource::Agent {
                agent_id: child_spec.parent_agent_id.clone(),
            },
            kind: rustx_transcript::message::types::InboundKind::Message,
            content: vec![UserContentBlock::Text(TextBlock {
                text: "historical guidance".into(),
            })],
            timestamp: chrono::Utc::now(),
            correlation: None,
        },
    )
    .unwrap();
    let core = LocalConversationCore::compose_subagent_child(
        &child_spec,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .unwrap();
    let (_parent, control) = tokio::net::UnixStream::pair().unwrap();
    let (_observation_parent, observation) = tokio::net::UnixStream::pair().unwrap();
    let dispatcher =
        crate::local_runtime::dispatcher::ChildControlDispatcher::start(control, observation);
    let child = core
        .into_subagent_child_with_route(
            child_spec.subagent_id.clone(),
            Arc::new(
                crate::local_runtime::subagent_child::ChildInteractionRoute::new(
                    dispatcher.handle(),
                ),
            ),
        )
        .unwrap();
    child.runtime().admit_now_for_test();
    assert!(child.runtime().is_activated());
    assert!(!child.runtime().has_current_attempt());
    assert_eq!(
        store.load_pending().unwrap()[0].message_id,
        accepted.message_id
    );
    assert_eq!(
        store.load_canonical().unwrap(),
        [] as [rustx_transcript::message::types::MessageBlock; 0]
    );
    assert!(
        !store
            .read_events(None, 128)
            .unwrap()
            .events
            .iter()
            .any(|event| matches!(
                event.event,
                rustx_events::types::RuntimeEvent::AttemptStarted { .. }
            ))
    );
    child.shutdown().await.unwrap();
    dispatcher.shutdown().await;
    assert_eq!(store.load_pending().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn ext259_parent_and_concurrent_child_todo_lists_never_alias() {
    use rustx_transcript::tools::todo::{TodoStatus, TodoTask};

    let dir = lab();
    let parent_dir = tempfile::tempdir().expect("parent lab");
    std::fs::create_dir_all(parent_dir.path().join("workspace")).expect("parent workspace");

    let parent = crate::tools::runtime::ConversationToolRuntime::from_config(
        ConversationId::new("conv_8248c2d2-79e3-70b0-8093-f6299e1fc8be"),
        crate::tools::runtime::ToolRuntimeConfig::new(
            parent_dir.path().join("workspace"),
            parent_dir.path().join("artifacts"),
        )
        .with_extensions(crate::extensions::NativeAgentExtensions::with_todo()),
    )
    .expect("the parent tool runtime composes Todo");

    let mut children = Vec::new();
    for index in 0..2u8 {
        let mut child_spec = spec_with_extensions(
            dir.path(),
            vec![builtin("read")],
            Vec::new(),
            Vec::new(),
            crate::extensions::NativeAgentExtensions::with_todo(),
        );
        let id = ConversationId::generate();
        child_spec.subagent_id = SubagentId::new(format!("child-{index}"));
        child_spec.child_conversation_id = id.clone();
        std::fs::create_dir_all(
            crate::runtime::subagent::child_conversation_allocation_path(
                dir.path(),
                &child_spec.session_id,
                &id,
            )
            .join(&child_spec.incarnation),
        )
        .expect("child incarnation allocation");
        children.push(
            LocalConversationCore::compose_subagent_child(
                &child_spec,
                &dependencies(),
                &ChildPreparation::detached(),
            )
            .await
            .expect("the child composes its frozen Todo extension"),
        );
    }

    let lists = |core: &LocalConversationCore| {
        core.tool_runtime()
            .todo_snapshot()
            .expect("a Todo-enabled child composes a list")
    };
    assert_eq!(
        parent.todo_snapshot().expect("parent list").todos,
        [] as [rustx_transcript::tools::todo::TodoTask; 0]
    );
    for child in &children {
        assert!(
            lists(child).todos.is_empty(),
            "a child's list is its own conversation's, never its parent's"
        );
    }

    let write = |todos: &crate::tools::todo::ConversationTodoList, subject: &str| {
        let batch = todos.open_batch().expect("a fresh list opens one batch");
        let snapshot = batch.test_writer().replace_direct(vec![TodoTask {
            content: subject.to_owned(),
            status: TodoStatus::Pending,
        }]);
        batch.settle(&[todo_result_message(subject, &snapshot)]);
    };
    write(parent.todos().expect("parent list"), "parent task");
    for (index, child) in children.iter().enumerate() {
        write(
            child
                .tool_runtime()
                .todos()
                .expect("a Todo-enabled child composes a list"),
            &format!("child {index} task"),
        );
    }

    let subjects = |snapshot: &rustx_transcript::tools::todo::TodoSnapshot| {
        snapshot
            .todos
            .iter()
            .map(|task| task.content.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        subjects(&parent.todo_snapshot().expect("parent list")),
        vec!["parent task".to_owned()],
        "no child snapshot merges into the parent's list"
    );
    for (index, child) in children.iter().enumerate() {
        assert_eq!(
            subjects(&lists(child)),
            vec![format!("child {index} task")],
            "two concurrent Todo-enabled children observe neither each other nor the parent"
        );
    }

    write(parent.todos().expect("parent list"), "new parent task");
    for (index, child) in children.iter().enumerate() {
        assert_eq!(subjects(&lists(child)), vec![format!("child {index} task")]);
    }
}

fn todo_result_message(
    id: &str,
    snapshot: &rustx_transcript::tools::todo::TodoSnapshot,
) -> rustx_transcript::message::types::MessageBlock {
    rustx_transcript::message::types::MessageBlock::Tool(
        rustx_transcript::message::types::ToolMessageBlock {
            occurrence: rustx_transcript::message::types::ToolCallOccurrenceRef::new(
                crate::runtime::identity::MessageId::new("assistant"),
                rustx_transcript::message::types::ContentBlockIndex::new(0),
            ),
            id: crate::runtime::identity::MessageId::new(format!("message-{id}")),
            tool_call_id: crate::runtime::identity::ToolCallId::new(format!("call-{id}")),
            tool_id: crate::runtime::identity::ToolId::new(
                rustx_transcript::tools::todo::TODO_TOOL_ID,
            ),
            result: rustx_transcript::tools::types::ToolExecutionResult {
                deliveries: Vec::new(),
                status: rustx_transcript::tools::types::ToolExecutionStatus::Success,
                todo_effects: vec![rustx_transcript::tools::todo::TodoEffect {
                    child: None,
                    snapshot: snapshot.clone().into(),
                }],
                content: Vec::new(),
                duration_ms: 0,
                exit_code: None,
                artifacts: Vec::new(),
                truncation: None,
                workflow: None,
                managed_output: None,
            }
            .into(),
        },
    )
}

fn lab() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("lab");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(workspace.join(".agents/skills/ambient")).expect("skills");
    std::fs::write(dir.path().join("rustx.toml"), MODELS).expect("rustx.toml");
    std::fs::write(
        workspace.join("AGENTS.md"),
        "ambient workspace instructions\n",
    )
    .expect("AGENTS.md");
    std::fs::write(
        workspace.join(".agents/skills/ambient/SKILL.md"),
        "---\nname: ambient\ndescription: an ambient skill\n---\n\nambient body\n",
    )
    .expect("SKILL.md");
    dir
}

fn child_projection(
    child: &super::super::LocalSessionDriver,
) -> Option<crate::session_view::settings::EffectivePlugins> {
    child
        .host()
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("the child host projects its snapshot")
        .0
        .effective_plugins
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn ext256_a_child_projects_only_its_frozen_extension_composition() {
    use crate::session_view::settings::{
        EffectiveAgentStatusExtension, EffectiveBackgroundStatus, EffectivePlugins,
        EffectiveTimeStatus,
    };

    let dir = lab();
    std::fs::write(
        dir.path().join("workspace/rustx.toml"),
        r#"agent_id = "agent-host"


[agent]
[agent.model]
model = "local/model-a"


[agent.context.time]
enabled = true
timezone = "America/New_York"

"#,
    )
    .expect("an ambient root configuration a rereading child would observe");

    let r1 = crate::extensions::NativeAgentExtensions::with_agent_status(serde_json::from_value(serde_json::json!({"time":{"enabled":true,"timezone":"Asia/Shanghai"},"background":{"enabled":false}})).unwrap()).and_todo();
    let expected_r1 = EffectivePlugins {
        goal: None,
        agent_status: Some(EffectiveAgentStatusExtension {
            time: EffectiveTimeStatus {
                enabled: true,
                timezone: Some(chrono_tz::Asia::Shanghai),
            },
            background: EffectiveBackgroundStatus { enabled: false },
        }),
        todo: Some(crate::session_view::settings::EffectiveTodoExtension {}),
    };

    let child = LocalConversationCore::compose_subagent_child(
        &spec_with_extensions(
            dir.path(),
            vec![builtin("read")],
            Vec::new(),
            Vec::new(),
            r1.clone(),
        ),
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the child composes")
    .into_bound()
    .expect("the child binds its own session view host");
    let (snapshot, _) = child
        .host()
        .checkpoint()
        .map(|checkpoint| (checkpoint.snapshot, checkpoint.cursor))
        .expect("child snapshot");
    assert_eq!(
        snapshot.effective_plugins,
        Some(expected_r1.clone()),
        "the child projects the composition its invoking generation froze"
    );
    assert_eq!(
        snapshot.effective_plugins,
        Some(EffectivePlugins::project(
            &child.runtime().native_extensions()
        ))
    );
    // Root configuration cannot leak in: neither the enabled Background
    // nor the America/New_York timezone beside the child appears.
    let projected = snapshot
        .effective_plugins
        .clone()
        .expect("a composed child always projects one");
    let status = projected.agent_status.expect("Agent Status is composed");
    assert_eq!(status.time.timezone, Some(chrono_tz::Asia::Shanghai));
    assert!(!status.background.enabled);
    assert_eq!(
        snapshot.settings_evidence,
        crate::session_view::settings::SettingsEvidence::FrozenChild
    );

    drop(child);
    let bare = LocalConversationCore::compose_subagent_child(
        &spec_with_extensions(
            dir.path(),
            vec![builtin("read")],
            Vec::new(),
            Vec::new(),
            crate::extensions::NativeAgentExtensions::none(),
        ),
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the child composes")
    .into_bound()
    .expect("the child binds its own session view host");
    assert_eq!(
        child_projection(&bare),
        Some(EffectivePlugins {
            goal: None,
            agent_status: None,
            todo: None,
        }),
        "an absent frozen extension stays absent in the projection"
    );

    drop(bare);
    let decoded = serde_json::from_slice::<crate::extensions::NativeAgentExtensions>(
        &serde_json::to_vec(&r1).expect("encode"),
    )
    .expect("decode");
    let staged = LocalConversationCore::compose_subagent_child(
        &spec_with_extensions(
            dir.path(),
            vec![builtin("read")],
            Vec::new(),
            Vec::new(),
            decoded,
        ),
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the child composes")
    .into_bound()
    .expect("the child binds its own session view host");
    assert_eq!(child_projection(&staged), Some(expected_r1));
}

/// Issue #256 regression 9: child materialization never rereads host,
/// project, or root configuration to widen or reinterpret its native
/// Agent Extension set.
///
/// The lab's workspace carries a `rustx.toml` that enables the Agent
/// Status extension with a distinctive timezone. A child whose invoking
/// generation froze *no* extension composes no status engine, and a
/// child whose invoking generation froze a *different* Agent Status
/// configuration composes exactly that one. Neither observes the
/// document on disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ext256_child_materialization_never_rereads_configuration_for_its_extension_set() {
    let dir = lab();
    std::fs::write(
        dir.path().join("workspace/rustx.toml"),
        r#"agent_id = "agent-host"


[agent]
[agent.model]
model = "local/model-a"


[agent.context.time]
enabled = true
timezone = "America/New_York"

"#,
    )
    .expect("an ambient host configuration a rereading child would observe");

    let empty = LocalConversationCore::compose_subagent_child(
        &spec_with_extensions(
            dir.path(),
            vec![builtin("read")],
            Vec::new(),
            Vec::new(),
            crate::extensions::NativeAgentExtensions::none(),
        ),
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the child composes");
    assert!(
        empty.runtime().context_config().status_engine.is_none(),
        "a child frozen with no extension cannot acquire one from the \
             configuration document beside it"
    );
    drop(empty);

    let frozen = crate::extensions::NativeAgentExtensions::with_agent_status(
        serde_json::from_value(
            serde_json::json!({"time":{"enabled":true,"timezone":"Asia/Shanghai"}}),
        )
        .unwrap(),
    );
    let composed = LocalConversationCore::compose_subagent_child(
        &spec_with_extensions(
            dir.path(),
            vec![builtin("read")],
            Vec::new(),
            Vec::new(),
            frozen.clone(),
        ),
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the child composes");
    assert_eq!(
        composed
            .runtime()
            .context_config()
            .status_engine
            .as_ref()
            .expect("the frozen extension is materialized")
            .config(),
        frozen
            .agent_status()
            .expect("the frozen composition carries Agent Status"),
        "the child materializes exactly the frozen decision, never the \
             configuration document's"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_performs_no_project_instruction_or_skill_discovery() {
    let dir = lab();
    let frozen = vec![
        ProjectContextFile {
            path: dir.path().join("frozen-global/AGENTS.md"),
            content: "frozen global guidance".to_owned(),
        },
        ProjectContextFile {
            path: dir.path().join("frozen/AGENTS.md"),
            content: "frozen parent chain".to_owned(),
        },
    ];
    let core = LocalConversationCore::compose_subagent_child(
        &spec(
            dir.path(),
            vec![builtin("read")],
            frozen.clone(),
            Vec::new(),
        ),
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the child composes");
    let resources = core.runtime().runtime_resources();

    assert_eq!(
        resources.project_context_files(),
        frozen,
        "the child observes exactly the frozen chain and never walks ancestors"
    );
    assert_eq!(
        resources.project_instructions(),
        Some(format!(
            "Project-specific instructions and guidelines:\n\n<project_instructions path=\"{}\">\nfrozen global guidance\n</project_instructions>\n\n<project_instructions path=\"{}\">\nfrozen parent chain\n</project_instructions>",
            dir.path().join("frozen-global/AGENTS.md").display(),
            dir.path().join("frozen/AGENTS.md").display()
        ).as_str())
    );
    assert_eq!(
        resources.skill_catalog(),
        None,
        "an empty frozen allowlist means an empty child Skill catalog, \
             whatever the workspace contains"
    );
    assert_eq!(
        resources.agent_profile(),
        Some(
            format!(
                "frozen child instructions\n\n{}",
                crate::runtime::subagent::SUBAGENT_FINAL_REPORT_INSTRUCTION
            )
            .as_str()
        ),
        "the definition's instructions, composed with the runtime-owned final-report rule, \
             are the child's AgentProfile authority"
    );
    assert_eq!(
        core.capability().current_snapshot().tool_registry().names(),
        vec!["read"],
        "the child's active set is exactly its authorized ordinary selection plus its \
             frozen extension Tools"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_final_report_rule_is_runtime_owned_and_terminal_mode_aware() {
    let dir = lab();

    let normal = LocalConversationCore::compose_subagent_child(
        &spec(dir.path(), vec![builtin("read")], Vec::new(), Vec::new()),
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the normal child composes");
    let profile = normal
        .runtime()
        .runtime_resources()
        .agent_profile()
        .expect("agent profile")
        .to_owned();
    assert!(
        profile.starts_with("frozen child instructions\n\n"),
        "the user-authored instructions are preserved first: {profile}"
    );
    assert!(
        profile.contains("Your final response is the complete handoff to the parent agent."),
        "the runtime-owned handoff rule is composed for a normal child: {profile}"
    );

    drop(normal);
    let mut workflow_spec = spec(dir.path(), vec![builtin("read")], Vec::new(), Vec::new());
    freeze_selection(&mut workflow_spec, CodeMode::CodeOnly, false);
    workflow_spec.terminal = crate::runtime::subagent::ipc::ChildTerminalMode::WorkflowOutput {
        output_schema: Some(serde_json::json!({"type": "object"})),
    };
    let workflow = LocalConversationCore::compose_subagent_child(
        &workflow_spec,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the Workflow child composes");
    assert_eq!(
        workflow.runtime().runtime_resources().agent_profile(),
        Some("frozen child instructions"),
        "a Workflow-owned child keeps its structured terminal protocol, unamended"
    );
    let snapshot = workflow.capability().current_snapshot();
    assert_eq!(
        snapshot.tool_registry().names(),
        ["tool_search", crate::tools::code_mode::NAME]
    );
    assert_eq!(snapshot.script_registry().names(), ["read"]);
    assert!(
        workflow
            .workflow_terminal()
            .and_then(|t| t.latch().cloned())
            .is_some()
    );

    drop(workflow);
    let mut text_spec = spec(dir.path(), vec![builtin("read")], Vec::new(), Vec::new());
    text_spec.terminal = crate::runtime::subagent::ipc::ChildTerminalMode::WorkflowOutput {
        output_schema: None,
    };
    let text = LocalConversationCore::compose_subagent_child(
        &text_spec,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the Workflow text child composes");
    let profile = text
        .runtime()
        .runtime_resources()
        .agent_profile()
        .expect("agent profile")
        .to_owned();
    assert!(
        profile.contains("Your final response is the complete result of this workflow step."),
        "a Workflow child whose reply is its result is told so: {profile}"
    );
    assert!(
        matches!(
            text.workflow_terminal(),
            Some(crate::runtime::workflow::WorkflowChildTerminal::Text)
        ),
        "without a schema no workflow_output terminal is installed"
    );
    let refusal = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        text.runtime()
            .child_control()
            .expect("child runtime")
            .submit_parent_guidance(
                "guidance:test:1".into(),
                rustx_transcript::message::types::UserSource::Agent {
                    agent_id: crate::runtime::identity::AgentId::new("agent-parent"),
                },
                Vec::new(),
            )
    }));
    assert!(
        refusal.is_err(),
        "a schema-free Workflow AgentRun is WorkflowAgentRun, never SubagentChild"
    );
}

/// Issue #146: the execution binding is not project-instruction
/// authority. The unrelated AGENTS.md is deliberately above a nested
/// binding (for example an externally created Git worktree); the child
/// still consumes only the parent-frozen chain carried in its typed
/// specification.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_binding_child_never_discovers_ancestor_project_instructions() {
    let dir = lab();
    let binding = dir.path().join("checkouts/feature");
    std::fs::create_dir_all(&binding).expect("nested workspace binding");
    std::fs::write(
        dir.path().join("AGENTS.md"),
        "unrelated ancestor instructions\n",
    )
    .expect("ancestor AGENTS.md");
    let mut child_spec = spec(
        dir.path(),
        vec![builtin("read")],
        vec![ProjectContextFile {
            path: dir.path().join("frozen/AGENTS.md"),
            content: "frozen parent chain".to_owned(),
        }],
        Vec::new(),
    );
    child_spec.workspace = binding;

    let core = LocalConversationCore::compose_subagent_child(
        &child_spec,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the nested-binding child composes");
    let resources = core.runtime().runtime_resources();
    assert_eq!(
        resources.project_context_files(),
        &[ProjectContextFile {
            path: dir.path().join("frozen/AGENTS.md"),
            content: "frozen parent chain".to_owned(),
        }],
        "the execution binding is not project-instruction authority"
    );
    assert_eq!(
        resources.project_instructions(),
        Some(format!(
            "Project-specific instructions and guidelines:\n\n<project_instructions path=\"{}\">\nfrozen parent chain\n</project_instructions>",
            dir.path().join("frozen/AGENTS.md").display()
        ).as_str())
    );
    assert_eq!(resources.skill_catalog(), None);
    // Issue #462 (B02/B03): every child Tool, including Write, Edit and
    // Bash, is rooted at exactly the frozen Session binding.
    assert_eq!(
        core.runtime().tool_runtime().workspace().root(),
        child_spec
            .workspace
            .canonicalize()
            .expect("canonical binding")
    );
    assert_ne!(
        core.runtime().tool_runtime().workspace().root(),
        dir.path().canonicalize().expect("canonical ancestor"),
        "the ancestor cannot substitute for the frozen nested binding"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frozen_skill_definitions_keep_live_locations_without_copying_assets() {
    let dir = lab();
    let source = dir
        .path()
        .canonicalize()
        .unwrap()
        .join(".agents/skills/selected");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(
        source.join("SKILL.md"),
        "---\nname: selected\ndescription: Frozen summary\n---\nold body\n",
    )
    .unwrap();
    let discovery =
        crate::skills::SkillDiscovery::user_root(source.parent().unwrap().to_path_buf()).discover();
    let package = &discovery.packages[0];
    std::fs::File::create(source.join("asset.bin"))
        .unwrap()
        .set_len(2 * 1024 * 1024 * 1024)
        .unwrap();
    let mut child_spec = spec(
        dir.path(),
        vec![builtin("read"), builtin("grep")],
        Vec::new(),
        vec![crate::runtime::subagent::ResolvedSubagentSkill {
            provenance: discovery.provenance[0].clone(),
            binding: crate::protocol::manifest::SkillBinding {
                skill_id: package.id().clone(),
                version_id: package.version_id().clone(),
            },
            catalog_entry: rustx_transcript::context::code_mode::SkillCatalogEntry {
                name: "selected".into(),
                description: "Frozen summary".into(),
                location: package.location().into(),
            },
        }],
    );
    child_spec.resolved.skill_roots = discovery.roots.clone();
    std::fs::write(
        source.join("SKILL.md"),
        "---\nname: selected\ndescription: New summary\n---\ncurrent body\n",
    )
    .unwrap();
    std::fs::create_dir_all(source.parent().unwrap().join("ambient")).unwrap();
    std::fs::write(
        source.parent().unwrap().join("ambient/SKILL.md"),
        "---\nname: ambient\ndescription: New skill\n---\n",
    )
    .unwrap();
    let core = LocalConversationCore::compose_subagent_child(
        &child_spec,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .unwrap();
    let resources = core.runtime().runtime_resources();
    let catalog = resources.skill_catalog().unwrap();
    assert!(catalog.contains("Frozen summary"));
    assert!(
        !catalog.contains("New summary")
            && !catalog.contains("ambient")
            && !catalog.contains("current body")
    );
    assert_eq!(
        resources.capability().model_skill_entries()[0].location,
        package.location()
    );
    assert_eq!(
        resources.capability().skills().bindings()[0].version_id,
        *package.version_id()
    );
    assert!(!child_spec.runtime_root().unwrap().join("skills").exists());
    assert!(
        std::fs::read_to_string(package.location())
            .unwrap()
            .contains("current body")
    );
    assert_eq!(
        core.capability.current_snapshot().tool_registry().names(),
        ["read", "grep"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_composes_with_no_model_catalog_on_disk() {
    let dir = lab();
    std::fs::remove_file(dir.path().join("rustx.toml")).expect("remove the catalog");
    let spec = spec(dir.path(), vec![builtin("read")], Vec::new(), Vec::new());
    let core = LocalConversationCore::compose_subagent_child(
        &spec,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the child composes from the frozen model authority alone");

    let model = core.runtime().model_view();
    assert_eq!(
        model.effective.as_ref().unwrap().model,
        spec.resolved.model.primary.model,
        "the child runs exactly the model its parent froze"
    );
    assert_eq!(
        model.effective.as_ref().unwrap().protocol,
        spec.resolved.model.primary.protocol
    );
    assert_eq!(
        model.effective.as_ref().unwrap().context_window,
        spec.resolved.model.primary.context_window
    );
    assert_eq!(
        core.runtime().model_catalog().models.len(),
        1,
        "a frozen authority publishes exactly the model it froze"
    );
}

/// Cancellation derived from the invoking spawn attempt settles a long
/// preparation — and the in-flight step is **not merely dropped**: the
/// guard fires the one preparation signal and awaits the step's own
/// settlement, so preparatory physical work settles before the
/// preparation reports settled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attempt_cancellation_settles_a_long_preparation() {
    let cancellation = rustx_transcript::runtime::cancellation::CancellationSignal::new();
    let (parent, child) = tokio::net::UnixStream::pair().expect("control pair");
    let (_observation_parent, observation_child) =
        tokio::net::UnixStream::pair().expect("observation pair");
    let dispatcher =
        crate::local_runtime::dispatcher::ChildControlDispatcher::start(child, observation_child);
    let preparation = ChildPreparation::new(cancellation.clone(), dispatcher.handle());

    let settled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let step = {
        let signal = preparation.cancellation();
        let settled = settled.clone();
        async move {
            signal.cancelled().await;
            settled.store(true, std::sync::atomic::Ordering::SeqCst);
            Err::<(), _>(
                rustx_transcript::capabilities::error::CapabilityPreparationError::PreparationSettled(
                    "the step settled its owned work".to_owned(),
                ),
            )
        }
    };
    cancellation.cancel();
    let outcome = preparation.guard(step).await;
    assert!(
        matches!(
            outcome,
            Err(rustx_transcript::capabilities::error::CapabilityPreparationError::PreparationSettled(_))
        ),
        "cancellation settles the preparation: {outcome:?}"
    );
    assert!(
        settled.load(std::sync::atomic::Ordering::SeqCst),
        "the guard awaited the step's settlement before reporting settled"
    );
    drop(parent);
}

/// Parent control-channel EOF is a **physical cancellation
/// authority**, observable **while** composition is in progress: it
/// fires the one preparation cancellation signal (so every preparatory
/// supervised unit is cancelled), and the guard awaits the step's
/// settlement rather than finishing work for a parent that no longer
/// exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parent_loss_settles_a_long_preparation() {
    let (parent, child) = tokio::net::UnixStream::pair().expect("control pair");
    let (_observation_parent, observation_child) =
        tokio::net::UnixStream::pair().expect("observation pair");
    let dispatcher =
        crate::local_runtime::dispatcher::ChildControlDispatcher::start(child, observation_child);
    let handle = dispatcher.handle();
    let preparation = ChildPreparation::new(
        rustx_transcript::runtime::cancellation::CancellationSignal::new(),
        handle.clone(),
    );
    // The step parks on the preparation's one authority: only the
    // guard's parent-loss arm can release it, by firing the signal.
    let settled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let step = {
        let signal = preparation.cancellation();
        let settled = settled.clone();
        async move {
            signal.cancelled().await;
            settled.store(true, std::sync::atomic::Ordering::SeqCst);
            Err::<(), _>(
                rustx_transcript::capabilities::error::CapabilityPreparationError::PreparationSettled(
                    "the step settled its owned work".to_owned(),
                ),
            )
        }
    };
    // The EOF is published by the dispatcher's reader before the guard
    // is entered, so the ordering is a fact rather than a race.
    drop(parent);
    handle.parent_lost_signal().await;

    let outcome = preparation.guard(step).await;
    assert!(
        matches!(
            outcome,
            Err(rustx_transcript::capabilities::error::CapabilityPreparationError::PreparationSettled(_))
        ),
        "parent loss settles the preparation: {outcome:?}"
    );
    assert!(
        settled.load(std::sync::atomic::Ordering::SeqCst),
        "parent loss fired the physical cancellation authority and the step settled"
    );
    assert!(
        preparation.is_settled(),
        "parent loss leaves the preparation settled"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_uninterrupted_preparation_returns_its_result() {
    let (parent, child) = tokio::net::UnixStream::pair().expect("control pair");
    let (_observation_parent, observation_child) =
        tokio::net::UnixStream::pair().expect("observation pair");
    let dispatcher =
        crate::local_runtime::dispatcher::ChildControlDispatcher::start(child, observation_child);
    let preparation = ChildPreparation::new(
        rustx_transcript::runtime::cancellation::CancellationSignal::new(),
        dispatcher.handle(),
    );
    let outcome = preparation.guard(std::future::ready(Ok(7u32))).await;
    assert_eq!(outcome.expect("an uninterrupted preparation"), 7);
    drop(parent);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_step_completing_after_cancellation_is_not_publishable() {
    let cancellation = rustx_transcript::runtime::cancellation::CancellationSignal::new();
    let (parent, child) = tokio::net::UnixStream::pair().expect("control pair");
    let (_observation_parent, observation_child) =
        tokio::net::UnixStream::pair().expect("observation pair");
    let dispatcher =
        crate::local_runtime::dispatcher::ChildControlDispatcher::start(child, observation_child);
    let preparation = ChildPreparation::new(cancellation.clone(), dispatcher.handle());
    cancellation.cancel();
    let outcome = preparation.guard(std::future::ready(Ok(7u32))).await;
    assert!(
        matches!(
            outcome,
            Err(rustx_transcript::capabilities::error::CapabilityPreparationError::PreparationSettled(_))
        ),
        "a cancelled preparation never publishes: {outcome:?}"
    );
    assert!(preparation.is_settled());
    drop(parent);
}

#[cfg(feature = "mcp-fixture")]
fn fixture_binding(test_name: &str, prefix: &str) -> crate::tools::mcp::McpServerBinding {
    crate::tools::mcp::McpServerBinding {
        credentials: crate::credentials::SourceCredentials::default(),
        transport: crate::tools::mcp::McpTransportConfig::Stdio {
            program: std::env::current_exe()
                .expect("test executable")
                .display()
                .to_string(),
            args: crate::tools::mcp::fixture::fixture_spawn_args(test_name),
            cwd: None,
            environment: std::collections::BTreeMap::from([
                (
                    crate::tools::mcp::fixture::FIXTURE_MODE_ENV.to_owned(),
                    "1".to_owned(),
                ),
                (
                    crate::tools::mcp::fixture::TOOL_PREFIX_ENV.to_owned(),
                    prefix.to_owned(),
                ),
            ]),
        },
        policy: ToolInvocationPolicy::default(),
        permissions: None,
        selection: None,
        resources: true,
        paused: false,
        tool_permissions: std::collections::BTreeMap::new(),
        plugin: None,
    }
}

#[cfg(feature = "mcp-fixture")]
async fn frozen_fixture_tool(
    server_id: &crate::runtime::identity::McpServerId,
    binding: &crate::tools::mcp::McpServerBinding,
    workspace: &crate::tools::Workspace,
    name: &str,
) -> ToolDefinition {
    let runtime = crate::tools::mcp::McpServerRuntime::connect_fixture(
        server_id,
        binding,
        workspace,
        std::sync::Arc::new(crate::tools::mcp::McpInvalidationState::new()),
    )
    .await
    .expect("the fixture connects");
    let tools = runtime.list_tools().await.expect("tools/list");
    let tool = tools
        .into_iter()
        .find(|tool| tool.name == name)
        .expect("the fixture publishes the tool");
    runtime.close().await.expect("the fixture runtime closes");
    ToolDefinition {
        output_schema: Some(tool.programmatic_schema().into()),
        id: ToolId::new(format!("mcp:{server_id}:{name}")),
        name: tool.name,
        description: tool.description,
        input_schema: tool.input_schema,
        execution_policy: binding.policy.execution,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Mcp {
            server_id: server_id.clone(),
            source: None,
            annotations: None,
            plugin: None,
        },
    }
}

#[cfg(feature = "mcp-fixture")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_child_materializes_exactly_the_selected_mcp_tool() {
    if crate::tools::mcp::fixture::serve_if_fixture_mode(
        crate::tools::mcp::fixture::FixtureServer::from_env(),
    )
    .await
    {
        return;
    }
    let dir = lab();
    let workspace = crate::tools::Workspace::new(dir.path().join("workspace")).expect("workspace");
    let server_id = crate::runtime::identity::McpServerId::new("alpha");
    let binding = fixture_binding(
        "local_runtime::composition::subagent_child::tests::a_child_materializes_exactly_the_selected_mcp_tool",
        "alpha_",
    );
    let definition = frozen_fixture_tool(&server_id, &binding, &workspace, "alpha_echo").await;
    let identity = crate::tools::mcp::identity::definition_identity(&definition)
        .expect("an MCP definition has an MCP identity");
    let mcp = ResolvedSubagentTool::Source {
        source_id: rustx_declarations::capabilities::source::ToolSourceId::Mcp(server_id.clone()),
        tool_id: definition.id.clone(),
        name: definition.name.clone(),
        identity,
        definition,
    };
    let mut child_spec = spec(
        dir.path(),
        vec![builtin("read"), mcp],
        Vec::new(),
        Vec::new(),
    );
    child_spec.resolved.materialization.sources.insert(
        rustx_declarations::capabilities::source::ToolSourceId::Mcp(server_id),
        binding,
    );

    let core = LocalConversationCore::compose_subagent_child(
        &child_spec,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect("the child materializes its frozen MCP selection");
    let snapshot = core.capability().current_snapshot();
    let mut names = snapshot.tool_registry().names();
    names.sort_unstable();
    assert_eq!(
        names,
        vec!["alpha_echo", "read"],
        "the child Tool Plane is exactly the frozen ordinary selection plus its \
             frozen extension Tools: the fixture also publishes alpha_mutate and \
             alpha_slow, and neither is materialized"
    );
}

#[cfg(feature = "mcp-fixture")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_changed_mcp_definition_fails_before_the_child_is_ready() {
    if crate::tools::mcp::fixture::serve_if_fixture_mode(
        crate::tools::mcp::fixture::FixtureServer::from_env(),
    )
    .await
    {
        return;
    }
    let dir = lab();
    let workspace = crate::tools::Workspace::new(dir.path().join("workspace")).expect("workspace");
    let server_id = crate::runtime::identity::McpServerId::new("beta");
    let binding = fixture_binding(
        "local_runtime::composition::subagent_child::tests::a_changed_mcp_definition_fails_before_the_child_is_ready",
        "beta_",
    );
    let mut definition = frozen_fixture_tool(&server_id, &binding, &workspace, "beta_echo").await;
    definition.description = format!("{} (as the parent froze it)", definition.description);
    let identity = crate::tools::mcp::identity::definition_identity(&definition)
        .expect("an MCP definition has an MCP identity");
    let mcp = ResolvedSubagentTool::Source {
        source_id: rustx_declarations::capabilities::source::ToolSourceId::Mcp(server_id.clone()),
        tool_id: definition.id.clone(),
        name: definition.name.clone(),
        identity,
        definition,
    };
    let mut child_spec = spec(
        dir.path(),
        vec![builtin("read"), mcp],
        Vec::new(),
        Vec::new(),
    );
    child_spec.resolved.materialization.sources.insert(
        rustx_declarations::capabilities::source::ToolSourceId::Mcp(server_id),
        binding,
    );

    let error = LocalConversationCore::compose_subagent_child(
        &child_spec,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect_err("a changed definition must not be executed");
    let rendered = format!("{error:?}");
    assert!(
        rendered.contains("SourceIdentityMismatch"),
        "the failure is a typed cross-process identity mismatch: {rendered}"
    );
    assert!(
        rendered.contains("beta_echo"),
        "the failure names the exact definition: {rendered}"
    );
}

#[cfg(feature = "mcp-fixture")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_mcp_definition_fails_before_the_child_is_ready() {
    if crate::tools::mcp::fixture::serve_if_fixture_mode(
        crate::tools::mcp::fixture::FixtureServer::from_env(),
    )
    .await
    {
        return;
    }
    let dir = lab();
    let server_id = crate::runtime::identity::McpServerId::new("gamma");
    let binding = fixture_binding(
        "local_runtime::composition::subagent_child::tests::a_missing_mcp_definition_fails_before_the_child_is_ready",
        "gamma_",
    );
    let definition = ToolDefinition {
        output_schema: None,
        id: ToolId::new("mcp:gamma:gamma_absent"),
        name: "gamma_absent".to_owned(),
        description: "a tool the server does not publish".to_owned(),
        input_schema: serde_json::json!({"type": "object"}).into(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Mcp {
            server_id: server_id.clone(),
            source: None,
            annotations: None,
            plugin: None,
        },
    };
    let mcp = ResolvedSubagentTool::Source {
        source_id: rustx_declarations::capabilities::source::ToolSourceId::Mcp(server_id.clone()),
        tool_id: definition.id.clone(),
        name: definition.name.clone(),
        identity: crate::tools::mcp::identity::definition_identity(&definition)
            .expect("an MCP definition has an MCP identity"),
        definition,
    };
    let mut child_spec = spec(
        dir.path(),
        vec![builtin("read"), mcp],
        Vec::new(),
        Vec::new(),
    );
    child_spec.resolved.materialization.sources.insert(
        rustx_declarations::capabilities::source::ToolSourceId::Mcp(server_id),
        binding,
    );

    let error = LocalConversationCore::compose_subagent_child(
        &child_spec,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect_err("a missing definition must not be silently omitted");
    assert!(
        format!("{error:?}").contains("SourceToolMissing"),
        "the failure is a typed missing-definition refusal: {error:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_required_mcp_server_fails_child_composition() {
    let dir = lab();
    let server_id = crate::runtime::identity::McpServerId::new("github");
    let definition = ToolDefinition {
        output_schema: None,
        id: ToolId::new("tool-get-issue"),
        name: "get_issue".to_owned(),
        description: "issue".to_owned(),
        input_schema: serde_json::json!({"type": "object"}).into(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Mcp {
            server_id: server_id.clone(),
            source: None,
            annotations: None,
            plugin: None,
        },
    };
    let mcp = ResolvedSubagentTool::Source {
        source_id: rustx_declarations::capabilities::source::ToolSourceId::Mcp(server_id.clone()),
        tool_id: definition.id.clone(),
        name: definition.name.clone(),
        identity: crate::tools::mcp::identity::definition_identity(&definition)
            .expect("an MCP definition has an MCP identity"),
        definition,
    };
    let mut child_spec = spec(
        dir.path(),
        vec![builtin("read"), mcp],
        Vec::new(),
        Vec::new(),
    );
    child_spec.resolved.materialization.sources.insert(
        rustx_declarations::capabilities::source::ToolSourceId::Mcp(server_id),
        crate::tools::mcp::McpServerBinding {
            credentials: crate::credentials::SourceCredentials::default(),
            transport: crate::tools::mcp::McpTransportConfig::Stdio {
                program: "rustx-no-such-mcp-server".to_owned(),
                args: Vec::new(),
                cwd: None,
                environment: std::collections::BTreeMap::new(),
            },
            policy: ToolInvocationPolicy::default(),
            permissions: None,
            selection: None,
            resources: true,
            paused: false,
            tool_permissions: std::collections::BTreeMap::new(),
            plugin: None,
        },
    );
    let error = LocalConversationCore::compose_subagent_child(
        &child_spec,
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect_err("a required MCP source that cannot be connected fails composition");
    assert!(
        format!("{error:?}").contains("Mcp"),
        "the failure is an explicit MCP preparation failure: {error:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_frozen_mcp_binding_is_never_rediscovered() {
    let dir = lab();
    let server_id = crate::runtime::identity::McpServerId::new("github");
    let definition = ToolDefinition {
        output_schema: None,
        id: ToolId::new("tool-get-issue"),
        name: "get_issue".to_owned(),
        description: "issue".to_owned(),
        input_schema: serde_json::json!({"type": "object"}).into(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Mcp {
            server_id: server_id.clone(),
            source: None,
            annotations: None,
            plugin: None,
        },
    };
    let mcp = ResolvedSubagentTool::Source {
        source_id: rustx_declarations::capabilities::source::ToolSourceId::Mcp(server_id),
        tool_id: definition.id.clone(),
        name: definition.name.clone(),
        identity: crate::tools::mcp::identity::definition_identity(&definition)
            .expect("an MCP definition has an MCP identity"),
        definition,
    };
    let error = LocalConversationCore::compose_subagent_child(
        &spec(
            dir.path(),
            vec![builtin("read"), mcp],
            Vec::new(),
            Vec::new(),
        ),
        &dependencies(),
        &ChildPreparation::detached(),
    )
    .await
    .expect_err("a selection with no frozen binding cannot be materialized");
    assert!(
        format!("{error:?}").contains("was not given a binding"),
        "the child refuses rather than looking a server up for itself: {error:?}"
    );
}

#[test]
fn configured_baseline_keys_survive_child_reconstruction() {
    let entries = vec![
        ("HOME".to_owned(), "/home/ada".to_owned()),
        ("LANG".to_owned(), "C.UTF-8".to_owned()),
        ("LC_ALL".to_owned(), "C.UTF-8".to_owned()),
        ("PATH".to_owned(), "/usr/local/bin:/usr/bin".to_owned()),
        ("TOKEN".to_owned(), "kept".to_owned()),
    ];
    let environment =
        super::configured_child_environment(entries.clone()).expect("configured baseline");
    assert_eq!(environment.authorized_entries(), entries.as_slice());
    assert!(crate::tools::environment::ToolEnvironment::from_authorized(entries).is_err());
}

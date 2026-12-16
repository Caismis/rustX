//! Native schema, preflight and dispatch contracts.

use super::super::{common, support};
use rustx::agent::{AgentCancellation, AgentExecution, AgentExecutionRequest};
use rustx::events::types::{AttemptOutcome, RuntimeEvent};
use rustx::message::types::{MessageBlock, UserContentBlock, UserMessageBlock, UserSource};
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::runtime::identity::ToolCallId;
use rustx::runtime::identity::{AgentId, AttemptId, ConversationId, MessageId};
use rustx::runtime::types::CancellationReason;
use rustx::tools::executor::PreflightOutcome;
use rustx::tools::types::{
    ToolCall, ToolExecutionPolicy, ToolExecutionStatus, ToolInvocationMode, ToolInvocationPolicy,
};
use std::sync::Arc;

/// The fixture includes the Todo extension alongside builtins and Job controls.
const NATIVE_TOOL_NAMES: [&str; 13] = [
    "read",
    "write",
    "edit",
    "find",
    "grep",
    "bash",
    "job_list",
    "job_output",
    "job_kill",
    "ls",
    "present",
    "ask_user_question",
    "todo_write",
];

#[test]
fn product_native_defaults_are_foreground() {
    use ToolExecutionPolicy::ForegroundOnly;
    let fixture = common::native_fixture();
    for (name, execution) in [
        ("read", ForegroundOnly),
        ("write", ForegroundOnly),
        ("edit", ForegroundOnly),
        ("find", ForegroundOnly),
        ("ls", ForegroundOnly),
        ("grep", ForegroundOnly),
        ("bash", ForegroundOnly),
    ] {
        let actual = definition(&fixture, name);
        assert_eq!(actual.execution_policy, execution, "{name}");
    }
}

fn definition(fixture: &common::NativeFixture, name: &str) -> rustx::tools::types::ToolDefinition {
    fixture
        .registry
        .definitions()
        .into_iter()
        .find(|definition| definition.name == name)
        .unwrap_or_else(|| panic!("{name} is registered"))
}

fn required(schema: &serde_json::Value) -> Vec<String> {
    let mut names: Vec<String> = schema["required"]
        .as_array()
        .expect("required")
        .iter()
        .map(|value| value.as_str().expect("required string").to_owned())
        .collect();
    names.sort();
    names
}

fn properties(schema: &serde_json::Value) -> Vec<String> {
    let mut names: Vec<String> = schema["properties"]
        .as_object()
        .expect("properties")
        .keys()
        .cloned()
        .collect();
    names.sort();
    names
}

fn preflight(
    fixture: &common::NativeFixture,
    name: &str,
    arguments: serde_json::Value,
) -> PreflightOutcome {
    let definition = definition(fixture, name);
    fixture
        .registry
        .preflight(&ToolCall {
            id: ToolCallId::new("call-preflight"),
            tool_id: definition.id,
            name: name.to_owned(),
            arguments,
            arguments_error: None,
        })
        .expect("identity resolves")
}

#[test]
fn all_native_schemas_are_canonical_and_have_no_file_path_contract() {
    let fixture = common::native_fixture();
    assert!(
        fixture
            .registry
            .definitions()
            .iter()
            .all(|tool| tool.name != "execution"),
        "the obsolete unified model-facing control must not be registered"
    );
    for name in NATIVE_TOOL_NAMES {
        let schema = definition(&fixture, name).input_schema;
        rustx::tools::schema::validate_canonical_schema(&schema)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(schema["type"], "object");
        if schema["additionalProperties"] != false {
            let branches = schema["oneOf"].as_array().expect("closed object branches");
            assert!(!branches.is_empty(), "{name}: an empty union");
            for branch in branches {
                assert_eq!(branch["type"], "object", "{name}: union branch");
                assert_eq!(
                    branch["additionalProperties"], false,
                    "{name}: unknown fields"
                );
            }
        }
        assert!(!schema.to_string().contains("$ref"));
        assert!(!schema.to_string().contains("file_path"));
    }
}

#[test]
fn read_write_edit_schemas_are_path_oriented_and_read_accepts_zero_offset() {
    let fixture = common::native_fixture();
    let read = definition(&fixture, "read").input_schema;
    assert_eq!(required(&read), ["path"]);
    assert_eq!(properties(&read), ["limit", "offset", "path"]);
    assert_eq!(read["properties"]["offset"]["minimum"], 0);
    assert_eq!(read["properties"]["limit"]["minimum"], 1);
    assert!(read["properties"]["limit"]["maximum"].is_null());

    for name in ["write", "edit"] {
        let schema = definition(&fixture, name).input_schema;
        assert!(required(&schema).contains(&"path".to_owned()));
        assert!(properties(&schema).contains(&"path".to_owned()));
        assert!(!properties(&schema).contains(&"file_path".to_owned()));
    }
    let edit = definition(&fixture, "edit").input_schema;
    assert_eq!(edit["properties"]["edits"]["minItems"], 1);
    assert_eq!(
        edit["properties"]["edits"]["items"]["properties"]["oldText"]["minLength"],
        1
    );
}

#[test]
fn grep_and_find_expose_unbounded_model_configurable_limits() {
    let fixture = common::native_fixture();
    let grep = definition(&fixture, "grep").input_schema;
    assert_eq!(grep["properties"]["limit"]["minimum"], 1);
    assert!(grep["properties"]["limit"]["maximum"].is_null());
    let find = definition(&fixture, "find").input_schema;
    assert_eq!(properties(&find), ["limit", "path", "pattern"]);
    assert_eq!(
        properties(&grep),
        [
            "context",
            "glob",
            "ignoreCase",
            "limit",
            "literal",
            "path",
            "pattern"
        ]
    );
    assert_eq!(find["properties"]["limit"]["minimum"], 1);
    assert!(find["properties"]["limit"]["maximum"].is_null());
}

#[test]
fn old_file_path_and_invalid_business_arguments_are_rejected() {
    let fixture = common::native_fixture();
    for name in ["read", "write", "edit"] {
        let result = preflight(
            &fixture,
            name,
            serde_json::json!({"file_path": "/tmp/file.txt", "content": "x", "edits": []}),
        );
        assert!(
            matches!(result, PreflightOutcome::Rejected { .. }),
            "{name}"
        );
    }
    for (name, arguments) in [
        ("read", serde_json::json!({})),
        ("read", serde_json::json!({"path": "a", "artifact_id": "b"})),
        ("read", serde_json::json!({"path": "/tmp/file", "limit": 0})),
        ("write", serde_json::json!({"path": "/tmp/file"})),
        ("edit", serde_json::json!({"path": "/tmp/file", "edits": 7})),
        ("grep", serde_json::json!({"pattern": "x", "limit": 0})),
        ("find", serde_json::json!({"pattern": "*", "limit": 0})),
    ] {
        assert!(matches!(
            preflight(&fixture, name, arguments),
            PreflightOutcome::Rejected { .. }
        ));
    }
    assert!(matches!(
        preflight(
            &fixture,
            "read",
            serde_json::json!({"path": "relative.txt", "offset": 0})
        ),
        PreflightOutcome::Ready(_)
    ));
}

#[test]
fn edit_preflight_requires_an_array_and_preserves_the_business_input() {
    let fixture = common::native_fixture();
    let edits = serde_json::json!([{"oldText": "a", "newText": "b"}]);
    let canonical = serde_json::json!({"path": "file.txt", "edits": edits});
    let PreflightOutcome::Ready(prepared) = preflight(&fixture, "edit", canonical.clone()) else {
        panic!("canonical Edit was rejected");
    };
    assert_eq!(prepared.invocation.arguments, canonical);
    for variant in [
        serde_json::json!({"path": "file.txt", "edits": edits.to_string()}),
        serde_json::json!({"path": "file.txt", "edits": edits[0]}),
        serde_json::json!({"path": "file.txt", "oldText": "a", "newText": "b"}),
    ] {
        assert!(matches!(
            preflight(&fixture, "edit", variant),
            PreflightOutcome::Rejected { .. }
        ));
    }
}

#[test]
fn edit_normalization_cannot_consume_reserved_or_unrelated_fields() {
    let fixture = common::native_fixture();
    let reserved = preflight(
        &fixture,
        "edit",
        serde_json::json!({
            "path": "file.txt",
            "oldText": "a",
            "newText": "b",
            "__rustx_forged": "value"
        }),
    );
    assert!(matches!(reserved, PreflightOutcome::Rejected { .. }));
    let unrelated = preflight(
        &fixture,
        "edit",
        serde_json::json!({"path": "file.txt", "edits": 42}),
    );
    assert!(matches!(unrelated, PreflightOutcome::Rejected { .. }));
}

#[test]
fn optional_native_properties_are_absent_not_nullable_and_registry_metadata_stays_private() {
    let fixture = common::native_fixture();
    for name in ["read", "grep", "find"] {
        let schema = definition(&fixture, name).input_schema;
        for property in schema["properties"]
            .as_object()
            .expect("properties")
            .values()
        {
            assert_ne!(property["type"], serde_json::json!(["null"]));
        }
        assert!(!schema.to_string().contains("__rustx_execution"));
    }
    for definition in fixture.registry.model_definitions() {
        assert!(
            !definition
                .input_schema
                .to_string()
                .contains("__rustx_execution"),
            "the retired reserved selector is gone: {}",
            definition.name
        );
    }
}

#[test]
fn native_tools_preserve_legal_execution_policies_and_fixed_job_control_policy() {
    use rustx::runtime::identity::{ConversationId, ToolId};
    use rustx::tools::executor::ToolRegistry;
    use rustx::tools::native::{NativeToolPolicies, NativeToolResources, register_native_tools};
    use rustx::tools::runtime::{ConversationRuntimeConfig, ConversationToolRuntime};

    for execution in [
        ToolExecutionPolicy::ForegroundOnly,
        ToolExecutionPolicy::BackgroundOnly,
    ] {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let runtime = ConversationToolRuntime::from_config(
            ConversationId::new("conv_ca331247-ceb5-78df-8a3c-76f58694841f"),
            ConversationRuntimeConfig::new(&workspace, dir.path().join("artifacts")),
        )
        .expect("runtime");
        let mut registry = ToolRegistry::new();
        register_native_tools(
            &mut registry,
            NativeToolResources {
                subagent_catalog: rustx::runtime::subagent::AgentCatalog::empty(),
                background: runtime.background().clone(),
                subagents: None,
            },
            NativeToolPolicies::uniform(ToolInvocationPolicy::new(execution)),
        )
        .expect("ordinary native policy registration");

        let read = registry
            .definitions()
            .into_iter()
            .find(|definition| definition.name == "read")
            .expect("read definition");
        assert_eq!(read.execution_policy, execution);
        let arguments = serde_json::json!({"path": "a.txt"});
        let outcome = registry
            .preflight(&ToolCall {
                id: ToolCallId::new("policy-call"),
                tool_id: ToolId::new("tool-read"),
                name: "read".to_owned(),
                arguments,
                arguments_error: None,
            })
            .expect("policy preflight");
        let PreflightOutcome::Ready(prepared) = outcome else {
            panic!("read must preflight under {execution:?}");
        };
        assert_eq!(
            prepared.invocation.mode,
            if execution == ToolExecutionPolicy::BackgroundOnly {
                ToolInvocationMode::Background
            } else {
                ToolInvocationMode::Foreground
            }
        );

        let execution = registry
            .definitions()
            .into_iter()
            .find(|definition| definition.name == "job_output")
            .expect("Job output definition");
        assert_eq!(
            execution.execution_policy,
            ToolExecutionPolicy::ForegroundOnly
        );
    }
}

#[test]
fn independent_native_execution_policies_coexist_in_one_registry() {
    use rustx::tools::executor::ToolRegistry;
    use rustx::tools::native::{NativeToolPolicies, NativeToolResources, register_native_tools};
    use rustx::tools::runtime::{ConversationRuntimeConfig, ConversationToolRuntime};

    let dir = tempfile::tempdir().expect("temporary policy runtime");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let runtime = ConversationToolRuntime::from_config(
        ConversationId::new("conv_d68f6793-d4de-77b9-81e9-e7cfa7338090"),
        ConversationRuntimeConfig::new(&workspace, dir.path().join("artifacts")),
    )
    .expect("runtime");
    let policies = NativeToolPolicies {
        read: ToolInvocationPolicy::new(ToolExecutionPolicy::ForegroundOnly),
        write: ToolInvocationPolicy::new(ToolExecutionPolicy::BackgroundOnly),
        edit: ToolInvocationPolicy::new(ToolExecutionPolicy::ForegroundOnly),
        find: ToolInvocationPolicy::new(ToolExecutionPolicy::ForegroundOnly),
        ls: ToolInvocationPolicy::new(ToolExecutionPolicy::ForegroundOnly),
        grep: ToolInvocationPolicy::new(ToolExecutionPolicy::BackgroundOnly),
        bash: ToolInvocationPolicy::new(ToolExecutionPolicy::ForegroundOnly),
    };
    let mut registry = ToolRegistry::new();
    register_native_tools(
        &mut registry,
        NativeToolResources {
            subagent_catalog: rustx::runtime::subagent::AgentCatalog::empty(),
            background: runtime.background().clone(),
            subagents: None,
        },
        policies,
    )
    .expect("independent native policy registration");
    let definitions = registry.definitions();
    let policy = |name: &str| {
        definitions
            .iter()
            .find(|definition| definition.name == name)
            .expect("native definition")
    };
    assert_eq!(
        policy("read").execution_policy,
        ToolExecutionPolicy::ForegroundOnly
    );
    assert_eq!(
        policy("write").execution_policy,
        ToolExecutionPolicy::BackgroundOnly
    );
    assert_eq!(
        policy("edit").execution_policy,
        ToolExecutionPolicy::ForegroundOnly
    );
    assert_eq!(
        policy("grep").execution_policy,
        ToolExecutionPolicy::BackgroundOnly
    );
}

fn native_tool_turn(call: &support::fake::ScriptedCall) -> Vec<Vec<support::fake::FakeStep>> {
    let mut first = vec![support::fake::FakeStep::Emit(ModelEvent::Started)];
    first.extend(
        support::fake::tool_call_events(0, call)
            .into_iter()
            .map(support::fake::FakeStep::Emit),
    );
    first.push(support::fake::FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    vec![
        first,
        vec![
            support::fake::FakeStep::Emit(ModelEvent::Started),
            support::fake::FakeStep::Emit(ModelEvent::TextDelta {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                text: "done".to_owned(),
            }),
            support::fake::FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ],
    ]
}

fn native_request(
    model: &Arc<support::fake::FakeModel>,
    conversation_id: &ConversationId,
) -> AgentExecutionRequest {
    AgentExecutionRequest {
        agent_id: AgentId::new("agent-native-contract"),
        conversation_id: conversation_id.clone(),
        attempt_id: AttemptId::new("attempt-native-contract"),
        conversation: rustx::conversation::ConversationState::from_messages(vec![
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new("message-native-contract"),
                content: vec![UserContentBlock::Text(rustx::message::content::TextBlock {
                    text: "inspect".to_owned(),
                })],
                source: UserSource::Human,
                kind: rustx::message::types::InboundKind::Message,
                timestamp: None,
            }),
        ])
        .expect("bootstrap conversation"),
        initial_turn_trigger: rustx::agent::InitialTurnTrigger::Continuation,
        model: support::attempt_model(model.clone(), "native-contract-model"),
    }
}

fn native_context_runtime(model: &Arc<support::fake::FakeModel>) -> rustx::context::ContextRuntime {
    rustx::context::ContextRuntime::for_attempt(
        Arc::new(rustx::context::DefaultTokenEstimator),
        Some(rustx::context::AgentStatusEngine::default()),
        &support::attempt_model(model.clone(), "native-contract-model"),
        rustx::model::ModelTimeoutPolicy::default(),
        support::default_monotonic_clock(),
    )
    .expect("context runtime")
}

/// Real generated dispatchers and representative already-prepared MCP
/// identities enter the same available catalog as the native tools.
fn selection_registry(fixture: &common::NativeFixture) -> rustx::tools::executor::ToolRegistry {
    use rustx::runtime::subagent::{AgentCatalog, NamedAgentDefinition, SubagentName};
    use rustx::runtime::workflow::{WorkflowCatalog, WorkflowId, WorkflowProgram, WorkflowRuntime};
    let plane =
        support::domain_controls::subagent_plane_for(fixture.runtime.conversation_id().as_str());
    let catalog = AgentCatalog::new([NamedAgentDefinition::new(
        SubagentName::parse("worker").unwrap(),
        rustx::runtime::agent_profile::AgentProfile {
            description: "Worker".into(),
            instructions: "Do the task".into(),
            model: None,
            execution_deadline: None,
            tools: rustx::capabilities::selection::ToolSelectionDocument::default(),
            skills: rustx::runtime::agent_profile::AgentSkillSelection::default(),
            inherit_project_instructions: false,
            permissions: None,
            extensions: rustx::extensions::NativeAgentExtensions::none(),
            workflows: std::collections::BTreeSet::default(),
        },
        "worker.md".into(),
    )
    .unwrap()])
    .unwrap();
    let mut registry = rustx::tools::executor::ToolRegistry::new();
    rustx::tools::native::register_native_tools(
        &mut registry,
        rustx::tools::NativeToolResources {
            background: fixture.runtime.background().clone(),
            subagents: Some(plane.registry.clone()),
            subagent_catalog: catalog,
        },
        rustx::tools::NativeToolPolicies::default(),
    )
    .unwrap();
    let id = WorkflowId::parse("review_task").unwrap();
    let program = WorkflowProgram::compile(id.clone(), serde_json::from_value(serde_json::json!({
        "description":"Return admitted input", "timeout_seconds":1,
        "block":{"input":{"type":"object","additionalProperties":false},
        "nodes": {"workflow_start":{"type":"start"},"done":{"type":"return","outputs":[]}},"edges": [{"from":"workflow_start","to":"done"}],}
    })).unwrap()).unwrap();
    let mut workflows = WorkflowCatalog::new([program]).unwrap();
    workflows.admit(
        &rustx::capabilities::AvailableToolCatalog::default(),
        &rustx::capabilities::CapabilityAvailability::new(),
        &rustx::skills::SkillSnapshot::new(Vec::new()),
        &rustx::runtime::subagent::AgentCatalog::empty(),
        &std::collections::BTreeMap::new(),
    );
    let runtime = WorkflowRuntime::new(
        plane.registry.clone(),
        fixture.runtime.durable_store(),
        fixture.runtime.workflows().clone(),
    );
    rustx::tools::native::register_workflow_tools(&mut registry, &runtime, &workflows).unwrap();
    // Transport preparation is separately covered by CFG-02. Here both
    // origins are already available; selection cannot activate either.
    for (name, origin) in [
        (
            "external",
            rustx::tools::types::ToolOrigin::Mcp {
                server_id: rustx::runtime::identity::McpServerId::new("mcp-test"),
                source: None,
                plugin: None,
            },
        ),
        (
            "python_echo",
            rustx::tools::types::ToolOrigin::ManagedPython {
                package: "echo".into(),
            },
        ),
    ] {
        let mut definition = definition(fixture, "read");
        definition.id = rustx::runtime::identity::ToolId::new(format!("tool-{name}"));
        definition.name = name.into();
        definition.origin = origin;
        registry
            .register(
                definition,
                fixture
                    .registry
                    .executor(&rustx::runtime::identity::ToolId::new("tool-read")),
            )
            .unwrap();
    }
    registry
}

async fn selected_capabilities(
    fixture: &common::NativeFixture,
    policy: rustx::capabilities::AgentActivation,
) -> Result<
    rustx::capabilities::CapabilityCoordinator,
    rustx::capabilities::CapabilityPreparationError,
> {
    let registry = selection_registry(fixture);
    let coordinator = rustx::capabilities::CapabilityCoordinator::new(
        rustx::capabilities::CapabilityCoordinatorConfig {
            source_demand: rustx::capabilities::source::ToolSourceDemand::default(),
            conversation_id: fixture.runtime.conversation_id().clone(),
            workspace: fixture.runtime.workspace().clone(),
            base_tool_registry: Arc::new(registry),
            extension_tools: fixture.runtime.extension_tool_plane(),
            agent_activation: policy,
            skill_discovery: rustx::skills::SkillDiscoveryConfig::workspace_root(
                fixture.runtime.workspace().root().join(".agents/skills"),
            ),
            mcp_servers: std::collections::BTreeMap::new(),
            base_environment: fixture.runtime.environment().clone(),
            environment_store_root: fixture.dir().path().join("environments"),
        },
    )
    .unwrap();
    assert!(
        coordinator.current_snapshot().tool_registry().is_empty(),
        "bootstrap has no unselected authority"
    );
    let candidate = coordinator.prepare_candidate().await?;
    coordinator.commit(candidate).unwrap();
    Ok(coordinator)
}

#[tokio::test]
async fn exact_selection_reaches_provider_requests_and_domain_skill_projection() {
    use rustx::capabilities::AgentActivation as Selection;
    // Agent selection owns the exact tool set supplied to every model.
    use rustx::capabilities::selection::{CodeMode, SourceExposure};
    for (mode, selected, expected) in [
        (CodeMode::Direct, vec![], vec![]),
        (CodeMode::Hybrid, vec![], vec!["codemode"]),
        (CodeMode::Hybrid, vec!["read"], vec!["read", "codemode"]),
        (CodeMode::CodeOnly, vec!["read", "bash"], vec!["codemode"]),
        (CodeMode::Direct, vec!["read", "grep"], vec!["read", "grep"]),
        (
            CodeMode::Hybrid,
            vec!["read", "bash"],
            vec!["read", "bash", "codemode"],
        ),
        (
            CodeMode::Direct,
            vec!["read", "bash"],
            vec!["read", "bash", "job_list", "job_output", "job_kill"],
        ),
    ] {
        let direct_reader = mode != CodeMode::CodeOnly
            && (selected.contains(&"read") || selected.contains(&"bash"));
        let advertises_skills = direct_reader || mode != CodeMode::Direct;
        let mut selection = Selection::default();
        selection.profile.tools.mode = mode;
        selection.profile.tools.native = selected
            .into_iter()
            .map(|name| (name.into(), SourceExposure::Direct))
            .collect();
        selection.profile.skills = Some(rustx::runtime::agent_profile::AgentSkillSelection::All);
        let fixture = common::native_fixture_without_extensions();
        let skill_root = fixture
            .runtime
            .workspace()
            .root()
            .join(".agents/skills/lazy");
        std::fs::create_dir_all(&skill_root).unwrap();
        std::fs::write(
            skill_root.join("SKILL.md"),
            "---\nname: lazy\ndescription: Lazy instructions\n---\nSECRET_SKILL_BODY\n",
        )
        .unwrap();
        let coordinator = selected_capabilities(&fixture, selection.clone())
            .await
            .unwrap();
        let snapshot = coordinator.current_snapshot();
        assert_eq!(snapshot.skills().packages().len(), 1);
        let mut script = snapshot.script_registry().names();
        script.sort_unstable();
        let mut expected_script: Vec<_> = if mode == CodeMode::Direct {
            Vec::new()
        } else {
            selection
                .profile
                .tools
                .native
                .keys()
                .map(String::as_str)
                .collect()
        };
        if expected_script.contains(&"bash") {
            expected_script.extend(["job_kill", "job_list", "job_output"]);
            expected_script.sort_unstable();
        }
        assert_eq!(script, expected_script, "{selection:?}");
        assert!(
            !snapshot
                .available_tools()
                .definitions()
                .iter()
                .any(|tool| tool.name == "subagent")
        );
        // Workflow dispatch is never an ordinary Tool, even before admission.
        assert!(
            !snapshot
                .available_tools()
                .definitions()
                .iter()
                .any(|tool| tool.name == "review_task")
        );
        let resources = rustx::runtime::RuntimeResourceSnapshot::new(
            rustx::runtime::identity::RuntimeResourceRevision::new(1),
            vec![],
            None,
            rustx::context::ContextAssembly::new(),
            snapshot.clone(),
        );
        // A child can independently admit Read and its frozen lazy Skills,
        // even when the main registry admitted none.
        let frozen_read = snapshot
            .available_tools()
            .definitions()
            .into_iter()
            .find(|tool| tool.name == "read")
            .unwrap();
        let mut child = rustx::tools::executor::ToolRegistry::new();
        rustx::tools::native::register_subagent_child_tools(&mut child, &[frozen_read]).unwrap();
        assert_eq!(child.names(), ["read"]);
        assert_ne!(snapshot.model_skill_entries(), []);
        assert!(matches!(
            child.preflight(&ToolCall {
                id: ToolCallId::new("no-widen"),
                tool_id: rustx::runtime::identity::ToolId::new("tool-grep"),
                name: "grep".into(),
                arguments: serde_json::json!({}),
                arguments_error: None,
            }),
            Ok(rustx::tools::PreflightOutcome::Undeclared { .. })
        ));
        let model = support::fake::fake_model(vec![vec![
            support::fake::FakeStep::Emit(ModelEvent::Started),
            support::fake::FakeStep::Emit(ModelEvent::TextDelta {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                text: "done".into(),
            }),
            support::fake::FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ]]);
        let mut request = native_request(&model, fixture.runtime.conversation_id());
        let declaration = support::model::FixtureModel::text(
            "fixture/native-contract-model",
            rustx::model::ModelProtocol::OpenAiChatCompletions,
        );
        request.model = support::model::fixture_session_model(
            &[declaration],
            "fixture/native-contract-model",
            &support::model::ScriptedAdapterFactory::new(model.clone()),
        )
        .snapshot()
        .unwrap();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let result = AgentExecution::new(
            request,
            coordinator.acquire_attempt_lease(),
            &cancellation,
            support::default_execution_policy(),
            native_context_runtime(&model).with_runtime_resources(&resources),
            &fixture.runtime,
            rustx::agent::AttemptLifecycle::inert(),
        )
        .unwrap()
        .run()
        .await;
        let audit = common::durable_agent_result(result, fixture.store.as_ref());
        support::audit::assert_single_terminal(&audit.event_history);
        assert_eq!(
            snapshot
                .tool_registry()
                .model_definitions()
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            expected,
            "registry admission remains independent of model capability"
        );
        assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));
        let requests = model.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].tools,
            snapshot.tool_registry().model_definitions()
        );
        assert_eq!(
            requests[0]
                .tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            expected,
            "{selection:?}"
        );

        assert_eq!(
            requests[0]
                .effective_system_prompt
                .contains("api() in codemode to find an available file reader"),
            mode != CodeMode::Direct && !direct_reader
        );
        assert_eq!(
            requests[0]
                .effective_system_prompt
                .contains("<available_skills>"),
            advertises_skills
        );
        assert_eq!(
            requests[0]
                .effective_system_prompt
                .contains("lazy/SKILL.md"),
            advertises_skills
        );
        assert!(
            !requests[0]
                .effective_system_prompt
                .contains("SECRET_SKILL_BODY")
        );
    }
}

#[tokio::test]
async fn invalid_exact_selection_rejects_capability_preparation_without_fallback() {
    use rustx::capabilities::AgentActivation as Selection;
    assert!(
        toml::from_str::<rustx::capabilities::selection::ToolSelectionDocument>(
            "[builtin]\nread = 'direct'\nread = 'direct'"
        )
        .is_err()
    );
    for names in [
        vec!["read", "job_list"],
        vec!["unknown"],
        vec!["unadmitted_workflow"],
        vec![""],
    ] {
        let mut selection = Selection::default();
        selection.profile.tools.native = names
            .into_iter()
            .map(|name| {
                (
                    name.into(),
                    rustx::capabilities::selection::SourceExposure::Direct,
                )
            })
            .collect();
        let fixture = common::native_fixture();
        assert!(matches!(
            selected_capabilities(&fixture, selection).await,
            Err(rustx::capabilities::CapabilityPreparationError::ToolActivation(_))
        ));
    }
}

#[tokio::test]
async fn filtered_calls_cannot_recover_available_native_or_generated_dispatchers() {
    for (name, id) in [
        ("read", "tool-read"),
        ("subagent", "tool-subagent"),
        ("review_task", "tool-workflow-review_task"),
        ("external", "tool-external"),
        ("python_echo", "tool-python_echo"),
        ("workflow_output", "runtime-workflow-output"),
    ] {
        let fixture = common::native_fixture_without_extensions();
        let coordinator = selected_capabilities(
            &fixture,
            rustx::capabilities::AgentActivation {
                profile: {
                    let mut profile = rustx::local_runtime::config::AgentProfileDocument::default();
                    profile.tools.mode = rustx::capabilities::selection::CodeMode::Direct;
                    profile
                },
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let model = support::fake::fake_model(native_tool_turn(&support::fake::ScriptedCall {
            id: "filtered",
            tool_id: id,
            name,
            arguments: serde_json::json!({}),
        }));
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let result = AgentExecution::new(
            native_request(&model, fixture.runtime.conversation_id()),
            coordinator.acquire_attempt_lease(),
            &cancellation,
            support::default_execution_policy(),
            native_context_runtime(&model),
            &fixture.runtime,
            rustx::agent::AttemptLifecycle::inert().with_pre_tool_policy(Arc::new(
                crate::agent::lifecycle::ConfiguredApprovalPolicy::new(
                    rustx::runtime::ApprovalMode::FullAccess,
                ),
            )),
        )
        .unwrap()
        .run()
        .await;
        let audit = common::durable_agent_result(result, fixture.store.as_ref());
        assert_eq!(
            audit.outcome,
            AttemptOutcome::Completed {
                finish_reason: ModelFinishReason::Stop,
            }
        );
        assert_eq!(
            model.requests().len(),
            2,
            "the failed result is passed back for another model turn"
        );
        for request in model.requests() {
            assert_eq!(
                request.tools,
                [] as [crate::tools::types::ModelToolDefinition; 0],
                "{name} stays unavailable to the model"
            );
            assert!(
                !request
                    .effective_system_prompt
                    .contains("[runtime generation feedback]"),
                "{name}: an attributable call is settled in band, not regenerated"
            );
        }
        let results = audit
            .messages()
            .iter()
            .filter_map(|message| match message {
                MessageBlock::Tool(tool) => Some(tool),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 1, "{name}");
        let ToolExecutionStatus::Failed { error } = &results[0].result.status else {
            panic!("{name}: the undeclared call must settle failed");
        };
        assert!(error.contains("is not declared"), "{name}: {error}");
        assert!(
            !audit
                .event_history
                .iter()
                .any(|event| matches!(event, RuntimeEvent::ToolExecutionStarted { .. }))
        );
        assert!(matches!(
            audit.event_history.last(),
            Some(RuntimeEvent::AttemptCompleted { .. })
        ));
    }
}

#[tokio::test]
async fn main_no_direct_tools_coexists_with_independent_workflow_terminal_authority() {
    use rustx::runtime::workflow::{
        WorkflowOutputLatch, WorkflowOutputSubmission, WorkflowOutputTerminal,
    };
    let fixture = common::native_fixture_without_extensions();
    let main = selected_capabilities(
        &fixture,
        rustx::capabilities::AgentActivation {
            profile: {
                let mut profile = rustx::local_runtime::config::AgentProfileDocument::default();
                profile.tools.mode = rustx::capabilities::selection::CodeMode::Direct;
                profile
            },
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let main_snapshot = main.current_snapshot();
    assert!(main_snapshot.tool_registry().is_empty());
    let admitted_read = main_snapshot
        .available_tools()
        .definitions()
        .into_iter()
        .find(|tool| tool.name == "read")
        .unwrap();
    let mut child = rustx::tools::executor::ToolRegistry::new();
    rustx::tools::native::register_subagent_child_tools(&mut child, &[admitted_read]).unwrap();
    let child_capability = common::capability_lease(child, &fixture.runtime).await;
    let model = support::fake::fake_model(native_tool_turn(&support::fake::ScriptedCall {
        id: "terminal",
        tool_id: "runtime-workflow-output",
        name: "workflow_output",
        arguments: serde_json::json!({"passed":true}),
    }));
    let latch = Arc::new(WorkflowOutputLatch::new(serde_json::json!({
        "type":"object","properties":{"passed":{"type":"boolean"}},"required":["passed"],"additionalProperties":false
    })).unwrap());
    let mut policy = support::default_execution_policy();
    policy.workflow_output = Some(latch.clone());
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        native_request(&model, fixture.runtime.conversation_id()),
        child_capability.into_lease(),
        &cancellation,
        policy,
        native_context_runtime(&model),
        &fixture.runtime,
        rustx::agent::AttemptLifecycle::inert(),
    )
    .unwrap()
    .run()
    .await;
    let audit = common::durable_agent_result(result, fixture.store.as_ref());
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));
    assert_eq!(model.requests().len(), 1);
    assert_eq!(
        model.requests()[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["read", "codemode", "workflow_output"]
    );
    assert_eq!(
        latch.committed_value(),
        Some(serde_json::json!({"passed":true}))
    );
    assert_eq!(
        latch.submit(serde_json::json!({"passed":false})),
        WorkflowOutputSubmission::Stale
    );
    assert!(!latch.cancel(CancellationReason::UserRequested));
    assert!(!audit.event_history.iter().any(|event| matches!(
        event,
        RuntimeEvent::ToolExecutionStarted { .. } | RuntimeEvent::ToolExecutionCompleted { .. }
    )));
    assert_eq!(
        audit
            .event_history
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::AttemptCompleted { .. }))
            .count(),
        1
    );
    assert!(matches!(
        audit.event_history.last(),
        Some(RuntimeEvent::AttemptCompleted { .. })
    ));
    assert!(main.current_snapshot().tool_registry().is_empty());
}

#[tokio::test]
async fn native_admission_pins_policy_axes_and_exposure_across_candidate_changes() {
    let fixture = common::native_fixture_without_extensions();
    let coordinator = selected_capabilities(
        &fixture,
        rustx::capabilities::AgentActivation {
            profile: {
                let mut profile = rustx::local_runtime::config::AgentProfileDocument::default();
                profile.tools.native = [(
                    "bash".into(),
                    rustx::capabilities::selection::SourceExposure::Direct,
                )]
                .into();
                profile
            },
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let lease = coordinator.acquire_attempt_lease();
    let frozen = lease.snapshot().clone();
    let call = ToolCall {
        id: ToolCallId::new("frozen"),
        tool_id: rustx::runtime::identity::ToolId::new("tool-bash"),
        name: "bash".into(),
        arguments: serde_json::json!({"command":"true"}),
        arguments_error: None,
    };
    let PreflightOutcome::Ready(before) = frozen.tool_registry().preflight(&call).unwrap() else {
        panic!("ready");
    };
    let mut replacement = rustx::tools::executor::ToolRegistry::new();
    let policies = rustx::tools::NativeToolPolicies {
        bash: ToolInvocationPolicy::new(ToolExecutionPolicy::BackgroundOnly),
        ..Default::default()
    };
    rustx::tools::native::register_native_tools(
        &mut replacement,
        rustx::tools::NativeToolResources {
            background: fixture.runtime.background().clone(),
            subagents: None,
            subagent_catalog: rustx::runtime::subagent::AgentCatalog::empty(),
        },
        policies,
    )
    .unwrap();
    let inputs = rustx::capabilities::CapabilityResourceInputs {
        source_demand: rustx::capabilities::source::ToolSourceDemand::default(),
        base_tool_registry: Arc::new(replacement),
        agent_activation: rustx::capabilities::AgentActivation {
            profile: {
                let mut p = rustx::local_runtime::config::AgentProfileDocument::default();
                p.tools.native = [(
                    "write".into(),
                    rustx::capabilities::selection::SourceExposure::Direct,
                )]
                .into();
                p
            },
            ..Default::default()
        },
        skill_discovery: rustx::skills::SkillDiscoveryConfig::default(),
        mcp_servers: std::collections::BTreeMap::new(),
        base_environment: fixture.runtime.environment().clone(),
    };
    let candidate = coordinator
        .prepare_candidate_with_inputs(inputs.clone())
        .await
        .unwrap();
    assert_eq!(
        coordinator.commit(candidate).unwrap_err(),
        rustx::capabilities::CapabilityCommitError::Busy,
        "a leased attempt prevents publication"
    );
    assert_eq!(frozen.tool_registry().names(), ["bash", "codemode"]);
    assert_eq!(before.invocation.mode, ToolInvocationMode::Foreground);
    drop(lease);
    let candidate = coordinator
        .prepare_candidate_with_inputs(inputs)
        .await
        .unwrap();
    coordinator.commit(candidate).unwrap();
    assert!(
        coordinator
            .current_snapshot()
            .tool_registry()
            .names()
            .contains(&"write")
    );
    let PreflightOutcome::Ready(after) = frozen.tool_registry().preflight(&call).unwrap() else {
        panic!("frozen ready");
    };
    assert_eq!(after.invocation, before.invocation);
    assert_eq!(frozen.tool_registry().names(), ["bash", "codemode"]);
}

struct RendezvousNative {
    executor: Arc<dyn rustx::tools::executor::ToolExecutor>,
    barrier: tokio::sync::Barrier,
}

impl rustx::tools::executor::ToolExecutor for RendezvousNative {
    fn start<'a>(
        &'a self,
        invocation: rustx::tools::types::ToolInvocation,
        context: rustx::tools::executor::ToolExecutionContext<'a>,
    ) -> rustx::tools::executor::ToolExecutionHandle<'a> {
        let cancellation = context.cancellation.clone();
        rustx::tools::executor::ToolExecutionHandle::settled_by_operation(
            Box::pin(async move {
                // Both calls must have entered the same native executor before
                // either reads/searches. A sequential default cannot cross this.
                self.barrier.wait().await;
                self.executor.start(invocation, context).completion.await
            }),
            cancellation,
        )
    }
    fn progress_capability(&self) -> rustx::tools::ToolProgressCapability {
        rustx::tools::ToolProgressCapability::None
    }
}

#[tokio::test]
async fn read_search_product_defaults_run_adjacent_calls_with_independent_state() {
    for name in ["read", "find", "grep"] {
        let mut fixture = common::native_fixture_with_execution(Vec::new());
        std::fs::write(
            fixture.runtime.workspace().root().join("alpha.txt"),
            "ALPHA\n",
        )
        .unwrap();
        std::fs::write(
            fixture.runtime.workspace().root().join("beta.txt"),
            "BETA\n",
        )
        .unwrap();
        let definition = definition(&fixture, name);
        let executor = fixture.registry.executor(&definition.id);
        fixture.registry = rustx::tools::executor::ToolRegistry::new();
        fixture
            .registry
            .register(
                definition.clone(),
                Arc::new(RendezvousNative {
                    executor,
                    barrier: tokio::sync::Barrier::new(2),
                }),
            )
            .unwrap();
        let mut turn = vec![support::fake::FakeStep::Emit(ModelEvent::Started)];
        for (index, (id, path)) in [("first", "alpha.txt"), ("second", "beta.txt")]
            .into_iter()
            .enumerate()
        {
            let args = match name {
                "read" => serde_json::json!({"path":path}),
                "find" => serde_json::json!({"pattern":path}),
                _ => serde_json::json!({"pattern":".","path":path}),
            };
            let call = support::fake::ScriptedCall {
                id,
                tool_id: match name {
                    "read" => "tool-read",
                    "find" => "tool-find",
                    _ => "tool-grep",
                },
                name,
                arguments: args,
            };
            turn.extend(
                support::fake::tool_call_events(u32::try_from(index).unwrap(), &call)
                    .into_iter()
                    .map(support::fake::FakeStep::Emit),
            );
        }
        turn.push(support::fake::FakeStep::Emit(ModelEvent::Completed {
            finish_reason: ModelFinishReason::ToolCalls,
            usage: None,
        }));
        let model = support::fake::fake_model(vec![
            turn,
            vec![
                support::fake::FakeStep::Emit(ModelEvent::Started),
                support::fake::FakeStep::Emit(ModelEvent::TextDelta {
                    block_index: rustx::message::types::ContentBlockIndex::new(0),
                    text: "done".into(),
                }),
                support::fake::FakeStep::Emit(ModelEvent::Completed {
                    finish_reason: ModelFinishReason::Stop,
                    usage: None,
                }),
            ],
        ]);
        let capability =
            common::capability_lease(fixture.ordinary_registry.clone(), &fixture.runtime).await;
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let execution = AgentExecution::new(
            native_request(&model, fixture.runtime.conversation_id()),
            capability.into_lease(),
            &cancellation,
            support::default_execution_policy(),
            native_context_runtime(&model),
            &fixture.runtime,
            rustx::agent::AttemptLifecycle::inert(),
        )
        .unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(10), execution.run())
            .await
            .expect("barrier liveness guard");
        let audit = common::durable_agent_result(result, fixture.store.as_ref());
        let canonical_messages = audit.messages();
        let results = canonical_messages
            .iter()
            .filter_map(|message| match message {
                MessageBlock::Tool(tool) => Some(tool),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 2);
        for (tool, expected) in results.iter().zip(if name == "find" {
            ["alpha.txt", "beta.txt"]
        } else {
            ["ALPHA", "BETA"]
        }) {
            assert_eq!(tool.result.status, ToolExecutionStatus::Success);
            assert!(
                serde_json::to_string(&tool.result.content)
                    .unwrap()
                    .contains(expected)
            );
        }
        assert_eq!(model.requests().len(), 2);
        assert!(matches!(
            audit.event_history.last(),
            Some(RuntimeEvent::AttemptCompleted { .. })
        ));
    }
}

async fn run_native_script(
    fixture: &common::NativeFixture,
    call: support::fake::ScriptedCall,
) -> common::DurableExecutionAudit {
    let model = support::fake::fake_model(native_tool_turn(&call));
    let capability =
        common::capability_lease(fixture.ordinary_registry.clone(), &fixture.runtime).await;
    let (lease, coordinator) = capability.into_lease_and_coordinator();
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let result = AgentExecution::new(
        native_request(&model, fixture.runtime.conversation_id()),
        lease,
        &cancellation,
        support::default_execution_policy(),
        native_context_runtime(&model),
        &fixture.runtime,
        rustx::agent::AttemptLifecycle::inert(),
    )
    .expect("conversation identity matches the tool runtime")
    .run()
    .await;
    let audit = common::durable_agent_result(result, fixture.store.as_ref());
    drop(coordinator);
    audit
}

#[tokio::test]
async fn native_agent_loop_invocation_has_one_start_and_one_completion_in_order() {
    let fixture = common::native_fixture_with_execution(Vec::new());
    std::fs::write(
        fixture.runtime.workspace().root().join("read.txt"),
        "hello\n",
    )
    .expect("fixture");
    let audit = run_native_script(
        &fixture,
        support::fake::ScriptedCall {
            id: "call-native-read",
            tool_id: "tool-read",
            name: "read",
            arguments: serde_json::json!({"path": "read.txt"}),
        },
    )
    .await;

    let started_positions: Vec<usize> = audit
        .event_history
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            RuntimeEvent::ToolExecutionStarted { tool_call_id, .. }
                if tool_call_id.as_str() == "call-native-read" =>
            {
                Some(index)
            }
            _ => None,
        })
        .collect();
    let completed_positions: Vec<usize> = audit
        .event_history
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            RuntimeEvent::ToolExecutionCompleted { tool_call_id, .. }
                if tool_call_id.as_str() == "call-native-read" =>
            {
                Some(index)
            }
            _ => None,
        })
        .collect();
    assert_eq!(started_positions.len(), 1, "one native start event");
    assert_eq!(completed_positions.len(), 1, "one native completion event");
    assert!(started_positions[0] < completed_positions[0]);

    let canonical_messages = audit.messages();

    let tool_message = canonical_messages
        .iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) if tool.tool_call_id.as_str() == "call-native-read" => {
                Some(tool)
            }
            _ => None,
        })
        .expect("committed native tool result");
    assert_eq!(tool_message.result.status, ToolExecutionStatus::Success);
    assert_eq!(
        tool_message.result.content[0],
        rustx::tools::types::ToolResultContent::Text(rustx::message::content::TextBlock {
            text: "hello\n".to_owned(),
        })
    );
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));
}

#[tokio::test]
async fn workspace_changes_follow_native_write_and_edit_without_model_context() {
    for (name, tool_id, arguments) in [
        (
            "write",
            "tool-write",
            serde_json::json!({"path":"changed.txt","content":"after\n"}),
        ),
        (
            "edit",
            "tool-edit",
            serde_json::json!({"path":"changed.txt","edits":[{"oldText":"before","newText":"after"}]}),
        ),
    ] {
        let fixture = common::native_fixture_with_execution(Vec::new());
        std::fs::write(
            fixture.runtime.workspace().root().join("changed.txt"),
            "before\n",
        )
        .unwrap();
        let call = support::fake::ScriptedCall {
            id: "call-change",
            tool_id,
            name,
            arguments,
        };
        let model = support::fake::fake_model(native_tool_turn(&call));
        let capability =
            common::capability_lease(fixture.ordinary_registry.clone(), &fixture.runtime).await;
        let (lease, coordinator) = capability.into_lease_and_coordinator();
        let request = native_request(&model, fixture.runtime.conversation_id());
        let attempt = request.attempt_id.clone();
        let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
        let mut policy = support::default_execution_policy();
        policy.workspace_changes = Some(crate::workspace_changes::ChangeRecording::start(
            attempt.clone(),
            fixture.runtime.workspace(),
            Arc::clone(&fixture.runtime.workspace_changes),
            cancellation.signal().child(),
        ));
        let changes = policy.workspace_changes.clone().unwrap();
        let settled = AgentExecution::new(
            request,
            lease,
            &cancellation,
            policy,
            native_context_runtime(&model),
            &fixture.runtime,
            rustx::agent::AttemptLifecycle::inert().with_pre_tool_policy(Arc::new(
                crate::agent::lifecycle::ConfiguredApprovalPolicy::new(
                    rustx::runtime::ApprovalMode::FullAccess,
                ),
            )),
        )
        .unwrap()
        .run_to_settlement()
        .await;
        changes.finish().await;
        let result = settled.publish();
        let audit = common::durable_agent_result(result, fixture.store.as_ref());
        assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));
        assert_eq!(
            std::fs::read_to_string(fixture.runtime.workspace().root().join("changed.txt"))
                .unwrap(),
            "after\n",
            "{name} actually executed"
        );
        assert!(audit.messages().iter().any(|message| matches!(
            message,
            MessageBlock::Tool(tool) if tool.result.status == ToolExecutionStatus::Success
        )));
        let changes = fixture
            .runtime
            .workspace_changes
            .page(&attempt, 0)
            .await
            .unwrap();
        assert_eq!((changes.total, changes.added, changes.deleted), (1, 1, 1));
        assert_eq!(changes.files[0].display, "changed.txt");
        let comparison = fixture
            .runtime
            .workspace_changes
            .comparison(&attempt, 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(comparison.hunks.len(), 1);
        assert_eq!(comparison.hunks[0].old_text, "before\n");
        assert_eq!(comparison.hunks[0].new_text, "after\n");
        assert_eq!(
            audit.messages().len(),
            4,
            "recording adds no model-facing messages"
        );
        drop(coordinator);
    }
}

fn native_multi_tool_turn(
    calls: &[support::fake::ScriptedCall],
) -> Vec<Vec<support::fake::FakeStep>> {
    let mut first = vec![support::fake::FakeStep::Emit(ModelEvent::Started)];
    for (index, call) in calls.iter().enumerate() {
        first.extend(
            support::fake::tool_call_events(u32::try_from(index).unwrap(), call)
                .into_iter()
                .map(support::fake::FakeStep::Emit),
        );
    }
    first.push(support::fake::FakeStep::Emit(ModelEvent::Completed {
        finish_reason: ModelFinishReason::ToolCalls,
        usage: None,
    }));
    vec![
        first,
        vec![
            support::fake::FakeStep::Emit(ModelEvent::Started),
            support::fake::FakeStep::Emit(ModelEvent::TextDelta {
                block_index: rustx::message::types::ContentBlockIndex::new(0),
                text: "done".to_owned(),
            }),
            support::fake::FakeStep::Emit(ModelEvent::Completed {
                finish_reason: ModelFinishReason::Stop,
                usage: None,
            }),
        ],
    ]
}

/// The product-level mutation proof: sibling Write/Edit calls on one
/// bound Session prepare, authorize, and commit independently — the
/// whole batch crosses the admitted Execution Client, never a
/// Server-local mutation.
#[tokio::test]
async fn native_mutations_prepare_authorize_and_commit_independently() {
    let fixture = common::native_fixture_with_execution(Vec::new());
    std::fs::write(
        fixture.runtime.workspace().root().join("edit-me.txt"),
        "before
",
    )
    .expect("fixture");
    let calls = [
        support::fake::ScriptedCall {
            id: "call-write-a",
            tool_id: "tool-write",
            name: "write",
            arguments: serde_json::json!({"path":"a.txt","content":"alpha
"}),
        },
        support::fake::ScriptedCall {
            id: "call-write-b",
            tool_id: "tool-write",
            name: "write",
            arguments: serde_json::json!({"path":"b.txt","content":"beta
"}),
        },
        support::fake::ScriptedCall {
            id: "call-edit",
            tool_id: "tool-edit",
            name: "edit",
            arguments: serde_json::json!({
                "path":"edit-me.txt",
                "edits":[{"oldText":"before","newText":"after"}],
            }),
        },
    ];
    let model = support::fake::fake_model(native_multi_tool_turn(&calls));
    let capability =
        common::capability_lease(fixture.ordinary_registry.clone(), &fixture.runtime).await;
    let (lease, coordinator) = capability.into_lease_and_coordinator();
    let request = native_request(&model, fixture.runtime.conversation_id());
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let settled = AgentExecution::new(
        request,
        lease,
        &cancellation,
        support::default_execution_policy(),
        native_context_runtime(&model),
        &fixture.runtime,
        rustx::agent::AttemptLifecycle::inert().with_pre_tool_policy(Arc::new(
            crate::agent::lifecycle::ConfiguredApprovalPolicy::new(
                rustx::runtime::ApprovalMode::FullAccess,
            ),
        )),
    )
    .unwrap()
    .run_to_settlement()
    .await;
    let audit = common::durable_agent_result(settled.publish(), fixture.store.as_ref());
    assert!(matches!(audit.outcome, AttemptOutcome::Completed { .. }));
    let successes = audit
        .messages()
        .iter()
        .filter(|message| {
            matches!(
                message,
                MessageBlock::Tool(tool) if tool.result.status == ToolExecutionStatus::Success
            )
        })
        .count();
    assert_eq!(successes, 3, "every sibling mutation committed");
    let root = fixture.runtime.workspace().root();
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "alpha
"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("b.txt")).unwrap(),
        "beta
"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("edit-me.txt")).unwrap(),
        "after
"
    );
    drop(coordinator);
}

/// Denial refunds: eight denied writes fill the Client's whole
/// preparation map; every denial must abort its ticket, or the next
/// turn's allowed writes would answer `busy` forever.
#[tokio::test]
async fn denied_mutations_abort_ticketed_preparations_and_refund_the_map() {
    let fixture = common::native_fixture_with_execution(Vec::new());
    let denied = [
        "denied-0", "denied-1", "denied-2", "denied-3", "denied-4", "denied-5", "denied-6",
        "denied-7",
    ];
    let denied_calls: Vec<support::fake::ScriptedCall> = denied
        .iter()
        .enumerate()
        .map(|(index, leaf)| support::fake::ScriptedCall {
            id: match index {
                0 => "call-deny-0",
                1 => "call-deny-1",
                2 => "call-deny-2",
                3 => "call-deny-3",
                4 => "call-deny-4",
                5 => "call-deny-5",
                6 => "call-deny-6",
                _ => "call-deny-7",
            },
            tool_id: "tool-write",
            name: "write",
            arguments: serde_json::json!({"path": format!("{leaf}.txt"), "content": "x"}),
        })
        .collect();
    let model = support::fake::fake_model(native_multi_tool_turn(&denied_calls));
    let capability =
        common::capability_lease(fixture.ordinary_registry.clone(), &fixture.runtime).await;
    let (lease, coordinator) = capability.into_lease_and_coordinator();
    let request = native_request(&model, fixture.runtime.conversation_id());
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let settled = AgentExecution::new(
        request,
        lease,
        &cancellation,
        support::default_execution_policy(),
        native_context_runtime(&model),
        &fixture.runtime,
        rustx::agent::AttemptLifecycle::inert().with_pre_tool_policy(Arc::new(
            crate::agent::lifecycle::ConfiguredApprovalPolicy::new(
                rustx::runtime::ApprovalMode::Plan,
            ),
        )),
    )
    .unwrap()
    .run_to_settlement()
    .await;
    let audit = common::durable_agent_result(settled.publish(), fixture.store.as_ref());
    let root = fixture.runtime.workspace().root();
    for leaf in &denied {
        assert!(
            !root.join(format!("{leaf}.txt")).exists(),
            "a denied write created nothing"
        );
    }
    assert!(audit.messages().iter().all(|message| !matches!(
        message,
        MessageBlock::Tool(tool) if tool.result.status == ToolExecutionStatus::Success
    )));
    drop(coordinator);

    // All eight tickets refunded: a full second batch of allowed writes
    // must prepare and commit — a leaked ticket would answer `busy`.
    let allowed_calls: Vec<support::fake::ScriptedCall> = denied
        .iter()
        .enumerate()
        .map(|(index, leaf)| support::fake::ScriptedCall {
            id: match index {
                0 => "call-allow-0",
                1 => "call-allow-1",
                2 => "call-allow-2",
                3 => "call-allow-3",
                4 => "call-allow-4",
                5 => "call-allow-5",
                6 => "call-allow-6",
                _ => "call-allow-7",
            },
            tool_id: "tool-write",
            name: "write",
            arguments: serde_json::json!({"path": format!("{leaf}-allowed.txt"), "content": "y"}),
        })
        .collect();
    let model = support::fake::fake_model(native_multi_tool_turn(&allowed_calls));
    let capability =
        common::capability_lease(fixture.ordinary_registry.clone(), &fixture.runtime).await;
    let (lease, coordinator) = capability.into_lease_and_coordinator();
    let mut request = native_request(&model, fixture.runtime.conversation_id());
    request.attempt_id = AttemptId::new("attempt-native-contract-refund");
    let cancellation = AgentCancellation::new(CancellationReason::UserRequested);
    let settled = AgentExecution::new(
        request,
        lease,
        &cancellation,
        support::default_execution_policy(),
        native_context_runtime(&model),
        &fixture.runtime,
        rustx::agent::AttemptLifecycle::inert().with_pre_tool_policy(Arc::new(
            crate::agent::lifecycle::ConfiguredApprovalPolicy::new(
                rustx::runtime::ApprovalMode::FullAccess,
            ),
        )),
    )
    .unwrap()
    .run_to_settlement()
    .await;
    let audit = common::durable_agent_result(settled.publish(), fixture.store.as_ref());
    let successes = audit
        .messages()
        .iter()
        .filter(|message| {
            matches!(
                message,
                MessageBlock::Tool(tool) if tool.result.status == ToolExecutionStatus::Success
            )
        })
        .count();
    assert_eq!(successes, 8, "every refunded ticket committed");
    for leaf in &denied {
        assert!(root.join(format!("{leaf}-allowed.txt")).exists());
    }
    drop(coordinator);
}

#[tokio::test]
async fn native_agent_loop_preflight_rejection_settles_without_starting_an_executor() {
    let fixture = common::native_fixture();
    let audit = run_native_script(
        &fixture,
        support::fake::ScriptedCall {
            id: "call-invalid-write",
            tool_id: "tool-write",
            name: "write",
            arguments: serde_json::json!({
                "path": "must-not-be-created.txt",
                "content": "x",
                "unknown": true
            }),
        },
    )
    .await;

    assert!(!audit.event_history.iter().any(|event| {
        matches!(
            event,
            RuntimeEvent::ToolExecutionStarted { tool_call_id, .. }
                if tool_call_id.as_str() == "call-invalid-write"
        )
    }));
    let canonical_messages = audit.messages();
    let tool_message = canonical_messages
        .iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) if tool.tool_call_id.as_str() == "call-invalid-write" => {
                Some(tool)
            }
            _ => None,
        })
        .expect("rejected result slot");
    assert!(matches!(
        tool_message.result.status,
        ToolExecutionStatus::Failed { .. }
    ));
    assert!(
        !fixture
            .runtime
            .workspace()
            .root()
            .join("must-not-be-created.txt")
            .exists()
    );
}

#[tokio::test]
async fn malformed_ask_user_rejects_before_interaction_publication() {
    let fixture = common::native_fixture();
    let audit = run_native_script(
        &fixture,
        support::fake::ScriptedCall {
            id: "call-invalid-ask-user",
            tool_id: "tool-ask-user",
            name: "ask_user_question",
            arguments: serde_json::json!({
                "allow_free_text": "true",
                "choices": "[\"Swiss style\", \"Electronic magazine style\"]",
                "prompt": "Which visual style should I use?"
            }),
        },
    )
    .await;

    assert!(
        !audit
            .event_history
            .iter()
            .any(|event| { matches!(event, RuntimeEvent::InteractionRequested { .. }) })
    );
    assert!(!audit.event_history.iter().any(|event| {
        matches!(
            event,
            RuntimeEvent::ToolExecutionStarted { tool_call_id, .. }
                if tool_call_id.as_str() == "call-invalid-ask-user"
        )
    }));
    let canonical_messages = audit.messages();
    let tool_message = canonical_messages
        .iter()
        .find_map(|message| match message {
            MessageBlock::Tool(tool) if tool.tool_call_id.as_str() == "call-invalid-ask-user" => {
                Some(tool)
            }
            _ => None,
        })
        .expect("rejected ask_user_question result slot");
    assert!(matches!(
        tool_message.result.status,
        ToolExecutionStatus::Failed { .. }
    ));
}

/// The native questionnaire is one ordinary, decoratable root object.
///
/// The old `ask_user` schema was a root composition with three interdependent
/// modes. The replacement has one required `questions` property, so the
/// structural contract is visible to every provider adapter and to the
/// registry preflight path.
#[test]
fn ask_user_is_one_plain_questionnaire_schema() {
    use rustx::tools::validate_canonical_schema;

    let fixture = common::native_fixture();
    let ask_user_question = definition(&fixture, "ask_user_question").input_schema;
    assert_eq!(ask_user_question["type"], "object");
    assert_eq!(required(&ask_user_question), ["questions"]);
    assert_eq!(properties(&ask_user_question), ["questions"]);
    assert!(ask_user_question.get("anyOf").is_none());
    assert!(ask_user_question.get("oneOf").is_none());
    assert_eq!(ask_user_question["additionalProperties"], false);
    validate_canonical_schema(&ask_user_question).expect("the questionnaire root is canonical");
}

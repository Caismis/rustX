use super::*;
use crate::local_runtime::configuration::generation::AuthoredConfiguration;
use crate::runtime::agent_profile::{
    AgentProfile, AgentProfileAuthority, AgentScope, resolve_agent_profile,
};
use crate::runtime::identity::RuntimeResourceRevision;
use crate::runtime::identity::{
    CapabilityRevision, ConversationId, SessionId, SessionNodeId, ToolId,
};
use crate::runtime::resources::RuntimeConfiguration;
use crate::runtime::workflow::{WorkflowCatalog, WorkflowDefinition};
use crate::skills::SkillSnapshot;
use crate::tools::environment::ToolEnvironment;
use crate::tools::mcp::McpRuntimeLeaseAuthority;
use rustx_transcript::runtime::workflow::MAX_VALUE_BYTES as MAX_SCHEDULED_WORKFLOW_VALUE_BYTES;
use rustx_transcript::tools::types::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use {
    crate::capabilities::{AvailableToolCatalog, CapabilitySnapshot},
    rustx_declarations::capabilities::availability::CapabilityAvailability,
};
use {
    crate::model::catalog::{MapCredentialEnvironment, ModelCatalog},
    rustx_declarations::model::catalog::ModelRef,
};
use {
    crate::runtime::subagent::{AgentCatalog, NamedAgentDefinition},
    rustx_events::runtime::subagent::SubagentName,
};
use {
    crate::tools::executor::{ToolExecutionContext, ToolExecutor, ToolRegistration, ToolRegistry},
    rustx_host::tools::ToolExecutionHandle,
};

const EMPTY: &str = r#"{"type":"object","properties":{},"additionalProperties":false}"#;

struct NeverStart;
impl ToolExecutor for NeverStart {
    fn start<'a>(
        &'a self,
        _: ToolInvocation,
        _: ToolExecutionContext<'a>,
    ) -> ToolExecutionHandle<'a> {
        panic!("scheduled preparation must never execute a Tool")
    }
    fn progress_capability(&self) -> rustx_transcript::tools::deadline::ToolProgressCapability {
        rustx_transcript::tools::deadline::ToolProgressCapability::None
    }
}

#[derive(Clone, Copy)]
enum NodeKind {
    PureReturn,
    Report,
    Tool,
    Agent,
    LargeModelGraph,
    Model,
}

struct Inputs<'a> {
    revision: u64,
    timeout: Option<rustx_execution_protocol::Seconds>,
    description: &'a str,
    instructions: &'a str,
    endpoint: &'a str,
    credential: &'a str,
    wire_model: &'a str,
    summary_wire_model: &'a str,
    permitted: bool,
    kind: NodeKind,
    nested: bool,
    tool_description: &'a str,
    metadata: bool,
}
impl Default for Inputs<'_> {
    fn default() -> Self {
        Self {
            revision: 1,
            timeout: None,
            description: "Pinned program",
            instructions: "Review the task",
            endpoint: "http://127.0.0.1:9/v1",
            credential: "test-secret-one",
            wire_model: "model",
            summary_wire_model: "summary",
            permitted: true,
            kind: NodeKind::Agent,
            nested: false,
            tool_description: "Check the task",
            metadata: false,
        }
    }
}

fn id() -> WorkflowId {
    WorkflowId::parse("scheduled").unwrap()
}
fn args() -> Value {
    json!({"task":"Review this"})
}

fn program(input: &Inputs<'_>) -> WorkflowProgram {
    if matches!(input.kind, NodeKind::PureReturn) {
        return WorkflowProgram::compile(id(),serde_json::from_value(json!({"description":input.description,"block":{
            "input":{"type":"object","properties":{"task":{"type":"string"}},"required":["task"],"additionalProperties":false},
            "nodes": {"workflow_start":{"type":"start"},"done":{"type":"return","outputs":[{"variable":"answer","value_selector":["args","task"]}]}},"edges": [{"from":"workflow_start","to":"done"}],}})).unwrap()).unwrap();
    }
    if matches!(input.kind, NodeKind::Report) {
        return WorkflowProgram::compile(id(),serde_json::from_value(json!({"description":input.description,"block":{
            "input":{"type":"object","properties":{"task":{"type":"object","x-rustx-content-ref":true}},"required":["task"],"additionalProperties":false},
            "nodes": {"workflow_start":{"type":"start"},
                "page":{"type":"read_content","source":{"type":"reference","path":["args","task"]},
                    "offset":{"type":"literal","value":MAX_SCHEDULED_WORKFLOW_VALUE_BYTES},"limit":2},
                "done":{"type":"return","outputs":[{"variable":"answer","value_selector":["args","task"]},
                    {"variable":"tail","value_selector":["page","base64"]}]}},
            "edges": [{"from":"workflow_start","to":"page"},{"from":"page","to":"done"}]}})).unwrap()).unwrap();
    }
    let empty: Value = serde_json::from_str(EMPTY).unwrap();
    let work = match input.kind {
        NodeKind::PureReturn | NodeKind::Report => unreachable!("pure definition returned above"),
        NodeKind::Model | NodeKind::LargeModelGraph => {
            json!({"type":"model", "model":{"mode":"session"}, "messages":[{"role":"system","content":[{"type":"literal","value":"Review the task"}]},{"role":"user","content":[{"type":"literal","value":"Go."}]}],
            "output":{"type":"text"}})
        }
        NodeKind::Agent => {
            json!({"type":"agent", "profile":"reviewer", "task":[{"type":"literal","value":"Review this"}], "output":{"type":"json_schema","schema":empty}})
        }
        NodeKind::Tool => {
            json!({"type":"tool", "selector":{"origin":"builtin","name":"check"},
            "arguments":{"type":"literal","value":{}},
            "result":{"type":"json","schema":empty}})
        }
    };
    let mut definition: WorkflowDefinition = serde_json::from_value(json!({
        "description":input.description,
        "block":{
            "input":{"type":"object","properties":{"task":{"type":"string"}},"required":["task"],"additionalProperties":false},
            "nodes": {"workflow_start":{"type":"start"},"work":work,"done":{"type":"return","outputs":[]}},"edges": [{"from":"workflow_start","to":"work"},{"from":"work","to":"done"}],}
    })).unwrap();
    if let Some(timeout) = input.timeout {
        definition.timeout_seconds = timeout;
    }
    if matches!(input.kind, NodeKind::LargeModelGraph) {
        let mut nodes = json!({"workflow_start":{"type":"start"},
            "gate":{"type":"branch","cases":[{"id":"skip","condition":{"type":"boolean","value":{"type":"literal","value":true}}}]},
            "done":{"type":"return","outputs":[{"variable":"answer","value_selector":["args","task"]}]}});
        let mut edges = vec![
            json!({"from":"workflow_start","to":"gate"}),
            json!({"from":"gate","to":"done","port":"skip"}),
        ];
        let mut previous = "gate".to_owned();
        for index in 0..240 {
            let name = format!("work{index:060}");
            nodes[&name] = work.clone();
            let mut edge = json!({"from":previous,"to":name});
            if index == 0 {
                edge["port"] = json!("false");
            }
            edges.push(edge);
            previous = name;
        }
        edges.push(json!({"from":previous,"to":"done"}));
        definition.block = serde_json::from_value(
            json!({"input":definition.block.input,"nodes":nodes,"edges":edges}),
        )
        .unwrap();
    }
    if input.nested {
        let body = json!({"nodes": {"inner_start":{"type":"start"},"work":work},
            "edges": [{"from":"inner_start","to":"work"}]});
        let repeat = json!({"nodes": {"outer_start":{"type":"start"},
                "repeat":{"type":"loop","loop_count":2,"body":body}},
            "edges": [{"from":"outer_start","to":"repeat"}]});
        let branch = json!({"type":"loop","loop_count":1,"body":repeat});
        definition.block = serde_json::from_value(json!({
        "input":definition.block.input,"nodes": {
            "workflow_start":{"type":"start"},"alpha":branch,"beta":branch,
            "done":{"type":"return","outputs":[]}
        },"edges": [
            {"from":"workflow_start","to":"alpha"},{"from":"workflow_start","to":"beta"},
            {"from":"alpha","to":"done"},{"from":"beta","to":"done"}
        ]}))
        .unwrap();
    }
    WorkflowProgram::compile(id(), definition).unwrap()
}

#[allow(clippy::too_many_lines)]
fn fixture(root: &std::path::Path, input: &Inputs<'_>) -> ScheduledWorkflowPreparation {
    fixture_with_executor(root, input, Arc::new(NeverStart))
}

#[allow(clippy::too_many_lines)]
fn fixture_with_executor(
    root: &std::path::Path,
    input: &Inputs<'_>,
    executor: Arc<dyn ToolExecutor>,
) -> ScheduledWorkflowPreparation {
    let configuration_source = "[agent.model]\nmodel='local/model'\n";
    let config = crate::local_runtime::config::CurrentRuntimeConfig::from_toml_slice(
        configuration_source.as_bytes(),
    )
    .unwrap();
    let model_source = format!(
        r#"
[providers.local]
protocol = "openai_chat_completions"
base_url = "{}"
api_key = "{}"
[models."local/model"]
provider = "local"
id = "model"
context_window = 128000
max_output_tokens = 512
[models."local/model".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."local/model".compat]
chat_reasoning_replay = "omit"
"#,
        input.endpoint, input.credential
    );
    let mut catalog: toml::Value = toml::from_str(&model_source).unwrap();
    catalog["models"]["local/model"]["id"] = input.wire_model.into();
    let mut summary = catalog["models"]["local/model"].clone();
    summary["id"] = input.summary_wire_model.into();
    catalog["models"]
        .as_table_mut()
        .unwrap()
        .insert("local/summary".into(), summary);
    let model_source = toml::to_string(&catalog).unwrap();
    let models = ModelBindingRegistry::new(
        ModelCatalog::from_toml_slice(model_source.as_bytes())
            .unwrap()
            .resolve(&MapCredentialEnvironment::default())
            .unwrap(),
    )
    .unwrap();
    let mut model = SessionModelConfig::of(ModelRef::parse("local/model").unwrap());
    model.auxiliary = crate::model::session::AuxiliaryModelPolicy::Explicit {
        model: ModelRef::parse("local/summary").unwrap(),
        profile: crate::model::AuxiliaryProfileSelection::ModelDefault,
        request_params: rustx_declarations::model::request_params::RequestParams::new(),
        max_output_tokens: None,
    };
    let reviewer = NamedAgentDefinition::new(
        SubagentName::parse("reviewer").unwrap(),
        AgentProfile {
            description: "Reviewer".into(),
            instructions: input.instructions.into(),
            model: Some(model.clone()),
            tools: rustx_declarations::capabilities::selection::ToolSelectionDocument::default(),
            skills: crate::runtime::agent_profile::AgentSkillSelection::default(),
            hooks: std::collections::BTreeMap::new(),
            inherit_project_instructions: false,
            permissions: None,
            extensions: crate::extensions::NativeAgentExtensions::none(),
        },
        root.join("reviewer.md"),
    )
    .unwrap();
    let agents = AgentCatalog::new([reviewer]).unwrap();
    let empty: Value = serde_json::from_str(EMPTY).unwrap();
    let definition = ToolDefinition {
        output_schema: None,
        id: ToolId::new("tool-check"),
        name: "check".into(),
        description: input.tool_description.into(),
        input_schema: empty.into(),
        execution_policy: ToolExecutionPolicy::ForegroundOnly,
        replay_policy: ToolReplayPolicy::Never,
        origin: ToolOrigin::Builtin,
    };
    let registry =
        ToolRegistry::from_registrations([ToolRegistration::plain(definition.clone(), executor)])
            .unwrap();
    let available = if input.metadata {
        AvailableToolCatalog::metadata([definition])
    } else {
        AvailableToolCatalog::new(registry.validated_registrations())
    };
    let skills = SkillSnapshot::default();
    let availability = CapabilityAvailability::default();
    let mut catalog = WorkflowCatalog::new([program(input)]).unwrap();
    if input.metadata {
        catalog.admit_metadata(
            &available,
            &availability,
            &skills,
            &agents,
            &BTreeSet::from([ToolId::new("tool-check")]),
        );
    } else {
        catalog.admit(
            &available,
            &availability,
            &skills,
            &agents,
            &BTreeMap::new(),
        );
    }
    let root_profile = config.agent.lower().unwrap();
    let root_profile = resolve_agent_profile(
        &root_profile,
        &AgentProfileAuthority {
            tools: &available,
            availability: &availability,
            skills: &skills,
            workflows: &if input.permitted {
                catalog.enabled_exposures()
            } else {
                std::collections::BTreeMap::default()
            },
            scope: AgentScope::Root,
        },
    )
    .with_root_agents(
        &config.agent.agents,
        &agents.names().into_iter().cloned().collect(),
    );
    let binding = ScheduleBinding {
        session_id: SessionId::generate(),
        node_id: SessionNodeId::generate(),
        conversation_id: ConversationId::generate(),
    };
    let capabilities = CapabilitySnapshot::new(
        binding.conversation_id.clone(),
        root.to_path_buf(),
        CapabilityRevision::new(1),
        Arc::new(registry),
        Arc::new(available),
        Arc::new(skills),
        ToolEnvironment::new(),
        Arc::new(McpRuntimeLeaseAuthority::empty()),
        Arc::new(BTreeMap::new()),
    )
    .with_resolved_profile(Some(Arc::new(root_profile)));
    let resources = RuntimeResourceSnapshot::new(
        RuntimeResourceRevision::new(input.revision),
        Vec::new(),
        None,
        crate::context::ContextAssembly::new(),
        Arc::new(capabilities),
    )
    .with_subagent_catalog(agents)
    .with_workflow_catalog(catalog)
    .with_configuration(RuntimeConfiguration {
        config: Arc::new(config),
        models,
        resource_definitions: Vec::new(),
        resource_diagnostics: Vec::new(),
        authored: AuthoredConfiguration {
            plugins: crate::local_runtime::plugin_management::AdoptedPlugins::default(),
            component_revisions: BTreeMap::new(),
            source_revisions: BTreeMap::new(),
            effective: crate::local_runtime::configuration::settings::SourceDocumentView::default(),
            provenance: BTreeMap::new(),
        },
    });
    ScheduledWorkflowPreparation::new(binding, Arc::new(resources), model).unwrap()
}

#[test]
fn scheduled_workflow_preparation_and_matching_reconstruction_have_zero_execution_effects() {
    let directory = tempfile::tempdir().unwrap();
    for kind in [NodeKind::Tool, NodeKind::Agent] {
        let current = fixture(
            directory.path(),
            &Inputs {
                kind,
                ..Inputs::default()
            },
        );
        let (prepared, effects) =
            rustx_transcript::static_effects::measure(|| current.prepare(&id(), &args()).unwrap());
        assert_no_graph_effects(effects);
        assert_eq!(
            prepared.agents().len(),
            usize::from(matches!(kind, NodeKind::Agent))
        );
        assert_eq!(prepared.contract().dependencies.len(), 1);
        assert_eq!(
            prepared.contract().limits.policy,
            prepared.program().policy()
        );
        let mut changed: PinnedScheduledWorkflow =
            serde_json::from_slice(&serde_json::to_vec(prepared.contract()).unwrap()).unwrap();
        assert_eq!(&changed, prepared.contract());
        changed.limits.policy.run.parallel += 1;
        assert!(matches!(
            current.reconstruct(&changed, &args()),
            Err(Error::ContractChanged)
        ));
        let (reconstructed, effects) = rustx_transcript::static_effects::measure(|| {
            current.reconstruct(prepared.contract(), &args()).unwrap()
        });
        assert_no_graph_effects(effects);
        assert_eq!(reconstructed.contract(), prepared.contract());
        assert!(Arc::ptr_eq(reconstructed.resources(), &current.resources));
        assert_eq!(reconstructed.program().id(), &id());
    }
}

#[test]
fn scheduled_workflow_reconstruction_allows_unrelated_revision_and_same_provider_key_rotation() {
    let directory = tempfile::tempdir().unwrap();
    let first = fixture(directory.path(), &Inputs::default());
    let saved = first.prepare(&id(), &args()).unwrap();
    let current = fixture(
        directory.path(),
        &Inputs {
            revision: 900,
            credential: "test-secret-rotated",
            ..Inputs::default()
        },
    );
    let (reconstructed, effects) = rustx_transcript::static_effects::measure(|| {
        current.reconstruct(saved.contract(), &args()).unwrap()
    });
    assert_no_graph_effects(effects);
    assert_eq!(
        reconstructed.contract().observed_resource_revision,
        RuntimeResourceRevision::new(900)
    );
    let encoded = serde_json::to_string(reconstructed.contract()).unwrap();
    for private in [
        "test-secret-one",
        "test-secret-rotated",
        "Review the task",
        "http://127.0.0.1:9/v1",
    ] {
        assert!(!encoded.contains(private));
    }
}

#[test]
fn argument_edits_use_the_persisted_schema_without_resolving_a_new_definition() {
    let directory = tempfile::tempdir().unwrap();
    let original = fixture(directory.path(), &Inputs::default());
    let saved = original.prepare(&id(), &args()).unwrap();
    let encoded = serde_json::to_value(saved.contract()).unwrap();
    assert!(encoded.get("binding").is_none());
    for field in ["session_id", "node_id", "conversation_id"] {
        assert!(encoded.get(field).is_none());
    }
    let pin: PinnedScheduledWorkflow = serde_json::from_value(encoded).unwrap();
    drop(saved);
    drop(original);

    let replacement = fixture(
        directory.path(),
        &Inputs {
            kind: NodeKind::Report,
            ..Inputs::default()
        },
    );
    let edited = json!({"task":"Review again"});
    assert_eq!(
        replacement.prepare(&id(), &edited).unwrap_err(),
        Error::InvalidArguments
    );
    let (updated, effects) =
        rustx_transcript::static_effects::measure(|| reprepare_arguments(&pin, &edited).unwrap());
    assert_no_graph_effects(effects);
    assert_ne!(updated.arguments_digest, pin.arguments_digest);
    let target = fixture(directory.path(), &Inputs::default());
    let rebound = target.reconstruct(&updated, &edited).unwrap();
    assert_eq!(rebound.binding, target.binding);
    assert_eq!(rebound.contract(), &updated);
    assert_eq!(
        updated,
        PinnedScheduledWorkflow {
            arguments_digest: digest(&edited),
            ..pin.clone()
        }
    );
    for invalid in [
        json!({}),
        json!({"task":42}),
        json!({"task":"x".repeat(MAX_SCHEDULED_WORKFLOW_VALUE_BYTES)}),
    ] {
        assert_eq!(
            reprepare_arguments(&pin, &invalid).unwrap_err(),
            Error::InvalidArguments.to_string()
        );
    }
}

#[test]
fn scheduled_workflow_revalidates_effective_timeout_and_role() {
    let directory = tempfile::tempdir().unwrap();
    let first = fixture(directory.path(), &Inputs::default());
    let saved = first.prepare(&id(), &args()).unwrap();
    assert_eq!(
        saved.contract().limits.timeout_seconds.as_millis(),
        3_600_000
    );
    for timeout in [0, 86_400_001] {
        let mut invalid = saved.contract().clone();
        invalid.limits.timeout_seconds = rustx_execution_protocol::Seconds::from_millis(timeout);
        assert_eq!(
            first.reconstruct(&invalid, &args()).unwrap_err(),
            Error::InvalidPolicy
        );
    }
    for timeout in [600_000, 7_200_001] {
        let current = fixture(
            directory.path(),
            &Inputs {
                timeout: Some(rustx_execution_protocol::Seconds::from_millis(timeout)),
                ..Inputs::default()
            },
        );
        let changed = current.prepare(&id(), &args()).unwrap();
        assert_eq!(
            changed.contract().limits.timeout_seconds.as_millis(),
            timeout
        );
        assert_eq!(
            first.reconstruct(changed.contract(), &args()).unwrap_err(),
            Error::ContractChanged
        );
        let role_change = fixture(
            directory.path(),
            &Inputs {
                timeout: Some(rustx_execution_protocol::Seconds::from_millis(timeout)),
                instructions: "A replacement role",
                ..Inputs::default()
            },
        );
        assert_eq!(
            role_change
                .reconstruct(changed.contract(), &args())
                .unwrap_err(),
            Error::ContractChanged
        );
    }
}

#[test]
fn scheduled_workflow_dependency_changes_refuse_reconstruction_without_effects() {
    let directory = tempfile::tempdir().unwrap();
    let first = fixture(directory.path(), &Inputs::default());
    let saved = first.prepare(&id(), &args()).unwrap();
    for input in [
        Inputs {
            description: "Changed definition",
            ..Inputs::default()
        },
        Inputs {
            instructions: "Changed agent instructions",
            ..Inputs::default()
        },
        Inputs {
            endpoint: "http://127.0.0.1:10/v1",
            ..Inputs::default()
        },
    ] {
        let current = fixture(directory.path(), &input);
        let (result, effects) = rustx_transcript::static_effects::measure(|| {
            current.reconstruct(saved.contract(), &args())
        });
        assert_no_graph_effects(effects);
        assert_eq!(result.unwrap_err(), Error::ContractChanged);
    }
    let current = fixture(
        directory.path(),
        &Inputs {
            permitted: false,
            ..Inputs::default()
        },
    );
    assert_eq!(
        current.reconstruct(saved.contract(), &args()).unwrap_err(),
        Error::RootPermissionDenied
    );
    assert_eq!(
        first
            .reconstruct(saved.contract(), &json!({"task":"Changed arguments"}))
            .unwrap_err(),
        Error::ContractChanged
    );
}

#[test]
fn scheduled_workflow_direct_tool_contract_changes_and_metadata_only_admission_are_refused() {
    let directory = tempfile::tempdir().unwrap();
    let first = fixture(
        directory.path(),
        &Inputs {
            kind: NodeKind::Tool,
            ..Inputs::default()
        },
    );
    let saved = first.prepare(&id(), &args()).unwrap();
    let changed = fixture(
        directory.path(),
        &Inputs {
            kind: NodeKind::Tool,
            tool_description: "Changed tool contract",
            ..Inputs::default()
        },
    );
    assert_eq!(
        changed.reconstruct(saved.contract(), &args()).unwrap_err(),
        Error::ContractChanged
    );
    let metadata = fixture(
        directory.path(),
        &Inputs {
            kind: NodeKind::Tool,
            metadata: true,
            ..Inputs::default()
        },
    );
    assert_eq!(
        metadata.prepare(&id(), &args()).unwrap_err(),
        Error::DependencyUnavailable
    );
}

#[test]
fn scheduled_workflow_binding_policy_and_persistence_bounds_are_enforced() {
    let directory = tempfile::tempdir().unwrap();
    let current = fixture(directory.path(), &Inputs::default());
    let saved = current.prepare(&id(), &args()).unwrap();
    let mut changed = saved.contract().clone();
    changed.workspace = directory.path().join("different-workspace");
    assert_eq!(
        current.reconstruct(&changed, &args()).unwrap_err(),
        Error::ContractChanged
    );
    let mut changed = saved.contract().clone();
    changed.limits.steps += 1;
    assert_eq!(
        current.reconstruct(&changed, &args()).unwrap_err(),
        Error::ContractChanged
    );
    assert_eq!(SCHEDULED_WORKFLOW_COMPILER_CONTRACT, 6);
    changed.compiler_contract = 5;
    assert_eq!(
        reprepare_arguments(&changed, &args()).unwrap_err(),
        Error::UnsupportedCompilerContract.to_string()
    );
    assert_eq!(
        current.reconstruct(&changed, &args()).unwrap_err(),
        Error::UnsupportedCompilerContract
    );
    let mut oversized = saved.contract().clone();
    oversized.dependencies = vec![oversized.dependencies[0].clone(); 4000];
    assert_eq!(
        current.reconstruct(&oversized, &args()).unwrap_err(),
        Error::ContractChanged
    );
    assert_eq!(
        current
            .prepare(
                &id(),
                &json!({"task":"x".repeat(MAX_SCHEDULED_WORKFLOW_VALUE_BYTES)})
            )
            .unwrap_err(),
        Error::InvalidArguments
    );
    let other = fixture(directory.path(), &Inputs::default());
    let mut wrong_binding = other.binding.clone();
    wrong_binding.conversation_id = ConversationId::generate();
    assert!(matches!(
        ScheduledWorkflowPreparation::new(wrong_binding, other.resources, other.model),
        Err(Error::BindingMismatch)
    ));
}

#[test]
fn scheduled_workflow_public_endpoint_identities_refuse_embedded_authentication() {
    for endpoint in [
        "http://user:password@example.test/v1",
        "https://example.test/v1?api_key=secret",
        "https://example.test/v1#secret",
    ] {
        assert_eq!(
            endpoint_identity(endpoint).unwrap_err(),
            Error::InvalidEndpoint
        );
    }
}

#[test]
fn scheduled_workflow_source_identity_excludes_native_credential_values() {
    use rustx_declarations::plugins::{
        PluginBindingKey, PluginProvenance, PluginRef, PluginRelease, PluginSourceId,
        PluginSourceScope,
    };
    let source = ToolSourceId::Mcp(crate::runtime::identity::McpServerId::new("source"));
    let mut first = crate::tools::mcp::McpServerBinding {
        credentials: serde_json::from_value(json!({"environment":{"TOKEN":"$SOURCE_TOKEN"}}))
            .unwrap(),
        transport: crate::tools::mcp::McpTransportConfig::Stdio {
            program: "native-server".into(),
            args: Vec::new(),
            cwd: None,
            environment: BTreeMap::new(),
        },
        policy: ToolInvocationPolicy::default(),
        permissions: None,
        selection: None,
        resources: true,
        paused: false,
        tool_permissions: std::collections::BTreeMap::new(),
        plugin: None,
    };
    first
        .credentials
        .capture(crate::credentials::CredentialSnapshot::new([(
            "SOURCE_TOKEN".into(),
            "first-private-value".into(),
        )]));
    let mut rotated = first.clone();
    rotated
        .credentials
        .capture(crate::credentials::CredentialSnapshot::new([(
            "SOURCE_TOKEN".into(),
            "rotated-private-value".into(),
        )]));
    assert_eq!(
        source_identity(&source, &first).unwrap(),
        source_identity(&source, &rotated).unwrap()
    );
    let binding = PluginBindingKey::try_from("release".to_owned()).unwrap();
    let mut package = first.clone();
    package.plugin = Some(crate::tools::mcp::PluginServerOrigin {
        provenance: PluginProvenance {
            binding: binding.clone(),
            reference: PluginRef {
                source: PluginSourceId {
                    scope: PluginSourceScope::User,
                    authority: "test".into(),
                    binding,
                },
                name: "release".into(),
                release: PluginRelease::Version("1.0.0".into()),
                refresh: None,
            },
        },
        cache_key: "original".into(),
        raw_server: "git".into(),
        reference: None,
        retained: None,
    });
    let pinned = source_identity(&source, &package).unwrap();
    package.plugin.as_mut().unwrap().cache_key = "replacement".into();
    assert_ne!(pinned, source_identity(&source, &package).unwrap());
    if let crate::tools::mcp::McpTransportConfig::Stdio { program, .. } = &mut rotated.transport {
        *program = "replacement-server".into();
    }
    assert_ne!(
        source_identity(&source, &first).unwrap(),
        source_identity(&source, &rotated).unwrap()
    );
}

fn assert_no_graph_effects(effects: [usize; 11]) {
    let [
        process,
        connect,
        _adapter_construction,
        session,
        state,
        preparation,
        credentials,
        workflow_run,
        interaction,
        resource_publication,
        authority_mutation,
    ] = effects;
    assert_eq!(
        [
            process,
            connect,
            session,
            state,
            preparation,
            credentials,
            workflow_run,
            interaction,
            resource_publication,
            authority_mutation
        ],
        [0; 10]
    );
}
#[test]
fn scheduled_workflow_model_semantics_are_pinned_without_request_effects() {
    let directory = tempfile::tempdir().unwrap();
    let first = fixture(
        directory.path(),
        &Inputs {
            kind: NodeKind::Model,
            ..Inputs::default()
        },
    );
    let (saved, effects) =
        rustx_transcript::static_effects::measure(|| first.prepare(&id(), &args()).unwrap());
    assert_no_graph_effects(effects);
    assert_eq!(saved.models().len(), 1);
    assert_eq!(saved.contract().limits.model_calls, 1);
    assert!(
        matches!(&saved.contract().dependencies[0], ScheduledWorkflowDependency::Model { path, .. } if path.last().unwrap() == "work")
    );
    let rotated = fixture(
        directory.path(),
        &Inputs {
            kind: NodeKind::Model,
            credential: "rotated-model-secret",
            ..Inputs::default()
        },
    );
    let (prepared, effects) = rustx_transcript::static_effects::measure(|| {
        rotated.reconstruct(saved.contract(), &args()).unwrap()
    });
    assert_no_graph_effects(effects);
    assert!(
        !serde_json::to_string(prepared.contract())
            .unwrap()
            .contains("rotated-model-secret")
    );
    let changed = fixture(
        directory.path(),
        &Inputs {
            kind: NodeKind::Model,
            endpoint: "http://127.0.0.1:10/v1",
            ..Inputs::default()
        },
    );
    let (result, effects) = rustx_transcript::static_effects::measure(|| {
        changed.reconstruct(saved.contract(), &args())
    });
    assert_no_graph_effects(effects);
    assert_eq!(result.unwrap_err(), Error::ContractChanged);
    let mut tampered = saved.contract().clone();
    tampered.limits.model_calls = 2;
    assert_eq!(
        first.reconstruct(&tampered, &args()).unwrap_err(),
        Error::ContractChanged
    );
}

#[test]
fn scheduled_workflow_sibling_loops_keep_distinct_static_dependency_paths() {
    let directory = tempfile::tempdir().unwrap();
    for kind in [NodeKind::Tool, NodeKind::Agent, NodeKind::Model] {
        let current = fixture(
            directory.path(),
            &Inputs {
                kind,
                nested: true,
                ..Inputs::default()
            },
        );
        let (saved, effects) =
            rustx_transcript::static_effects::measure(|| current.prepare(&id(), &args()).unwrap());
        assert_no_graph_effects(effects);
        assert_eq!(saved.contract().dependencies.len(), 2);
        let paths = saved
            .contract()
            .dependencies
            .iter()
            .map(|dependency| match dependency {
                ScheduledWorkflowDependency::Tool { path, .. }
                | ScheduledWorkflowDependency::Agent { path, .. }
                | ScheduledWorkflowDependency::Model { path, .. } => path,
            })
            .collect::<Vec<_>>();
        assert_ne!(paths[0], paths[1]);
        assert!(paths[0].contains(&"alpha".to_owned()));
        assert!(paths[1].contains(&"beta".to_owned()));
        for path in paths {
            assert!(path.contains(&"repeat".to_owned()));
        }
        let (_, effects) = rustx_transcript::static_effects::measure(|| {
            current.reconstruct(saved.contract(), &args()).unwrap()
        });
        assert_no_graph_effects(effects);
    }
}

mod durable;
mod manual;
#[cfg(unix)]
mod uncertain;

#[test]
fn scheduler85_review_reconstruction_pins_agent_primary_and_summary_wire_models() {
    let directory = tempfile::tempdir().unwrap();
    let saved = fixture(directory.path(), &Inputs::default())
        .prepare(&id(), &args())
        .unwrap();
    for changed in [
        Inputs {
            wire_model: "changed-primary",
            ..Inputs::default()
        },
        Inputs {
            summary_wire_model: "changed-summary",
            ..Inputs::default()
        },
    ] {
        assert_eq!(
            fixture(directory.path(), &changed)
                .reconstruct(saved.contract(), &args())
                .unwrap_err(),
            Error::ContractChanged
        );
    }
    fixture(
        directory.path(),
        &Inputs {
            credential: "rotated",
            ..Inputs::default()
        },
    )
    .reconstruct(saved.contract(), &args())
    .unwrap();
}

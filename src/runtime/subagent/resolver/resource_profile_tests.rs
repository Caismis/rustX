use std::collections::BTreeMap;

use super::tests::{catalog, frozen_spec, role_with};
use super::{FrozenAgentComposition, ResolvedSubagentSpec};
use crate::runtime::agent_profile::{AgentProfileAuthority, AgentScope, resolve_agent_profile};
use crate::runtime::identity::McpServerId;
use crate::tools::mcp::{McpServerBinding, McpTransportConfig, source_server_id};
use rustx_declarations::capabilities::selection::{
    CodeMode, RouteStatus, SourceExposure, SourcePolicyDocument, SourceToolSelection,
    ToolSelectionDocument,
};
use rustx_transcript::tools::types::{ToolExecutionPolicy, ToolInvocationPolicy};
use {
    rustx_declarations::capabilities::availability::CapabilitySourceState,
    rustx_declarations::capabilities::source::ToolSourceId,
};

fn sources() -> [ToolSourceId; 2] {
    [
        ToolSourceId::Mcp(McpServerId::new("documents")),
        ToolSourceId::ManagedPython("reports".into()),
    ]
}

pub(super) fn binding(source: &ToolSourceId) -> McpServerBinding {
    McpServerBinding {
        credentials: serde_json::from_value(serde_json::json!({
            "environment": { "API_KEY": "$SOURCE_KEY" }
        }))
        .expect("source credential references"),
        transport: match source {
            ToolSourceId::Mcp(_) => McpTransportConfig::StreamableHttp {
                endpoint: "https://example.invalid/resources".into(),
                headers: BTreeMap::new(),
            },
            ToolSourceId::ManagedPython(_) => McpTransportConfig::Stdio {
                program: "python-resource-server".into(),
                args: Vec::new(),
                cwd: None,
                environment: BTreeMap::new(),
            },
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

fn source_spec(
    source: &ToolSourceId,
    binding: McpServerBinding,
    tools: ToolSelectionDocument,
    state: CapabilitySourceState,
) -> ResolvedSubagentSpec {
    let available = catalog(Vec::new()).with_resource_sources([source.clone()].into());
    let availability = [(source.clone(), state)].into();
    let skills = crate::skills::SkillSnapshot::default();
    let definition = role_with(tools, crate::extensions::NativeAgentExtensions::none());
    let profile = resolve_agent_profile(
        definition.profile(),
        &AgentProfileAuthority {
            tools: &available,
            availability: &availability,
            skills: &skills,
            workflows: &BTreeMap::new(),
            scope: AgentScope::OneShotChild,
        },
    );
    let configured = [(source_server_id(source), binding)].into();
    let frozen = FrozenAgentComposition::freeze(&definition, &profile, &skills, &configured)
        .expect("freeze");
    let spec = ResolvedSubagentSpec {
        selection: frozen.selection,
        agent: definition.name().clone(),
        definition_digest: definition.digest().clone(),
        tools: frozen.tools,
        resource_sources: frozen.resource_sources,
        skills: frozen.skills,
        materialization: frozen.materialization,
        extensions: frozen.extensions,
        ..frozen_spec()
    };
    assert_eq!(
        spec.tools,
        [] as [crate::runtime::subagent::resolver::ResolvedSubagentTool; 0]
    );
    assert_eq!(spec.child_profile().routes, profile.routes);
    assert_eq!(spec.child_profile().tool_selection, profile.tool_selection);
    spec
}

fn resource_only_spec(source: &ToolSourceId, binding: McpServerBinding) -> ResolvedSubagentSpec {
    let tools = ToolSelectionDocument {
        sources: [(source.clone(), SourcePolicyDocument::DIRECT_ALL)].into(),
        ..Default::default()
    };
    let spec = source_spec(source, binding, tools, CapabilitySourceState::Ready);
    assert_eq!(spec.resource_sources, [source.clone()].into());
    assert_eq!(spec.materialization.sources.len(), 1);
    spec
}

#[test]
fn pending_bindings_follow_only_the_admitted_script_grant() {
    let [source, _] = sources();
    let mut tools = ToolSelectionDocument {
        sources: [(
            source.clone(),
            SourcePolicyDocument {
                exposure: SourceExposure::CodeMode,
                selection: SourceToolSelection::exact(vec!["fetch".into()]).unwrap(),
                resources: None,
                resume_code_mode: false,
                resume_code_tools: std::collections::BTreeSet::new(),
                tool_exposure: BTreeMap::new(),
            },
        )]
        .into(),
        ..Default::default()
    };
    let freeze = |tools| {
        source_spec(
            &source,
            binding(&source),
            tools,
            CapabilitySourceState::Unprepared,
        )
    };
    let pending = freeze(tools.clone());
    assert_eq!(
        pending.selection.routes.sources[&source].script,
        RouteStatus::Pending
    );
    assert_eq!(
        pending.materialization.sources,
        [(source.clone(), binding(&source))].into()
    );
    assert!(pending.resource_sources.is_empty());
    let restored: ResolvedSubagentSpec =
        serde_json::from_slice(&serde_json::to_vec(&pending).unwrap()).unwrap();
    assert_eq!(restored, pending);
    tools.mode = CodeMode::Direct;
    assert!(freeze(tools.clone()).materialization.is_empty());
    tools.mode = CodeMode::Hybrid;
    tools.sources.get_mut(&source).unwrap().exposure = SourceExposure::Disabled;
    assert!(freeze(tools).materialization.is_empty());
}

#[test]
fn lazy_profile_identifies_only_applicable_permissions_and_execution_policy() {
    use rustx_declarations::runtime::permission::resource::{
        ResourcePermissionSet, ResourcePermissionValue,
    };
    let [source, _] = sources();
    let deny = ResourcePermissionSet {
        plan: ResourcePermissionValue::Deny,
        ..Default::default()
    };
    for selection in [
        SourceToolSelection::All,
        SourceToolSelection::exact(vec!["fetch".into(), "hidden".into()]).unwrap(),
    ] {
        let all = selection == SourceToolSelection::All;
        let tools = ToolSelectionDocument {
            sources: [(
                source.clone(),
                SourcePolicyDocument {
                    exposure: SourceExposure::CodeMode,
                    selection,
                    resources: None,
                    resume_code_mode: false,
                    resume_code_tools: std::collections::BTreeSet::new(),
                    tool_exposure: [("hidden".into(), SourceExposure::Disabled)].into(),
                },
            )]
            .into(),
            ..Default::default()
        };
        let digest = |binding| {
            source_spec(
                &source,
                binding,
                tools.clone(),
                CapabilitySourceState::Unprepared,
            )
            .profile_digest()
        };
        let mut configured = binding(&source);
        let base = digest(configured.clone());
        configured.tool_permissions.insert("hidden".into(), deny);
        assert_eq!(digest(configured.clone()), base);
        configured.tool_permissions.insert("fetch".into(), deny);
        assert_ne!(digest(configured.clone()), base);
        configured
            .tool_permissions
            .insert("fetch".into(), ResourcePermissionSet::default());
        configured.permissions = Some(deny);
        assert_eq!(digest(configured) != base, all);
        let mut background = binding(&source);
        background.policy = ToolInvocationPolicy::new(ToolExecutionPolicy::BackgroundOnly);
        assert_ne!(digest(background), base);
    }
}

#[test]
fn resource_only_child_profile_digest_includes_frozen_execution_policy() {
    for source in sources() {
        let foreground = resource_only_spec(&source, binding(&source));
        let mut background_binding = binding(&source);
        background_binding.policy = ToolInvocationPolicy::new(ToolExecutionPolicy::BackgroundOnly);
        let background = resource_only_spec(&source, background_binding);
        assert_ne!(
            foreground.profile_digest(),
            background.profile_digest(),
            "resource execution policy changes the effective profile for {source}"
        );
    }
}

#[test]
fn resource_only_child_profile_digest_excludes_physical_binding_and_tool_scheduling() {
    type BindingMutation = fn(&mut McpServerBinding);
    let mutations: [(&str, BindingMutation); 3] = [
        ("transport", |binding| match &mut binding.transport {
            McpTransportConfig::PluginPython | McpTransportConfig::ManagedPython { .. } => {
                unreachable!("configured fixture")
            }
            McpTransportConfig::StreamableHttp { endpoint, .. } => {
                *endpoint = "https://relocated.invalid/resources".into();
            }
            McpTransportConfig::Stdio { program, .. } => {
                *program = "/relocated/python-resource-server".into();
            }
        }),
        ("credential references", |binding| {
            binding.credentials.environment.insert(
                "API_KEY".into(),
                serde_json::from_value(serde_json::json!("$ROTATED_SOURCE_KEY"))
                    .expect("credential reference"),
            );
        }),
        ("captured credentials", |binding| {
            binding
                .credentials
                .capture(crate::credentials::CredentialSnapshot::new([(
                    "SOURCE_KEY".into(),
                    "test-only-rotated-secret".into(),
                )]));
        }),
    ];
    for source in sources() {
        let original_binding = binding(&source);
        let base = resource_only_spec(&source, original_binding.clone());
        for (field, mutate) in mutations {
            let mut changed_binding = original_binding.clone();
            mutate(&mut changed_binding);
            assert_ne!(changed_binding, original_binding, "{field} really changed");
            let changed = resource_only_spec(&source, changed_binding);
            assert_eq!(
                changed.profile_digest(),
                base.profile_digest(),
                "{field} does not affect resource behavior for {source}"
            );
        }
    }
}

#[test]
fn resource_only_child_profile_digest_survives_frozen_spec_serde_roundtrip() {
    for source in sources() {
        let original = resource_only_spec(&source, binding(&source));
        let encoded = serde_json::to_vec(&original).expect("encode frozen child");
        let restored: ResolvedSubagentSpec =
            serde_json::from_slice(&encoded).expect("decode frozen child");
        assert_eq!(restored, original);
        assert_eq!(restored.profile_digest(), original.profile_digest());
    }
}

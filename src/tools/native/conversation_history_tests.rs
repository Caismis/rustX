use std::collections::BTreeMap;

use crate::capabilities::selection::{
    BUILTIN_TOOL_NAMES, CodeMode, RouteStatus, SourceExposure, ToolOwner, ToolSelectionDocument,
};
use crate::capabilities::{AgentActivation, AvailableToolCatalog, CapabilityAvailability};
use crate::runtime::agent_profile::{
    AgentProfile, AgentProfileAuthority, AgentScope, AgentSkillSelection, resolve_agent_profile,
};
use crate::runtime::identity::ToolId;
use crate::runtime::permission::{
    BuiltinToolKind, ClassificationHints, ElevationReason, ExecutionPermissionMode,
    PermissionDecisionKind, PermissionFacts, ResourcePermissionValue, classify_tool_kind,
    evaluate_permission, supports_elevation,
};
use crate::runtime::subagent::AgentCatalog;
use crate::skills::SkillSnapshot;
use crate::tools::executor::{ToolRegistry, ToolRegistryError};
use crate::tools::native::{
    CONVERSATION_HISTORY_TOOL_NAMES, NativeToolPolicies, register_subagent_child_tools,
    subagent_child_definition,
};
use crate::tools::types::{TerminalPolicy, ToolDefinition, ToolInvocationPolicy, ToolOrigin};

use super::{READ_TOOL_ID, READ_TOOL_NAME, SEARCH_TOOL_ID, SEARCH_TOOL_NAME, read_guidance_hint};

fn native_catalog() -> AvailableToolCatalog {
    AvailableToolCatalog::metadata(
        crate::tools::native::definitions(NativeToolPolicies::default(), &AgentCatalog::empty())
            .into_iter()
            .map(|(definition, _)| definition),
    )
}

fn profile_with_mode(mode: CodeMode) -> AgentProfile {
    AgentProfile {
        description: "test".to_owned(),
        instructions: "instructions".to_owned(),
        model: None,
        tools: ToolSelectionDocument {
            mode,
            native: BUILTIN_TOOL_NAMES
                .into_iter()
                .map(|name| (name.to_owned(), SourceExposure::Direct))
                .collect(),
            sources: BTreeMap::new(),
        },
        skills: AgentSkillSelection::default(),
        extensions: crate::extensions::NativeAgentExtensions::none(),
        hooks: BTreeMap::new(),
        inherit_project_instructions: true,
        permissions: None,
    }
}

#[test]
fn recall_tools_classify_as_native_read_without_elevation() {
    let defs: Vec<ToolDefinition> =
        crate::tools::native::definitions(NativeToolPolicies::default(), &AgentCatalog::empty())
            .into_iter()
            .map(|(definition, _)| definition)
            .filter(|definition| {
                CONVERSATION_HISTORY_TOOL_NAMES.contains(&definition.name.as_str())
            })
            .collect();
    assert_eq!(defs.len(), 2);

    let hints = ClassificationHints {
        workspace_root: None,
        mutation_target: None,
        bash_command: None,
        goal_action: None,
    };
    for def in defs {
        let (kind, bash) = classify_tool_kind(&def.id, &def.name, &def.origin, &hints);
        assert_eq!(kind, BuiltinToolKind::NativeRead, "{}", def.name);
        assert!(bash.is_none());
        assert!(!supports_elevation(&def), "{}", def.name);
        assert!(def.input_schema.get("properties").is_some());

        for mode in [
            ExecutionPermissionMode::Plan,
            ExecutionPermissionMode::Automatic,
            ExecutionPermissionMode::FullAccess,
        ] {
            let allow = evaluate_permission(&PermissionFacts {
                mode,
                kind,
                resource: ResourcePermissionValue::Default,
                elevation_reason: None,
                bash: None,
            });
            assert_eq!(
                allow.kind,
                PermissionDecisionKind::Allow,
                "{} in {mode:?}",
                def.name
            );

            let deny = evaluate_permission(&PermissionFacts {
                mode,
                kind,
                resource: ResourcePermissionValue::Deny,
                elevation_reason: ElevationReason::new("attempt override"),
                bash: None,
            });
            assert_eq!(
                deny.kind,
                PermissionDecisionKind::Deny,
                "{} hard deny in {mode:?}",
                def.name
            );
        }
    }
}

#[test]
fn recall_tools_route_for_root_modes_and_block_one_shot_children() {
    let catalog = native_catalog();
    let availability = CapabilityAvailability::new();
    let skills = SkillSnapshot::new(Vec::new());
    let workflows = BTreeMap::new();

    for (mode, expected_direct, expected_script) in [
        (
            CodeMode::Direct,
            RouteStatus::Allowed,
            RouteStatus::CodeModeOff,
        ),
        (
            CodeMode::Hybrid,
            RouteStatus::ScriptOnly,
            RouteStatus::Allowed,
        ),
        (
            CodeMode::CodeOnly,
            RouteStatus::HiddenByOnly,
            RouteStatus::Allowed,
        ),
    ] {
        let root = resolve_agent_profile(
            &profile_with_mode(mode),
            &AgentProfileAuthority {
                tools: &catalog,
                availability: &availability,
                skills: &skills,
                workflows: &workflows,
                scope: AgentScope::Root,
            },
        );
        for name in CONVERSATION_HISTORY_TOOL_NAMES {
            let route = root.routes.native[name];
            assert_eq!(route.owner, ToolOwner::Builtin);
            assert_eq!(route.direct, expected_direct, "{name} direct in {mode:?}");
            assert_eq!(route.script, expected_script, "{name} script in {mode:?}");
        }

        let child = resolve_agent_profile(
            &profile_with_mode(mode),
            &AgentProfileAuthority {
                tools: &catalog,
                availability: &availability,
                skills: &skills,
                workflows: &workflows,
                scope: AgentScope::OneShotChild,
            },
        );
        for name in CONVERSATION_HISTORY_TOOL_NAMES {
            let route = child.routes.native[name];
            assert_eq!(
                route.direct,
                RouteStatus::OutOfScope,
                "{name} child direct in {mode:?}"
            );
            assert_eq!(
                route.script,
                RouteStatus::OutOfScope,
                "{name} child script in {mode:?}"
            );
        }
    }
}

#[test]
fn inspect_profile_and_select_definitions_expose_recall_tools_by_mode() {
    let defs: Vec<ToolDefinition> =
        crate::tools::native::definitions(NativeToolPolicies::default(), &AgentCatalog::empty())
            .into_iter()
            .map(|(definition, _)| definition)
            .collect();
    let refs: Vec<&ToolDefinition> = defs.iter().collect();

    for (mode, expect_direct, expect_script) in [
        (
            CodeMode::Direct,
            RouteStatus::Allowed,
            RouteStatus::CodeModeOff,
        ),
        (
            CodeMode::Hybrid,
            RouteStatus::ScriptOnly,
            RouteStatus::Allowed,
        ),
        (
            CodeMode::CodeOnly,
            RouteStatus::HiddenByOnly,
            RouteStatus::Allowed,
        ),
    ] {
        let mut policy = AgentActivation::default();
        policy.profile.tools.mode = mode;
        let resolved = crate::capabilities::inspect_profile(
            &refs,
            &policy,
            &SkillSnapshot::new(Vec::new()),
            &CapabilityAvailability::new(),
        )
        .expect("inspect profile");
        let direct = crate::capabilities::select_definitions(
            &refs,
            &policy,
            &SkillSnapshot::new(Vec::new()),
            &CapabilityAvailability::new(),
        )
        .expect("select definitions");
        for name in CONVERSATION_HISTORY_TOOL_NAMES {
            let route = resolved.routes.native[name];
            assert_eq!(route.direct, expect_direct, "{name} direct in {mode:?}");
            assert_eq!(route.script, expect_script, "{name} script in {mode:?}");
            assert_eq!(
                direct.iter().any(|def| def.name == name),
                mode == CodeMode::Direct,
                "{name} direct list in {mode:?}"
            );
        }
    }
}

#[test]
fn recall_tools_are_absent_from_subagent_child_plane() {
    for (id, name) in [
        (READ_TOOL_ID, READ_TOOL_NAME),
        (SEARCH_TOOL_ID, SEARCH_TOOL_NAME),
    ] {
        assert!(subagent_child_definition(name, ToolInvocationPolicy::default()).is_none());
        let tampered = ToolDefinition {
            id: ToolId::new(id),
            name: name.to_owned(),
            origin: ToolOrigin::Builtin,
            ..subagent_child_definition("read", ToolInvocationPolicy::default()).expect("read")
        };
        let mut registry = ToolRegistry::new();
        let error = register_subagent_child_tools(&mut registry, &[tampered], TerminalPolicy::Off)
            .expect_err("child plane must reject history recall tools");
        assert!(matches!(error, ToolRegistryError::InvalidIdentity(_)));
    }
}

#[test]
fn guidance_hint_matches_route_exposure() {
    let direct = read_guidance_hint(SourceExposure::Direct);
    assert!(direct.contains("conversation_read") && !direct.contains("tools.conversation_read"));
    let code = read_guidance_hint(SourceExposure::CodeMode);
    assert!(code.contains("tools.conversation_read") && code.contains("codemode"));
    let disabled = read_guidance_hint(SourceExposure::Disabled);
    assert!(disabled.contains("disabled"));
}

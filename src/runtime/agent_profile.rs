//! One Agent semantic model and resolution boundary. Selection never grants
//! discovery, source materialization, host policy, or physical launch authority.
use std::collections::{BTreeMap, BTreeSet};

use crate::extensions::NativeAgentExtensions;
use crate::model::session::SessionModelConfig;
use crate::skills::SkillSnapshot;
use rustx_events::runtime::subagent::SubagentName;
use rustx_transcript::runtime::workflow::WorkflowId;
use rustx_transcript::tools::types::{TerminalPolicy, ToolDefinition, ToolOrigin};
use {
    crate::capabilities::AvailableToolCatalog,
    rustx_declarations::capabilities::availability::CapabilityAvailability,
};
use {
    crate::capabilities::selection,
    crate::capabilities::selection::ToolSelectionError,
    rustx_declarations::capabilities::selection::{
        BUILTIN_TOOL_NAMES, RouteStatus, SourceExposure, ToolOwner, ToolRoute, ToolRouteProjection,
        ToolSelectionDocument,
    },
};

/// Prompt visibility within a frozen Skill catalog; never filesystem authority.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AgentSkillSelection {
    All,
    #[serde(untagged)]
    Exact(Vec<String>),
}
impl Default for AgentSkillSelection {
    fn default() -> Self {
        Self::Exact(Vec::new())
    }
}
impl AgentSkillSelection {
    pub(crate) fn selects_package(&self, package: &crate::skills::SkillPackage) -> bool {
        !package.disable_model_invocation()
            && match self {
                Self::All => package.enabled_by_default(),
                Self::Exact(names) => names.iter().any(|name| name == package.name()),
            }
    }

    #[must_use]
    pub fn names(&self) -> &[String] {
        match self {
            Self::All => &[],
            Self::Exact(names) => names,
        }
    }
    pub fn names_mut(&mut self) -> Option<&mut Vec<String>> {
        match self {
            Self::All => None,
            Self::Exact(names) => Some(names),
        }
    }
    #[must_use]
    pub const fn polarity(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Exact(_) => "exact",
        }
    }
}

/// Complete typed selected intent, independent of root versus named ownership.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentProfile {
    pub description: String,
    pub instructions: String,
    pub model: Option<SessionModelConfig>,
    pub tools: ToolSelectionDocument,
    pub skills: AgentSkillSelection,
    pub extensions: NativeAgentExtensions,
    pub hooks: BTreeMap<String, String>,
    pub inherit_project_instructions: bool,
    /// Source-default three-mode permission object for Agent control tools.
    pub permissions:
        Option<rustx_declarations::runtime::permission::resource::ResourcePermissionSet>,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AgentScope {
    #[default]
    Root,
    OneShotChild,
}

/// Only immutable admitted facts enter resolution. No mutable source owners.
pub struct AgentProfileAuthority<'a> {
    pub tools: &'a AvailableToolCatalog,
    pub availability: &'a CapabilityAvailability,
    pub skills: &'a SkillSnapshot,
    pub workflows:
        &'a BTreeMap<WorkflowId, rustx_declarations::capabilities::selection::ToolExposure>,
    pub scope: AgentScope,
}

/// Typed native facts retained with the generation, never emitted per model turn.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum AgentProfileDiagnostic {
    /// A selected direct Tool excluded by the explicit host launch restriction.
    HostToolSuppressed {
        id: crate::runtime::identity::ToolId,
        name: String,
        source: Option<rustx_declarations::capabilities::source::ToolSourceId>,
    },
    Tool(ToolSelectionError),
    SkillUnavailable {
        name: String,
    },
    AgentUnavailable {
        name: SubagentName,
    },
    ScopeUnsupported {
        capability: ScopeCapability,
    },
}
/// Closed scope-ineligible capability identities, requiring no string parsing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "identity", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum ScopeCapability {
    Goal,
    Scheduler,
    BuiltinTool(crate::runtime::identity::ToolId),
}
impl ScopeCapability {
    fn key(&self) -> String {
        match self {
            Self::Goal => "extension:goal".into(),
            Self::Scheduler => "extension:scheduler".into(),
            Self::BuiltinTool(id) => format!("builtin:{id}"),
        }
    }
}
impl AgentProfileDiagnostic {
    pub(crate) const fn blocks_delegation(&self) -> bool {
        !matches!(self, Self::Tool(_) | Self::HostToolSuppressed { .. })
    }

    pub(crate) fn redacted(&self) -> Self {
        match self {
            Self::Tool(reason) => Self::Tool(reason.redacted()),
            fact => fact.clone(),
        }
    }
    pub(crate) fn key(&self) -> (u8, String) {
        match self {
            Self::HostToolSuppressed { id, .. } => (8, id.to_string()),
            Self::Tool(ToolSelectionError::UnknownCapability { selector }) => (0, selector.clone()),
            Self::Tool(ToolSelectionError::SourceUnavailable { selector, .. }) => {
                (1, selector.clone())
            }
            Self::Tool(ToolSelectionError::ExactToolAbsent { source, name }) => {
                (2, format!("{source}/{name}"))
            }
            Self::SkillUnavailable { name } => (3, name.clone()),
            Self::AgentUnavailable { name } => (5, name.to_string()),
            Self::ScopeUnsupported { capability } => (7, capability.key()),
        }
    }
}

/// Finite semantic decision. Source bindings and frozen
/// child model invocation remain owned by `ResolvedSubagentSpec`.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedAgentProfile {
    pub terminal: TerminalPolicy,
    pub description: String,
    pub instructions: String,
    pub model: Option<SessionModelConfig>,
    pub tools: Vec<ToolDefinition>,
    /// Source-wide Resources authority intersected with validated capability
    /// facts. Exact Tool selection never grants this independent authority.
    pub resource_sources: BTreeSet<rustx_declarations::capabilities::source::ToolSourceId>,
    /// Frozen typed selection intent, including ready sources publishing no Tools.
    pub tool_selection: ToolSelectionDocument,
    pub routes: ToolRouteProjection,
    pub skills: Vec<String>,
    pub extensions: NativeAgentExtensions,
    pub agents: BTreeSet<SubagentName>,
    pub workflows: BTreeSet<WorkflowId>,
    pub hooks: BTreeMap<String, String>,
    pub inherit_project_instructions: bool,
    pub diagnostics: Vec<AgentProfileDiagnostic>,
}

/// Selection facts that cross a child boundary beside its executable composition.
/// These retain authoring intent and suppression, never a second executable set.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenAgentSelection {
    pub terminal: TerminalPolicy,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hooks: BTreeMap<String, String>,
    pub tools: ToolSelectionDocument,
    pub routes: ToolRouteProjection,
    pub diagnostics: Vec<AgentProfileDiagnostic>,
}

impl ResolvedAgentProfile {
    pub(crate) fn with_root_agents(
        mut self,
        selected: &[SubagentName],
        admitted: &BTreeSet<SubagentName>,
    ) -> Self {
        for name in selected {
            if admitted.contains(name) {
                self.agents.insert(name.clone());
            } else {
                self.diagnostics
                    .push(AgentProfileDiagnostic::AgentUnavailable { name: name.clone() });
            }
        }
        compose_supervision(
            &mut self.routes,
            &self.tool_selection,
            AgentScope::Root,
            !self.agents.is_empty(),
        );
        self.diagnostics.sort_by_key(AgentProfileDiagnostic::key);
        self.diagnostics.dedup();
        self
    }

    pub(crate) fn retain_supervision(mut self, jobs: bool, delegates: bool) -> Self {
        if jobs || delegates {
            let (controls, supervision) =
                supervision_routes(true, &self.tool_selection, AgentScope::Root, delegates);
            for (name, route) in &mut self.routes.native {
                if route.owner == ToolOwner::Jobs {
                    *route = supervision;
                } else if delegates && crate::tools::native::is_agent_supervision(name) {
                    *route = controls;
                }
            }
        }
        self
    }

    pub(crate) fn frozen_selection(&self) -> FrozenAgentSelection {
        FrozenAgentSelection {
            terminal: self.terminal,
            hooks: self.hooks.clone(),
            tools: self.tool_selection.clone(),
            routes: self.routes.clone(),
            diagnostics: self
                .diagnostics
                .iter()
                .map(AgentProfileDiagnostic::redacted)
                .collect(),
        }
    }
}

pub(crate) fn is_profile_composed(definition: &ToolDefinition) -> bool {
    definition.origin == ToolOrigin::Builtin
        && (crate::tools::native::is_agent_control(&definition.name)
            || crate::tools::native::CONVERSATION_HISTORY_TOOL_NAMES
                .contains(&definition.name.as_str())
            || crate::tools::native::jobs::NAMES.contains(&definition.name.as_str())
            || crate::capabilities::extension_provided_tool(&definition.name).is_some()
            || crate::tools::mcp::is_resource_tool(&definition.name)
            || definition.name == crate::tools::code_mode::NAME
            || definition
                .id
                .as_str()
                .starts_with(rustx_transcript::runtime::workflow::WORKFLOW_TOOL_ID_PREFIX))
}

fn select_skills(
    selection: &AgentSkillSelection,
    catalog: &SkillSnapshot,
    diagnostics: &mut Vec<AgentProfileDiagnostic>,
) -> BTreeSet<String> {
    let eligible = catalog.catalog_entries();
    let mut skills = BTreeSet::new();
    match selection {
        AgentSkillSelection::Exact(names) => {
            for name in names {
                if eligible.iter().any(|entry| entry.name == *name) {
                    skills.insert(name.clone());
                } else {
                    diagnostics
                        .push(AgentProfileDiagnostic::SkillUnavailable { name: name.clone() });
                }
            }
        }
        AgentSkillSelection::All => {
            skills.extend(
                catalog
                    .packages()
                    .iter()
                    .filter(|package| selection.selects_package(package))
                    .map(|package| package.name().to_owned()),
            );
        }
    }
    skills
}

fn terminal_policy(
    routes: &ToolRouteProjection,
    tools: &ToolSelectionDocument,
    scope: AgentScope,
) -> TerminalPolicy {
    if !routes
        .native
        .get("bash")
        .is_some_and(|route| route.reachable())
    {
        return TerminalPolicy::Off;
    }
    let background = match tools.native.get("background") {
        None => scope == AgentScope::Root,
        Some(_) => tools
            .native_route("background", ToolOwner::Jobs)
            .reachable(),
    };
    if background {
        TerminalPolicy::Background
    } else {
        TerminalPolicy::Foreground
    }
}

pub(crate) fn supervision_routes(
    background: bool,
    tools: &ToolSelectionDocument,
    scope: AgentScope,
    agents: bool,
) -> (ToolRoute, ToolRoute) {
    let group = |owner, enabled| {
        if enabled {
            ToolRoute::project(
                owner,
                None,
                selection::automatic(tools.mode).into(),
                tools.mode,
            )
        } else {
            ToolRoute::blocked(owner, None, RouteStatus::MissingDependency)
        }
    };
    let controls = if scope == AgentScope::Root {
        group(ToolOwner::Agents, agents)
    } else {
        ToolRoute::blocked(ToolOwner::Agents, None, RouteStatus::OutOfScope)
    };
    let supervision = group(ToolOwner::Jobs, background || controls.reachable());
    (controls, supervision)
}

fn compose_supervision(
    routes: &mut ToolRouteProjection,
    tools: &ToolSelectionDocument,
    scope: AgentScope,
    agents: bool,
) {
    use crate::tools::native::{AGENT_CONTROL_TOOL_NAMES, jobs};
    let background = terminal_policy(routes, tools, scope) == TerminalPolicy::Background;
    let (controls, supervision) = supervision_routes(background, tools, scope, agents);
    for name in jobs::NAMES {
        routes.native.insert(name.into(), supervision);
    }
    for name in AGENT_CONTROL_TOOL_NAMES {
        routes.native.insert(name.into(), controls);
    }
}

fn compose_groups(
    routes: &mut ToolRouteProjection,
    selection: &ToolSelectionDocument,
    scope: AgentScope,
) {
    use crate::tools::native::{
        CONVERSATION_HISTORY_TOOL_NAMES, GOAL_TOOL_NAMES, SCHEDULE_TOOL_NAMES, TODO_TOOL_NAME,
    };
    let mode = selection.mode;
    let history_route = if scope == AgentScope::Root {
        ToolRoute::project(
            ToolOwner::Builtin,
            None,
            selection::automatic(mode).into(),
            mode,
        )
    } else {
        ToolRoute::blocked(ToolOwner::Builtin, None, RouteStatus::OutOfScope)
    };
    for name in CONVERSATION_HISTORY_TOOL_NAMES {
        routes.native.insert(name.to_owned(), history_route);
    }
    for (key, owner, names) in [
        ("todo", ToolOwner::Todo, &[TODO_TOOL_NAME][..]),
        ("goal", ToolOwner::Goal, &GOAL_TOOL_NAMES[..]),
        ("scheduler", ToolOwner::Scheduler, &SCHEDULE_TOOL_NAMES[..]),
    ] {
        let mut route = selection.native_route(key, owner);
        if scope != AgentScope::Root && owner != ToolOwner::Todo {
            route = ToolRoute::blocked(owner, route.configured, RouteStatus::OutOfScope);
        }
        for name in names {
            routes.native.insert((*name).to_owned(), route);
        }
    }
    compose_supervision(routes, selection, scope, false);
    let resources = routes
        .sources
        .values()
        .map(|source| source.resources)
        .max_by_key(|route| {
            (
                route.direct == RouteStatus::Allowed,
                route.script == RouteStatus::Allowed,
                route.direct == RouteStatus::CodeModeOff,
            )
        })
        .unwrap_or_else(|| {
            ToolRoute::blocked(
                ToolOwner::McpResources,
                None,
                RouteStatus::MissingDependency,
            )
        });
    for name in crate::tools::mcp::RESOURCE_TOOL_NAMES {
        routes.native.insert(name.into(), resources);
    }
    routes.native.insert(
        crate::tools::code_mode::NAME.into(),
        ToolRoute::project(ToolOwner::CodeMode, None, SourceExposure::Direct, mode),
    );
}

fn project_tools(
    profile: &AgentProfile,
    authority: &AgentProfileAuthority<'_>,
    diagnostics: &mut Vec<AgentProfileDiagnostic>,
) -> ToolRouteProjection {
    let mut routes = ToolRouteProjection::default();
    let selection = &profile.tools;
    let mode = selection.mode;
    for name in BUILTIN_TOOL_NAMES {
        let mut route = selection.native_route(name, ToolOwner::Builtin);
        if matches!(name, "ask_user_question" | "present") {
            if name == "ask_user_question" && authority.scope == AgentScope::OneShotChild {
                route = ToolRoute::blocked(
                    ToolOwner::Builtin,
                    route.configured,
                    RouteStatus::OutOfScope,
                );
            } else if route.script == RouteStatus::Allowed {
                route.script = RouteStatus::OutOfScope;
            }
        }
        if route.reachable()
            && !authority.tools.definition_refs().any(|tool| {
                tool.origin == ToolOrigin::Builtin
                    && tool.name == name
                    && !is_profile_composed(tool)
            })
        {
            route = ToolRoute::blocked(
                ToolOwner::Builtin,
                route.configured,
                RouteStatus::Unresolved,
            );
            diagnostics.push(AgentProfileDiagnostic::Tool(
                ToolSelectionError::UnknownCapability {
                    selector: format!("builtin:{name}"),
                },
            ));
        }
        routes.native.insert(name.to_owned(), route);
    }
    for tool in authority
        .tools
        .definition_refs()
        .filter(|tool| matches!(tool.origin, ToolOrigin::Host { .. }))
    {
        let route = if authority.scope == AgentScope::Root {
            ToolRoute::project(
                ToolOwner::Hosted,
                None,
                selection::automatic(mode).into(),
                mode,
            )
        } else {
            ToolRoute::blocked(ToolOwner::Hosted, None, RouteStatus::OutOfScope)
        };
        routes.registered.insert(tool.id.clone(), route);
    }
    let mut errors = Vec::new();
    for source in selection.sources.keys() {
        let projection = selection::project_source(
            source,
            selection,
            authority.tools,
            authority.availability,
            &mut errors,
        );
        routes.sources.insert(source.clone(), projection);
    }
    diagnostics.extend(errors.into_iter().map(AgentProfileDiagnostic::Tool));
    compose_groups(&mut routes, selection, authority.scope);
    routes
}

/// Well-formed but unavailable selection warns and suppresses. Dynamic
/// invocation authorization must check its requested replacement separately.
#[must_use]
pub fn resolve_agent_profile(
    profile: &AgentProfile,
    authority: &AgentProfileAuthority<'_>,
) -> ResolvedAgentProfile {
    let mut diagnostics = Vec::new();
    let mut routes = project_tools(profile, authority, &mut diagnostics);
    let terminal = terminal_policy(&routes, &profile.tools, authority.scope);
    let tools: BTreeMap<_, _> = authority
        .tools
        .definition_refs()
        .filter(|tool| {
            !is_profile_composed(tool)
                && selection::definition_route(&routes, tool).is_some_and(|route| route.reachable())
        })
        .map(|tool| {
            let mut definition = tool.clone();
            if definition.origin == ToolOrigin::Builtin && definition.name == "bash" {
                crate::tools::native::project_bash_definition(&mut definition, terminal, false);
            }
            (tool.id.clone(), definition)
        })
        .collect();
    let skills = select_skills(&profile.skills, authority.skills, &mut diagnostics);
    let mut workflows = BTreeSet::new();
    if authority.scope == AgentScope::Root {
        for (id, &exposure) in authority.workflows {
            workflows.insert(id.clone());
            let route = ToolRoute::project(
                ToolOwner::Workflow,
                Some(exposure.into()),
                if profile.tools.mode
                    == rustx_declarations::capabilities::selection::CodeMode::Direct
                {
                    exposure.into()
                } else {
                    SourceExposure::CodeMode
                },
                profile.tools.mode,
            );
            routes
                .registered
                .insert(crate::tools::native::workflow_tool_id(id), route);
        }
    }
    let mut extensions = profile.extensions.clone();
    if authority.scope == AgentScope::OneShotChild {
        if extensions.goal().is_some() {
            diagnostics.push(AgentProfileDiagnostic::ScopeUnsupported {
                capability: ScopeCapability::Goal,
            });
        }
        if extensions.scheduler().is_some() {
            diagnostics.push(AgentProfileDiagnostic::ScopeUnsupported {
                capability: ScopeCapability::Scheduler,
            });
        }
        extensions = extensions.without_root_extensions();
    }
    diagnostics.sort_by_key(AgentProfileDiagnostic::key);
    diagnostics.dedup();
    ResolvedAgentProfile {
        terminal,
        description: profile.description.clone(),
        instructions: profile.instructions.clone(),
        model: profile.model.clone(),
        tools: tools.into_values().collect(),
        resource_sources: routes
            .sources
            .iter()
            .filter(|(_, source)| source.resources.reachable())
            .map(|(id, _)| id.clone())
            .collect(),
        tool_selection: profile.tools.clone(),
        routes,
        skills: skills.into_iter().collect(),
        extensions,
        agents: BTreeSet::new(),
        workflows,
        hooks: profile.hooks.clone(),
        inherit_project_instructions: profile.inherit_project_instructions,
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_runtime::config::AgentProfileDocument;
    use crate::runtime::identity::{McpServerId, ToolId};
    use {
        crate::capabilities::selection::SourceResolutionFailure,
        rustx_declarations::capabilities::selection::{
            CodeMode, SourcePolicyDocument, SourceToolSelection,
        },
    };
    use {
        rustx_declarations::capabilities::availability::CapabilitySourceState,
        rustx_declarations::capabilities::source::ToolSourceId,
    };

    #[test]
    fn resource_authority_requires_source_wide_selection_and_an_execution_binding() {
        let all = ToolSourceId::Mcp(McpServerId::new("all"));
        let exact = ToolSourceId::Mcp(McpServerId::new("exact"));
        let unselected = ToolSourceId::Mcp(McpServerId::new("workflow-only"));
        let tools_only = ToolSourceId::Mcp(McpServerId::new("tools-only"));
        let unavailable = ToolSourceId::Mcp(McpServerId::new("unavailable"));
        let unprepared = ToolSourceId::Mcp(McpServerId::new("unprepared"));
        let python = ToolSourceId::ManagedPython("package".into());
        let catalog = available().with_resource_sources(
            [&all, &exact, &unselected, &tools_only, &python]
                .into_iter()
                .cloned()
                .collect(),
        );
        let availability = [
            (all.clone(), CapabilitySourceState::Ready),
            (exact.clone(), CapabilitySourceState::Ready),
            (unselected, CapabilitySourceState::Ready),
            (tools_only.clone(), CapabilitySourceState::Ready),
            (
                unavailable.clone(),
                CapabilitySourceState::unavailable("failed"),
            ),
            (unprepared.clone(), CapabilitySourceState::Unprepared),
            (python.clone(), CapabilitySourceState::Ready),
        ]
        .into();
        let mut root = profile(&[]);
        root.tools.sources = [&all, &tools_only, &unavailable, &unprepared]
            .into_iter()
            .map(|source| (source.clone(), SourcePolicyDocument::DIRECT_ALL))
            .collect();
        root.tools.sources.insert(
            exact.clone(),
            SourcePolicyDocument {
                exposure: SourceExposure::CodeMode,
                selection: SourceToolSelection::exact(vec!["missing".into()]).unwrap(),
                resources: None,
                resume_code_mode: false,
                resume_code_tools: std::collections::BTreeSet::new(),
                tool_exposure: BTreeMap::new(),
            },
        );
        root.tools.sources.insert(
            python.clone(),
            SourcePolicyDocument {
                exposure: SourceExposure::CodeMode,
                ..SourcePolicyDocument::DIRECT_ALL
            },
        );
        let resolved = resolve(&root, &catalog, &availability, AgentScope::Root);
        assert_eq!(resolved.resource_sources, [all, tools_only, python].into());
        assert_eq!(
            resolved.frozen_selection().tools.sources[&exact].exposure,
            SourceExposure::CodeMode
        );
        assert!(
            resolved.tools.is_empty(),
            "resources do not fabricate remote tools"
        );
        let child = resolve(
            &profile(&[]),
            &catalog,
            &availability,
            AgentScope::OneShotChild,
        );
        assert!(
            child.resource_sources.is_empty(),
            "root authority is never inherited"
        );
    }

    #[test]
    fn resource_helpers_are_composed_and_cannot_be_authored_as_builtins() {
        for name in [
            "list_mcp_resources",
            "list_mcp_resource_templates",
            "read_mcp_resource",
        ] {
            let document = AgentProfileDocument {
                tools: ToolSelectionDocument {
                    native: [(name.into(), SourceExposure::Direct)].into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert!(
                document
                    .tools
                    .validate_spelling()
                    .unwrap_err()
                    .contains("automatic")
            );
        }
    }

    fn available() -> AvailableToolCatalog {
        AvailableToolCatalog::metadata(
            crate::tools::native::definitions(
                crate::tools::native::NativeToolPolicies::default(),
                &crate::runtime::subagent::AgentCatalog::empty(),
            )
            .into_iter()
            .map(|(definition, _)| definition),
        )
    }
    fn profile(names: &[&str]) -> AgentProfile {
        AgentProfileDocument {
            tools: ToolSelectionDocument {
                native: names
                    .iter()
                    .map(|name| ((*name).into(), SourceExposure::Direct))
                    .collect(),
                ..Default::default()
            },
            ..Default::default()
        }
        .lower()
        .unwrap()
    }
    fn resolve(
        profile: &AgentProfile,
        tools: &AvailableToolCatalog,
        availability: &CapabilityAvailability,
        scope: AgentScope,
    ) -> ResolvedAgentProfile {
        resolve_agent_profile(
            profile,
            &AgentProfileAuthority {
                tools,
                availability,
                skills: &SkillSnapshot::default(),
                workflows: &BTreeMap::new(),
                scope,
            },
        )
    }
    #[test]
    fn terminal_policy_tracks_role_and_never_infers_admission_from_retained_controls() {
        use rustx_transcript::tools::types::TerminalPolicy::{Background, Foreground, Off};
        let tools = available();
        for (scope, names, expected) in [
            (AgentScope::Root, &["bash"][..], Background),
            (AgentScope::OneShotChild, &["read"], Off),
            (AgentScope::OneShotChild, &["bash"], Foreground),
            (
                AgentScope::OneShotChild,
                &["bash", "background"],
                Background,
            ),
        ] {
            let resolved = resolve(
                &profile(names),
                &tools,
                &CapabilityAvailability::default(),
                scope,
            );
            assert_eq!(resolved.terminal, expected);
            assert_eq!(resolved.frozen_selection().terminal, expected);
            for job in crate::tools::native::jobs::NAMES {
                assert_eq!(
                    resolved.routes.native[job].reachable(),
                    expected == Background
                );
            }
            let bash = resolved.tools.iter().find(|tool| tool.name == "bash");
            assert_eq!(bash.is_some(), expected != Off);
            if let Some(bash) = bash {
                for key in crate::tools::native::BACKGROUND_FIELDS {
                    assert_eq!(
                        bash.input_schema["properties"].get(key).is_some(),
                        expected == Background
                    );
                }
            }
            assert_eq!(resolved.retain_supervision(true, false).terminal, expected);
        }
    }

    #[test]
    fn cfg273_root_and_named_share_tools_skills_extensions_and_keep_independent_authority() {
        let tools = available();
        let root = profile(&["read"]);
        let reviewer = SubagentName::parse("reviewer").unwrap();
        let mut child = profile(&["read", "grep"]);
        child.skills = AgentSkillSelection::Exact(vec!["missing".into()]);
        child
            .tools
            .native
            .insert("todo".into(), SourceExposure::Direct);
        child.extensions = NativeAgentExtensions::resolve(
            &child.tools,
            &rustx_declarations::capabilities::selection::AgentContextDocument::default(),
        );
        let root = resolve(
            &root,
            &tools,
            &CapabilityAvailability::new(),
            AgentScope::Root,
        )
        .with_root_agents(
            std::slice::from_ref(&reviewer),
            &BTreeSet::from([reviewer.clone()]),
        );
        let named = resolve(
            &child,
            &tools,
            &CapabilityAvailability::new(),
            AgentScope::OneShotChild,
        );
        let same_as_root = resolve(
            &child,
            &tools,
            &CapabilityAvailability::new(),
            AgentScope::Root,
        );
        assert_eq!(named.tools, same_as_root.tools);
        assert_eq!(named.extensions, same_as_root.extensions);
        assert_eq!(
            named.routes.native[crate::tools::native::AGENT_CONTROL_TOOL_NAMES[0]].direct,
            RouteStatus::OutOfScope
        );
        assert!(
            root.agents
                .contains(&SubagentName::parse("reviewer").unwrap())
        );
        assert!(named.tools.iter().any(|tool| tool.name == "grep"));
        assert!(!root.tools.iter().any(|tool| tool.name == "grep"));
        assert_eq!(named.skills, [] as [std::string::String; 0]);
        assert_eq!(
            named.diagnostics,
            [AgentProfileDiagnostic::SkillUnavailable {
                name: "missing".into()
            }]
        );
        assert!(named.extensions.todo().is_some());
    }
    #[test]
    fn cfg273_missing_builtin_and_catalog_selections_warn_in_canonical_order() {
        let mut profile = profile(&["read", "grep"]);
        let only_read = AvailableToolCatalog::metadata(
            available()
                .definitions()
                .into_iter()
                .filter(|tool| tool.name == "read"),
        );
        profile.skills = AgentSkillSelection::Exact(vec!["zeta".into(), "alpha".into()]);
        let agents = ["zeta", "alpha"].map(|name| SubagentName::parse(name).unwrap());
        let first = resolve(
            &profile,
            &only_read,
            &CapabilityAvailability::new(),
            AgentScope::Root,
        )
        .with_root_agents(&agents, &BTreeSet::new());
        profile.skills.names_mut().unwrap().reverse();
        let second = resolve(
            &profile,
            &only_read,
            &CapabilityAvailability::new(),
            AgentScope::Root,
        )
        .with_root_agents(&agents, &BTreeSet::new());
        assert_eq!(first, second);
        assert_eq!(first.tools.len(), 1);
        assert_eq!(first.diagnostics.len(), 5);
        assert!(matches!(
            first.diagnostics[0],
            AgentProfileDiagnostic::Tool(ToolSelectionError::UnknownCapability { .. })
        ));
        assert_eq!(
            first.diagnostics[1],
            AgentProfileDiagnostic::SkillUnavailable {
                name: "alpha".into()
            }
        );
        assert!(first.agents.is_empty());
        assert!(first.workflows.is_empty());
    }
    #[test]
    fn cfg273_source_failures_are_distinct_and_selection_cannot_activate_sources() {
        let source = ToolSourceId::Mcp(McpServerId::new("github"));
        let mut profile = profile(&[]);
        profile.tools.sources.insert(
            source.clone(),
            SourcePolicyDocument::direct(
                SourceToolSelection::exact(vec!["get_diff".into()]).unwrap(),
            ),
        );
        let states = [
            (None, SourceResolutionFailure::Undefined),
            (
                Some(CapabilitySourceState::Unprepared),
                SourceResolutionFailure::Unprepared,
            ),
            (
                Some(CapabilitySourceState::Unavailable {
                    reason: "offline".into(),
                }),
                SourceResolutionFailure::Unavailable {
                    reason: "offline".into(),
                },
            ),
        ];
        for (state, expected) in states {
            let availability: CapabilityAvailability = state
                .map(|state| (source.clone(), state))
                .into_iter()
                .collect();
            let before = availability.clone();
            let resolved = resolve(&profile, &available(), &availability, AgentScope::Root);
            assert_eq!(
                resolved.tools,
                [] as [rustx_transcript::tools::types::ToolDefinition; 0]
            );
            assert!(
                matches!(&resolved.diagnostics[0], AgentProfileDiagnostic::Tool(ToolSelectionError::SourceUnavailable { reason, .. }) if *reason == expected)
            );
            assert_eq!(availability, before);
        }
        let ready = [(source.clone(), CapabilitySourceState::Ready)].into();
        let missing = resolve(&profile, &available(), &ready, AgentScope::Root);
        assert_eq!(
            missing.diagnostics,
            [AgentProfileDiagnostic::Tool(
                ToolSelectionError::ExactToolAbsent {
                    source,
                    name: "get_diff".into()
                }
            )]
        );
    }
    #[test]
    fn withdrawn_launchers_retain_only_supervision_for_existing_work() {
        use rustx_declarations::capabilities::selection::CodeMode;
        for mode in [CodeMode::Direct, CodeMode::Hybrid, CodeMode::CodeOnly] {
            let mut root = profile(&[]);
            root.tools.mode = mode;
            let resolved = resolve(
                &root,
                &available(),
                &CapabilityAvailability::default(),
                AgentScope::Root,
            );
            let jobs = resolved.clone().retain_supervision(true, false);
            assert!(jobs.routes.native["job_kill"].reachable());
            assert!(!jobs.routes.native["agent__stop"].reachable());
            let active = resolved.retain_supervision(false, true);
            for name in [
                "job_list",
                "job_output",
                "job_kill",
                "agent__list",
                "agent__answer",
                "agent__stop",
            ] {
                let route = active.routes.native[name];
                assert_eq!(
                    route.direct == RouteStatus::Allowed,
                    mode == CodeMode::Direct
                );
                assert_eq!(
                    route.script == RouteStatus::Allowed,
                    mode != CodeMode::Direct
                );
            }
            for name in ["bash", "agent__spawn", "agent__send"] {
                assert!(!active.routes.native[name].reachable());
            }
        }
    }

    #[test]
    fn direct_root_supervises_jobs_while_bash_alone_on_a_child_is_foreground() {
        let agent = SubagentName::parse("reviewer").unwrap();
        let mut root = profile(&["read", "bash"]);
        root.tools.mode = CodeMode::Direct;
        let project = |profile: &AgentProfile| {
            resolve(
                profile,
                &available(),
                &CapabilityAvailability::new(),
                AgentScope::Root,
            )
            .with_root_agents(std::slice::from_ref(&agent), &[agent.clone()].into())
        };
        let automatic = project(&root);
        for name in ["bash", "job_list", "agent__spawn"] {
            assert_eq!(automatic.routes.native[name].direct, RouteStatus::Allowed);
        }
        let child = resolve(
            &root,
            &available(),
            &CapabilityAvailability::new(),
            AgentScope::OneShotChild,
        );
        assert_eq!(child.terminal, TerminalPolicy::Foreground);
        assert_eq!(
            child.routes.native["job_list"].direct,
            RouteStatus::MissingDependency
        );
        assert_eq!(
            child.routes.native["agent__spawn"].direct,
            RouteStatus::OutOfScope
        );
    }

    #[test]
    fn full_preset_composes_all_groups_before_global_projection() {
        let mut root = profile(&BUILTIN_TOOL_NAMES);
        root.tools.native.extend([
            ("todo".into(), SourceExposure::Direct),
            ("goal".into(), SourceExposure::CodeMode),
            ("scheduler".into(), SourceExposure::CodeMode),
        ]);
        root.extensions = NativeAgentExtensions::resolve(
            &root.tools,
            &rustx_declarations::capabilities::selection::AgentContextDocument::default(),
        );
        let source = ToolSourceId::Mcp(McpServerId::new("files"));
        root.tools
            .sources
            .insert(source.clone(), SourcePolicyDocument::DIRECT_ALL);
        let template = available()
            .definitions()
            .into_iter()
            .find(|tool| tool.name == "read")
            .unwrap();
        let catalog =
            AvailableToolCatalog::metadata(BUILTIN_TOOL_NAMES.map(|name| ToolDefinition {
                id: ToolId::new(format!("tool-{name}")),
                name: name.into(),
                ..template.clone()
            }))
            .with_resource_sources([source.clone()].into());
        let state = [(source, CapabilitySourceState::Ready)].into();
        let agent = SubagentName::parse("reviewer").unwrap();
        for (mode, direct) in [(CodeMode::Hybrid, 11), (CodeMode::CodeOnly, 1)] {
            root.tools.mode = mode;
            let resolved = resolve(&root, &catalog, &state, AgentScope::Root)
                .with_root_agents(std::slice::from_ref(&agent), &[agent.clone()].into());
            assert_eq!(resolved.diagnostics, [] as [AgentProfileDiagnostic; 0]);
            let native = &resolved.routes.native;
            assert_eq!(native.len(), 31);
            assert_eq!(
                native
                    .values()
                    .filter(|route| route.direct == RouteStatus::Allowed)
                    .count(),
                direct
            );
            assert_eq!(
                native
                    .values()
                    .filter(|route| route.script == RouteStatus::Allowed)
                    .count(),
                28
            );
            assert_eq!(
                native[crate::tools::code_mode::NAME].script,
                RouteStatus::WrapperRecursion
            );
        }
    }

    #[test]
    fn cfg273_scope_ineligible_goal_suppresses_only_the_extension() {
        let mut profile = profile(&["read"]);
        profile.tools.native.extend([
            ("goal".into(), SourceExposure::CodeMode),
            ("scheduler".into(), SourceExposure::CodeMode),
        ]);
        profile.extensions = NativeAgentExtensions::resolve(
            &profile.tools,
            &rustx_declarations::capabilities::selection::AgentContextDocument::default(),
        );
        let root = resolve(
            &profile,
            &available(),
            &CapabilityAvailability::new(),
            AgentScope::Root,
        );
        let child = resolve(
            &profile,
            &available(),
            &CapabilityAvailability::new(),
            AgentScope::OneShotChild,
        );
        assert!(root.extensions.goal().is_some());
        assert!(child.extensions.goal().is_none());
        assert!(child.extensions.scheduler().is_none());
        for name in crate::tools::native::SCHEDULE_TOOL_NAMES {
            assert_eq!(root.routes.native[name].script, RouteStatus::Allowed);
            assert_eq!(child.routes.native[name].script, RouteStatus::OutOfScope);
        }
        assert_eq!(child.tools, root.tools);
        assert_eq!(
            child.diagnostics,
            [
                AgentProfileDiagnostic::ScopeUnsupported {
                    capability: ScopeCapability::Goal
                },
                AgentProfileDiagnostic::ScopeUnsupported {
                    capability: ScopeCapability::Scheduler
                }
            ]
        );
    }
    #[test]
    fn present_is_available_in_both_root_and_child_profiles() {
        let tools = available();
        let profile = profile(&["present"]);
        let root = resolve(
            &profile,
            &tools,
            &CapabilityAvailability::new(),
            AgentScope::Root,
        );
        assert_eq!(
            root.diagnostics,
            [] as [crate::runtime::agent_profile::AgentProfileDiagnostic; 0]
        );
        assert_eq!(root.tools.len(), 1);
        assert_eq!(root.tools[0].name, "present");
        let child = resolve(
            &profile,
            &tools,
            &CapabilityAvailability::new(),
            AgentScope::OneShotChild,
        );
        assert_eq!(
            child.diagnostics,
            [] as [crate::runtime::agent_profile::AgentProfileDiagnostic; 0]
        );
        assert_eq!(child.tools, root.tools);
    }
    #[test]
    fn cfg273_resolved_generation_is_owned_and_preserves_host_tool_policy() {
        let mut definition = available()
            .definitions()
            .into_iter()
            .find(|tool| tool.name == "read")
            .unwrap();
        definition.id = ToolId::new("frozen-read");
        let first = resolve(
            &profile(&["read"]),
            &AvailableToolCatalog::metadata([definition.clone()]),
            &CapabilityAvailability::new(),
            AgentScope::Root,
        );
        assert_eq!(first.tools, [definition.clone()]);
        definition.description = "later publication".into();
        let later = resolve(
            &profile(&["read"]),
            &AvailableToolCatalog::metadata([definition]),
            &CapabilityAvailability::new(),
            AgentScope::Root,
        );
        assert_ne!(first.tools, later.tools);
        assert_eq!(
            first.tools[0].execution_policy,
            rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly
        );
    }
}

#[cfg(test)]
mod composition_tests {
    use super::*;
    use crate::local_runtime::config::AgentProfileDocument;
    #[test]
    fn agent_controls_cannot_be_authored_in_root_or_named_profiles() {
        for control in crate::tools::native::AGENT_CONTROL_TOOL_NAMES {
            assert!(
                crate::local_runtime::agent_resources::parse(&format!(
                    "---\ndescription: Review\ncapabilities: [{control}]\n---\nReview code"
                ))
                .is_err()
            );
            let mut document = crate::local_runtime::config::AgentProfileDocument::default();
            document.tools.native = [
                ("read".into(), SourceExposure::Direct),
                (control.into(), SourceExposure::Direct),
            ]
            .into();
            let error = document
                .lower()
                .expect_err("an authored Agent control is invalid");
            assert!(error.contains("automatic"), "{control}: {error}");
        }
    }

    #[test]
    fn cfg273_delegation_composes_dispatcher_without_granting_child_tools() {
        let reviewer = SubagentName::parse("reviewer").unwrap();
        let named = crate::local_runtime::agent_resources::parse(
            "---\ndescription: Review\ncapabilities: [read]\n---\nReview code",
        )
        .unwrap();
        let catalog = crate::runtime::subagent::AgentCatalog::new([
            crate::runtime::subagent::NamedAgentDefinition::new(
                reviewer.clone(),
                named.lower().unwrap(),
                "reviewer.md".into(),
            )
            .unwrap(),
        ])
        .unwrap();
        let definitions = crate::tools::native::definitions(
            crate::tools::native::NativeToolPolicies::default(),
            &catalog,
        )
        .into_iter()
        .map(|(definition, _)| definition)
        .collect::<Vec<_>>();
        let root = AgentProfileDocument {
            agents: vec![reviewer.clone()],
            ..crate::local_runtime::config::builtin_root_profile()
        };
        let activation = crate::capabilities::AgentActivation {
            profile: root,
            admitted_agents: [reviewer].into(),
            ..Default::default()
        };
        let skills = SkillSnapshot::default();
        let state = CapabilityAvailability::new();
        let available = definitions.iter().collect::<Vec<_>>();
        let selected =
            crate::capabilities::select_definitions(&available, &activation, &skills, &state)
                .unwrap();
        let resolved =
            crate::capabilities::inspect_profile(&available, &activation, &skills, &state).unwrap();
        for name in crate::tools::native::AGENT_CONTROL_TOOL_NAMES {
            assert_eq!(
                selected.iter().filter(|tool| tool.name == name).count(),
                0,
                "{name}"
            );
            assert_eq!(
                resolved.routes.native[name].script,
                rustx_declarations::capabilities::selection::RouteStatus::Allowed
            );
        }
        assert!(selected.iter().any(|tool| tool.name == "read"));
        assert!(!selected.iter().any(|tool| tool.name == "grep"));
        assert_eq!(selected.len(), 6);
        let mut root_registry = crate::tools::executor::ToolRegistry::new();
        crate::tools::native::register_subagent_child_tools(
            &mut root_registry,
            &selected
                .iter()
                .filter(|tool| tool.name == "read")
                .map(|tool| (*tool).clone())
                .collect::<Vec<_>>(),
            rustx_transcript::tools::types::TerminalPolicy::Background,
        )
        .unwrap();
        assert!(matches!(
            root_registry.preflight(&rustx_transcript::tools::types::ToolCall {
                id: crate::runtime::identity::ToolCallId::new("root-cannot-call-child-tool"),
                tool_id: crate::runtime::identity::ToolId::new("tool-grep"),
                name: "grep".into(),
                arguments: serde_json::json!({"pattern": "review"}),
                arguments_error: None,
            }),
            Ok(crate::tools::executor::PreflightOutcome::Undeclared { .. })
        ));
    }
    #[test]
    fn cfg273_admitted_skill_selection_is_identical_in_root_and_named_scope() {
        let directory = tempfile::tempdir().unwrap();
        let skill = directory.path().join(".agents/skills/review");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: review\ndescription: Review code\n---\nReview carefully.\n",
        )
        .unwrap();
        let workspace = crate::tools::workspace::Workspace::new(directory.path()).unwrap();
        let discovered =
            crate::skills::SkillDiscovery::with_config(crate::skills::SkillDiscoveryConfig {
                automatic: rustx_packages::skills::source::automatic_skill_roots(
                    None,
                    workspace.root(),
                ),
            })
            .discover();
        let skills = SkillSnapshot::from_discovery(discovered);
        let mut profile = AgentProfileDocument::default().lower().unwrap();
        profile.skills = AgentSkillSelection::Exact(vec!["review".into(), "missing".into()]);
        let tools = AvailableToolCatalog::metadata(
            crate::tools::native::definitions(
                crate::tools::native::NativeToolPolicies::default(),
                &crate::runtime::subagent::AgentCatalog::empty(),
            )
            .into_iter()
            .map(|(definition, _)| definition),
        );
        let mut authority = AgentProfileAuthority {
            tools: &tools,
            availability: &CapabilityAvailability::new(),
            skills: &skills,
            workflows: &BTreeMap::new(),
            scope: AgentScope::Root,
        };
        let root = resolve_agent_profile(&profile, &authority);
        authority.scope = AgentScope::OneShotChild;
        let named = resolve_agent_profile(&profile, &authority);
        assert_eq!(root.skills, named.skills);
        assert_eq!(root.diagnostics, named.diagnostics);
        assert_eq!(root.skills, ["review"]);
        assert_eq!(
            root.diagnostics,
            [AgentProfileDiagnostic::SkillUnavailable {
                name: "missing".into()
            }]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn cfg332_root_visibility_and_named_visibility_are_independent() {
        let directory = tempfile::tempdir().unwrap();
        let global = directory.path().join("home/rustx/.agents/skills");
        let workspace_root = directory.path().join("workspace");
        std::fs::create_dir_all(&workspace_root).unwrap();
        let project = workspace_root.join(".agents/skills");
        for (root, name, description, extra) in [
            (&global, "backend-conventions", "Backend conventions", ""),
            (&global, "legacy-java", "Legacy Java guidance", ""),
            (&project, "rust-review", "Review Rust", ""),
            (
                &project,
                "internal-only",
                "Runtime-only guidance",
                "\ndisable-model-invocation: true",
            ),
        ] {
            let package = root.join(name);
            std::fs::create_dir_all(&package).unwrap();
            std::fs::write(
                package.join("SKILL.md"),
                format!(
                    "---\nname: {name}\ndescription: {description}{extra}\n---\nSECRET-BODY-{name}\n"
                ),
            )
            .unwrap();
        }
        let workspace = crate::tools::workspace::Workspace::new(&workspace_root).unwrap();
        let discovered =
            crate::skills::SkillDiscovery::with_config(crate::skills::SkillDiscoveryConfig {
                automatic: rustx_packages::skills::source::automatic_skill_roots(
                    Some(&directory.path().join("home")),
                    workspace.root(),
                ),
            })
            .discover();
        let skills = SkillSnapshot::from_discovery(discovered);
        assert_eq!(skills.packages().len(), 4);
        assert_eq!(
            skills
                .catalog_entries()
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["backend-conventions", "legacy-java", "rust-review"]
        );

        let tools = AvailableToolCatalog::metadata(
            crate::tools::native::definitions(
                crate::tools::native::NativeToolPolicies::default(),
                &crate::runtime::subagent::AgentCatalog::empty(),
            )
            .into_iter()
            .map(|(definition, _)| definition),
        );
        let authority = AgentProfileAuthority {
            tools: &tools,
            availability: &CapabilityAvailability::new(),
            skills: &skills,
            workflows: &BTreeMap::new(),
            scope: AgentScope::Root,
        };
        let root_document = crate::local_runtime::config::AgentProfileDocument {
            admitted_skills: Some(AgentSkillSelection::Exact(vec![
                "backend-conventions".into(),
                "rust-review".into(),
            ])),
            ..crate::local_runtime::config::builtin_root_profile()
        };
        let root = resolve_agent_profile(&root_document.lower().unwrap(), &authority);
        assert_eq!(root.skills, ["backend-conventions", "rust-review"]);
        assert_eq!(
            root.diagnostics,
            [] as [crate::runtime::agent_profile::AgentProfileDiagnostic; 0]
        );

        let mut selected = AgentProfileDocument::default().lower().unwrap();
        selected.skills =
            AgentSkillSelection::Exact(vec!["legacy-java".into(), "backend-conventions".into()]);
        let named = resolve_agent_profile(&selected, &authority);
        assert_eq!(named.skills, ["backend-conventions", "legacy-java"]);
        assert_eq!(
            named.diagnostics,
            [] as [crate::runtime::agent_profile::AgentProfileDiagnostic; 0]
        );
        assert!(
            skills
                .packages()
                .iter()
                .any(|package| package.name() == "legacy-java"),
            "Root selection must never delete a Skill from the generation catalog"
        );

        selected.skills = AgentSkillSelection::Exact(vec!["internal-only".into()]);
        let ineligible = resolve_agent_profile(&selected, &authority);
        assert_eq!(ineligible.skills, [] as [std::string::String; 0]);
        assert_eq!(
            ineligible.diagnostics,
            [AgentProfileDiagnostic::SkillUnavailable {
                name: "internal-only".into()
            }]
        );

        let rendered = rustx_transcript::context::code_mode::render_skill_catalog(
            skills.catalog_entries(),
            rustx_transcript::context::code_mode::SkillReadTool::Read,
        );
        for projection in [
            rendered.clone(),
            format!("{root:?}"),
            format!("{named:?}"),
            format!("{skills:?}"),
        ] {
            assert!(
                !projection.contains("SECRET-BODY-"),
                "a Skill body must never be injected by selection: {projection}"
            );
        }
        assert!(rendered.contains("<location>"));
    }

    #[test]
    fn cfg280_root_selection_is_order_independent() {
        let tools = AvailableToolCatalog::metadata(
            crate::tools::native::definitions(
                crate::tools::native::NativeToolPolicies::default(),
                &crate::runtime::subagent::AgentCatalog::empty(),
            )
            .into_iter()
            .map(|(definition, _)| definition),
        );
        let skills = SkillSnapshot::default();
        let authority = AgentProfileAuthority {
            tools: &tools,
            availability: &CapabilityAvailability::new(),
            skills: &skills,
            workflows: &BTreeMap::new(),
            scope: AgentScope::Root,
        };
        let resolve = |names: &[&str]| {
            resolve_agent_profile(
                &(crate::local_runtime::config::AgentProfileDocument {
                    admitted_skills: Some(AgentSkillSelection::Exact(
                        names.iter().map(|name| (*name).to_owned()).collect(),
                    )),
                    ..crate::local_runtime::config::builtin_root_profile()
                })
                .lower()
                .unwrap(),
                &authority,
            )
        };
        assert_eq!(resolve(&["zeta", "alpha"]), resolve(&["alpha", "zeta"]));
        assert_eq!(resolve(&["zeta", "alpha"]).diagnostics.len(), 2);
    }
    #[test]
    fn cfg273_known_builtin_unavailable_in_generation_is_suppressed() {
        let mut profile = AgentProfileDocument::default().lower().unwrap();
        profile
            .tools
            .native
            .insert("read".into(), SourceExposure::Direct);
        let resolved = resolve_agent_profile(
            &profile,
            &AgentProfileAuthority {
                tools: &AvailableToolCatalog::default(),
                availability: &CapabilityAvailability::new(),
                skills: &SkillSnapshot::default(),
                workflows: &BTreeMap::new(),
                scope: AgentScope::Root,
            },
        );
        assert_eq!(
            resolved.tools,
            [] as [rustx_transcript::tools::types::ToolDefinition; 0]
        );
        assert_eq!(
            resolved.diagnostics,
            [AgentProfileDiagnostic::Tool(
                ToolSelectionError::UnknownCapability {
                    selector: "builtin:read".into()
                }
            )]
        );
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use {
    super::selection::definition_route,
    rustx_declarations::capabilities::selection::{RouteStatus, ToolRouteProjection},
};

use crate::tools::executor::{ToolRegistration, ToolRegistry, ValidatedToolRegistration};
use rustx_transcript::tools::types::ToolDefinition;

/// Startup activation controls supplied by current runtime/project settings
/// and CLI options. They are never Session-persisted.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct AgentActivation {
    /// Complete root profile intent, independent of admitted catalogs.
    pub profile: crate::local_runtime::config::AgentProfileDocument,
    pub running_jobs: bool,
    pub running_delegates: bool,
    pub admitted_agents: BTreeSet<rustx_events::runtime::subagent::SubagentName>,
    pub admitted_workflows: BTreeMap<
        rustx_transcript::runtime::workflow::WorkflowId,
        rustx_declarations::capabilities::selection::ToolExposure,
    >,
    /// Skill selections of admitted Named Agents/Workflow nodes for capture
    /// comparison. Each Agent prepares its own selected dependency environment.
    pub delegated_skills: Vec<crate::runtime::agent_profile::AgentSkillSelection>,
}

/// The extension that owns `name` as a Tool surface, when one does
/// (Issue #259).
///
/// This is the ordinary capability plane's view of the extension plane: it
/// knows only that certain model-facing names are *not its to decide*, so it
/// can refuse them with a diagnostic that says where the name actually lives
/// instead of the misleading "unknown or ineligible".
///
/// The answer is derived from the closed extension vocabulary's own Tool
/// composition, never from a second hand-written list, so it cannot drift from
/// what an enabled extension actually registers.
#[must_use]
pub fn extension_provided_tool(name: &str) -> Option<&'static str> {
    if name == crate::tools::native::TODO_TOOL_NAME {
        Some(crate::extensions::TODO_EXTENSION)
    } else if crate::tools::native::GOAL_TOOL_NAMES.contains(&name) {
        Some("goal")
    } else if crate::tools::native::SCHEDULE_TOOL_NAMES.contains(&name) {
        Some("scheduler")
    } else {
        None
    }
}

fn reject_extension_tool(name: &str, label: &str) -> Result<(), String> {
    match extension_provided_tool(name) {
        None => Ok(()),
        Some(extension) => Err(format!(
            "Tool {label} entry {name:?} is provided by the {extension:?} Plugin; configure tools.native.{extension} instead"
        )),
    }
}

impl AgentActivation {
    pub(crate) fn selects_root_skill(&self, package: &crate::skills::SkillPackage) -> bool {
        self.profile.admitted_skills.as_ref().map_or_else(
            || crate::runtime::agent_profile::AgentSkillSelection::All.selects_package(package),
            |selection| selection.selects_package(package),
        )
    }

    pub(crate) fn selects_skill(&self, package: &crate::skills::SkillPackage) -> bool {
        self.selects_root_skill(package)
            || self
                .delegated_skills
                .iter()
                .any(|selection| selection.selects_package(package))
    }

    /// The Agent profile is the sole capability selection authority.
    /// # Errors
    /// Rejects invalid selections and names owned by Plugins.
    pub fn validate(&self) -> Result<(), String> {
        for name in self.profile.tools.native.keys() {
            reject_extension_tool(name, "profile selection")?;
        }
        self.profile.tools.validate_spelling()
    }
}

/// One available validated Tool, including inactive tools.
#[derive(Debug, Clone, PartialEq)]
pub struct AvailableTool {
    /// The canonical definition known to the runtime.
    pub definition: ToolDefinition,
}

/// The immutable available Tool catalog of one capability candidate.
#[derive(Debug, Clone, Default)]
pub struct AvailableToolCatalog {
    tools: Vec<AvailableTool>,
    registrations: Vec<ToolRegistration>,
    pub(super) script_registry: Arc<ToolRegistry>,
    resource_sources: BTreeSet<rustx_declarations::capabilities::source::ToolSourceId>,
}

impl PartialEq for AvailableToolCatalog {
    fn eq(&self, other: &Self) -> bool {
        self.tools == other.tools
            && self.script_registry.definitions() == other.script_registry.definitions()
            && self.resource_sources == other.resource_sources
            && self
                .registrations
                .iter()
                .map(ToolRegistration::foreground)
                .eq(other.registrations.iter().map(ToolRegistration::foreground))
    }
}

impl AvailableToolCatalog {
    pub(crate) fn metadata(definitions: impl IntoIterator<Item = ToolDefinition>) -> Self {
        Self {
            tools: definitions
                .into_iter()
                .map(|definition| AvailableTool { definition })
                .collect(),
            registrations: Vec::new(),
            script_registry: Arc::default(),
            resource_sources: BTreeSet::new(),
        }
    }

    #[must_use]
    pub(crate) fn new(registrations: Vec<ValidatedToolRegistration>) -> Self {
        let registrations: Vec<_> = registrations
            .into_iter()
            .map(ValidatedToolRegistration::into_registration)
            .collect();
        Self {
            tools: registrations
                .iter()
                .map(|entry| entry.definition.clone())
                .map(|definition| AvailableTool { definition })
                .collect(),
            registrations,
            script_registry: Arc::default(),
            resource_sources: BTreeSet::new(),
        }
    }

    pub(crate) fn with_resource_sources(
        mut self,
        sources: BTreeSet<rustx_declarations::capabilities::source::ToolSourceId>,
    ) -> Self {
        self.resource_sources = sources;
        self
    }

    /// Sources with validated execution bindings eligible for a Resources grant.
    #[must_use]
    pub fn resource_sources(
        &self,
    ) -> &BTreeSet<rustx_declarations::capabilities::source::ToolSourceId> {
        &self.resource_sources
    }

    #[must_use]
    pub(crate) fn registrations(&self) -> &[ToolRegistration] {
        &self.registrations
    }

    pub(crate) fn registration(
        &self,
        expected: &ToolDefinition,
    ) -> Result<&ToolRegistration, String> {
        self.registrations
            .iter()
            .find(|entry| entry.definition.id == expected.id && entry.definition == *expected)
            .ok_or_else(|| "frozen capability identity changed or disappeared".into())
    }

    #[must_use]
    pub(crate) fn definition_at(&self, ordinal: usize) -> Option<&ToolDefinition> {
        self.tools.get(ordinal).map(|tool| &tool.definition)
    }
    pub(crate) fn definition_refs(&self) -> impl ExactSizeIterator<Item = &ToolDefinition> {
        self.tools.iter().map(|tool| &tool.definition)
    }

    #[must_use]
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools
            .iter()
            .map(|tool| tool.definition.clone())
            .collect()
    }

    /// Every available Tool in deterministic order.
    #[must_use]
    pub fn tools(&self) -> &[AvailableTool] {
        &self.tools
    }
}

fn validate_root_selection(
    profile: &crate::runtime::agent_profile::ResolvedAgentProfile,
) -> Result<(), String> {
    use super::selection::{SourceResolutionFailure, ToolSelectionError};
    use crate::runtime::agent_profile::AgentProfileDiagnostic;

    if let Some(diagnostic) = profile
        .diagnostics
        .iter()
        .find(|diagnostic| match diagnostic {
            AgentProfileDiagnostic::Tool(ToolSelectionError::SourceUnavailable {
                source,
                reason: SourceResolutionFailure::Unavailable { .. },
                ..
            }) => {
                !matches!(
                    source,
                    rustx_declarations::capabilities::source::ToolSourceId::ManagedPython(_)
                ) && profile.tool_selection.demand(source)
                    != rustx_declarations::capabilities::selection::SourceDemand::Lazy
            }
            _ => true,
        })
    {
        let mut failure = format!(
            "selected Agent capability cannot be admitted: {:?}",
            diagnostic.redacted()
        );
        if let AgentProfileDiagnostic::Tool(ToolSelectionError::SourceUnavailable {
            reason: SourceResolutionFailure::Unavailable { reason },
            ..
        }) = diagnostic
        {
            failure.push_str("; ");
            failure.push_str(reason);
        }
        return Err(failure);
    }
    Ok(())
}

pub(crate) fn select_tools(
    available: &[ToolRegistration],
    extensions: &[ToolRegistration],
    resource_bindings: &BTreeMap<
        rustx_declarations::capabilities::source::ToolSourceId,
        crate::tools::mcp::McpResourceBinding,
    >,
    policy: &AgentActivation,
    skills: &crate::skills::SkillSnapshot,
    availability: &rustx_declarations::capabilities::availability::CapabilityAvailability,
) -> Result<
    (
        AvailableToolCatalog,
        ToolRegistry,
        crate::runtime::agent_profile::ResolvedAgentProfile,
    ),
    String,
> {
    let (mut catalog, registrations) = capture_tools(available, extensions, resource_bindings)?;
    let profile = resolve_profile(&catalog, policy, skills, availability)?;
    validate_root_selection(&profile)?;
    let active = routed_registries(
        &mut catalog,
        registrations,
        resource_bindings,
        &profile.routes,
        profile.terminal,
    )?;
    Ok((catalog, active, profile))
}

pub(super) fn capture_tools(
    available: &[ToolRegistration],
    extensions: &[ToolRegistration],
    resource_bindings: &BTreeMap<
        rustx_declarations::capabilities::source::ToolSourceId,
        crate::tools::mcp::McpResourceBinding,
    >,
) -> Result<(AvailableToolCatalog, Vec<ToolRegistration>), String> {
    let mut captured = Vec::with_capacity(available.len() + extensions.len());
    for registration in available.iter().chain(extensions) {
        if let rustx_transcript::tools::types::ToolOrigin::Host { namespace, name } =
            &registration.definition.origin
        {
            for other in available.iter().chain(extensions) {
                if other.definition.id == registration.definition.id {
                    continue;
                }
                let (other_namespace, other_name) = match &other.definition.origin {
                    rustx_transcript::tools::types::ToolOrigin::Builtin => {
                        (None, other.definition.name.as_str())
                    }
                    rustx_transcript::tools::types::ToolOrigin::Mcp { server_id, .. } => {
                        (Some(server_id.as_str()), other.definition.name.as_str())
                    }
                    rustx_transcript::tools::types::ToolOrigin::ManagedPython { package } => {
                        (Some(package.as_str()), other.definition.name.as_str())
                    }
                    rustx_transcript::tools::types::ToolOrigin::Host { namespace, name } => {
                        (namespace.as_deref(), name.as_str())
                    }
                };
                if namespace.as_deref() == other_namespace && name == other_name {
                    return Err("Host Tool collides with an effective capability identity".into());
                }
            }
        }

        let validated = ToolRegistry::from_registrations([registration.clone()])
            .map_err(|error| format!("available Tool selection is invalid: {error}"))?;
        captured.extend(validated.validated_registrations());
    }
    let available_catalog = AvailableToolCatalog::new(
        available
            .iter()
            .zip(&captured)
            .filter(|(entry, _)| {
                !crate::runtime::agent_profile::is_profile_composed(&entry.definition)
            })
            .map(|(_, validated)| validated.clone())
            .collect(),
    )
    .with_resource_sources(resource_bindings.keys().cloned().collect());
    Ok((
        available_catalog,
        captured
            .into_iter()
            .map(ValidatedToolRegistration::into_registration)
            .collect(),
    ))
}

pub(super) fn routed_registries(
    catalog: &mut AvailableToolCatalog,
    registrations: Vec<ToolRegistration>,
    resource_bindings: &BTreeMap<
        rustx_declarations::capabilities::source::ToolSourceId,
        crate::tools::mcp::McpResourceBinding,
    >,
    routes: &ToolRouteProjection,
    terminal: rustx_transcript::tools::types::TerminalPolicy,
) -> Result<ToolRegistry, String> {
    let grants = resource_bindings
        .iter()
        .filter_map(|(source, binding)| {
            let binding = binding
                .clone()
                .for_grant(routes.sources.get(source)?.resources)?
                .with_file_publisher(crate::tools::managed_import::publish_artifact);
            Some((source.clone(), binding))
        })
        .collect();
    let resources = crate::tools::mcp::resource_definitions(grants);
    let mut direct = Vec::new();
    let mut script = Vec::new();
    let mut has_methods = routes
        .sources
        .values()
        .any(|source| source.script == RouteStatus::Pending);
    for registration in registrations.into_iter().chain(resources) {
        let definition = &registration.definition;
        if crate::tools::code_mode::is_wrapper(definition) {
            continue;
        }
        let Some(route) = definition_route(routes, definition) else {
            continue;
        };
        has_methods |= route.script == RouteStatus::Allowed;
        if route.script == RouteStatus::Allowed && definition.origin.source().is_none() {
            script.push(crate::tools::native::project_bash(
                registration.clone(),
                terminal,
                true,
            ));
        }
        if route.direct == RouteStatus::Allowed {
            direct.push(crate::tools::native::project_bash(
                registration,
                terminal,
                false,
            ));
        }
    }
    if has_methods
        && routes
            .native
            .get(crate::tools::code_mode::NAME)
            .is_some_and(|route| route.direct == RouteStatus::Allowed)
    {
        direct.push(crate::tools::code_mode::search_registration());
        direct.push(crate::tools::code_mode::registration());
    }
    let registry = |registrations| {
        ToolRegistry::from_registrations(registrations)
            .map_err(|error| format!("active Tool selection is invalid: {error}"))
    };
    catalog.script_registry = Arc::new(registry(script)?);
    registry(direct)
}

pub(crate) fn inspect_profile(
    available: &[&ToolDefinition],
    policy: &AgentActivation,
    skills: &crate::skills::SkillSnapshot,
    availability: &rustx_declarations::capabilities::availability::CapabilityAvailability,
) -> Result<crate::runtime::agent_profile::ResolvedAgentProfile, String> {
    let catalog = AvailableToolCatalog::metadata(available.iter().map(|tool| (*tool).clone()));
    resolve_profile(&catalog, policy, skills, availability)
}

#[cfg(test)]
pub(crate) fn select_definitions<'a>(
    available: &[&'a ToolDefinition],
    policy: &AgentActivation,
    skills: &crate::skills::SkillSnapshot,
    availability: &rustx_declarations::capabilities::availability::CapabilityAvailability,
) -> Result<Vec<&'a ToolDefinition>, String> {
    let profile = inspect_profile(available, policy, skills, availability)?;
    Ok(available
        .iter()
        .copied()
        .filter(|tool| {
            definition_route(&profile.routes, tool)
                .is_some_and(|route| route.direct == RouteStatus::Allowed)
        })
        .collect())
}
fn resolve_profile(
    available: &AvailableToolCatalog,
    policy: &AgentActivation,
    skills: &crate::skills::SkillSnapshot,
    availability: &rustx_declarations::capabilities::availability::CapabilityAvailability,
) -> Result<crate::runtime::agent_profile::ResolvedAgentProfile, String> {
    use crate::runtime::agent_profile::{AgentProfileAuthority, AgentScope, resolve_agent_profile};
    policy.validate()?;
    let profile = policy.profile.lower()?;
    Ok(resolve_agent_profile(
        &profile,
        &AgentProfileAuthority {
            tools: available,
            availability,
            skills,
            workflows: &policy.admitted_workflows,
            scope: AgentScope::Root,
        },
    )
    .with_root_agents(&policy.profile.agents, &policy.admitted_agents)
    .retain_supervision(policy.running_jobs, policy.running_delegates))
}
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::AgentActivation;
    use crate::tools::code_mode::NAME as WRAPPER;
    use rustx_declarations::capabilities::selection::{CodeMode, SourceExposure};
    fn select_tools(
        available: &[ToolRegistration],
        extensions: &[ToolRegistration],
        policy: &AgentActivation,
    ) -> Result<(super::AvailableToolCatalog, ToolRegistry), String> {
        let availability = available
            .iter()
            .filter_map(|entry| entry.definition.origin.source())
            .map(|id| {
                (
                    id,
                    rustx_declarations::capabilities::availability::CapabilitySourceState::Ready,
                )
            })
            .collect();
        super::select_tools(
            available,
            extensions,
            &std::collections::BTreeMap::new(),
            policy,
            &crate::skills::SkillSnapshot::default(),
            &availability,
        )
        .map(|(catalog, registry, _)| (catalog, registry))
    }
    use crate::runtime::identity::ToolId;
    use rustx_transcript::tools::deadline::ToolProgressCapability;
    use rustx_transcript::tools::types::{
        ToolDefinition, ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolOrigin,
        ToolReplayPolicy,
    };
    use {
        crate::tools::executor::{
            ToolExecutionContext, ToolExecutor, ToolRegistration, ToolRegistry,
        },
        rustx_host::tools::ToolExecutionHandle,
    };

    struct NoopTool;

    impl ToolExecutor for NoopTool {
        fn start<'a>(
            &'a self,
            _invocation: ToolInvocation,
            context: ToolExecutionContext<'a>,
        ) -> ToolExecutionHandle<'a> {
            ToolExecutionHandle::settled_by_operation(
                Box::pin(async {
                    ToolExecutionResult {
                        todo_effects: Vec::new(),
                        deliveries: Vec::new(),
                        status: ToolExecutionStatus::Success,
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

        fn progress_capability(&self) -> ToolProgressCapability {
            ToolProgressCapability::None
        }
    }

    fn definition(name: &str, origin: ToolOrigin) -> ToolDefinition {
        ToolDefinition {
            output_schema: None,
            id: ToolId::new(format!("tool-{name}")),
            name: name.to_owned(),
            description: format!("{name} tool"),
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false
            })
            .into(),
            execution_policy: rustx_transcript::tools::types::ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin,
        }
    }

    fn registry() -> ToolRegistry {
        let mut registry = ToolRegistry::new();
        for (name, origin) in [
            ("read", ToolOrigin::Builtin),
            ("bash", ToolOrigin::Builtin),
            (
                "search",
                ToolOrigin::Mcp {
                    server_id: crate::runtime::identity::McpServerId::new("search"),
                    source: None,
                    annotations: None,
                    plugin: None,
                },
            ),
        ] {
            registry
                .register(definition(name, origin), Arc::new(NoopTool))
                .expect("test Tool registration");
        }
        registry
    }

    fn names(registry: &ToolRegistry) -> Vec<String> {
        registry.names().into_iter().map(str::to_owned).collect()
    }

    fn registrations() -> Vec<ToolRegistration> {
        registry().registrations()
    }

    fn profile(native: &[&str]) -> AgentActivation {
        let mut result = AgentActivation::default();
        result.profile.tools.native = native
            .iter()
            .map(|name| ((*name).into(), SourceExposure::Direct))
            .collect();
        result
    }

    #[test]
    fn resource_existence_grants_no_root_tool_authority() {
        let (available, active) = select_tools(&registrations(), &[], &profile(&[])).unwrap();
        assert_eq!(available.definitions().len(), 3);
        assert_eq!(names(&active), [] as [&str; 0]);
        assert!(available.script_registry.is_empty());
    }

    #[test]
    fn global_mode_projects_native_dispatch_and_script_access_together() {
        let mut intent = profile(&["read"]);
        intent
            .profile
            .tools
            .native
            .insert("bash".into(), SourceExposure::CodeMode);
        for (mode, direct, script) in [
            (CodeMode::Direct, vec!["read"], vec![]),
            (
                CodeMode::Hybrid,
                vec!["read", "tool_search", WRAPPER],
                vec!["read", "bash"],
            ),
            (
                CodeMode::CodeOnly,
                vec!["tool_search", WRAPPER],
                vec!["read", "bash"],
            ),
        ] {
            intent.profile.tools.mode = mode;
            let (catalog, active) = select_tools(&registrations(), &[], &intent).unwrap();
            assert_eq!(names(&active), direct);
            assert_eq!(names(&catalog.script_registry), script);
        }
    }

    #[test]
    fn workflow_exposure_respects_agent_mode_and_never_falls_back_to_direct() {
        use rustx_declarations::capabilities::selection::ToolExposure;
        let id = rustx_transcript::runtime::workflow::WorkflowId::parse("review").unwrap();
        let mut workflow = definition("review", ToolOrigin::Builtin);
        workflow.id = crate::tools::native::workflow_tool_id(&id);
        let available = [ToolRegistration::plain(workflow, Arc::new(NoopTool))];
        let mut intent = profile(&[]);
        for (mode, exposure, direct, script) in [
            (
                CodeMode::Direct,
                ToolExposure::Direct,
                vec!["review"],
                vec![],
            ),
            (CodeMode::Direct, ToolExposure::CodeMode, vec![], vec![]),
            (
                CodeMode::Hybrid,
                ToolExposure::Direct,
                vec!["tool_search", WRAPPER],
                vec!["review"],
            ),
            (
                CodeMode::Hybrid,
                ToolExposure::CodeMode,
                vec!["tool_search", WRAPPER],
                vec!["review"],
            ),
            (
                CodeMode::CodeOnly,
                ToolExposure::CodeMode,
                vec!["tool_search", WRAPPER],
                vec!["review"],
            ),
        ] {
            intent.admitted_workflows.insert(id.clone(), exposure);
            intent.profile.tools.mode = mode;
            let (catalog, active) = select_tools(&available, &[], &intent).unwrap();
            assert_eq!(names(&active), direct);
            assert_eq!(names(&catalog.script_registry), script);
        }
    }

    #[test]
    fn only_exposes_admitted_host_and_workflow_executors_to_scripts() {
        let id = rustx_transcript::runtime::workflow::WorkflowId::parse("review").unwrap();
        let mut workflow = definition("review", ToolOrigin::Builtin);
        workflow.id = crate::tools::native::workflow_tool_id(&id);
        let host = definition(
            "lookup",
            ToolOrigin::Host {
                namespace: None,
                name: "lookup".into(),
            },
        );
        let available =
            [host, workflow].map(|tool| ToolRegistration::plain(tool, Arc::new(NoopTool)));
        let mut intent = profile(&[]);
        intent.profile.tools.mode = CodeMode::CodeOnly;
        let (pending, _) = select_tools(&available, &[], &intent).unwrap();
        assert_eq!(names(&pending.script_registry), ["lookup"]);
        intent.admitted_workflows.insert(
            id,
            rustx_declarations::capabilities::selection::ToolExposure::Direct,
        );
        let (catalog, direct) = select_tools(&available, &[], &intent).unwrap();
        assert_eq!(names(&direct), ["tool_search", WRAPPER]);
        assert_eq!(names(&catalog.script_registry), ["lookup", "review"]);
        for (entry, original) in catalog
            .script_registry
            .registrations()
            .iter()
            .zip(&available)
        {
            assert!(Arc::ptr_eq(&entry.executor, &original.executor));
        }
    }

    #[test]
    fn native_whitelist_selects_exactly_and_preserves_invocation_policy() {
        let (available, active) = select_tools(&registrations(), &[], &profile(&["read"])).unwrap();
        assert_eq!(names(&active), ["read", "tool_search", WRAPPER]);
        assert_eq!(active.definitions()[0], available.definitions()[0]);
        for name in ["missing", "todo_write", "workflow_output"] {
            assert!(select_tools(&registrations(), &[], &profile(&[name])).is_err());
        }
    }

    #[test]
    fn source_policy_exposes_direct_tools_or_code_mode_by_policy() {
        use rustx_declarations::capabilities::selection::{
            SourcePolicyDocument, SourceToolSelection,
        };
        let source = rustx_declarations::capabilities::source::ToolSourceId::Mcp(
            crate::runtime::identity::McpServerId::new("search"),
        );
        let exact = SourceToolSelection::exact(vec!["search".into()]).unwrap();
        let policy = |exposure, selection| SourcePolicyDocument {
            exposure,
            selection,
            resources: None,
            resume_code_mode: false,
            resume_code_tools: std::collections::BTreeSet::new(),
            tool_exposure: std::collections::BTreeMap::default(),
        };
        for (selection, expected) in [
            (
                SourcePolicyDocument::DIRECT_ALL,
                vec!["search", "tool_search", WRAPPER],
            ),
            (
                SourcePolicyDocument::direct(exact.clone()),
                vec!["search", "tool_search", WRAPPER],
            ),
            (
                policy(SourceExposure::CodeMode, exact.clone()),
                vec!["tool_search", WRAPPER],
            ),
            (
                policy(SourceExposure::CodeMode, SourceToolSelection::All),
                vec!["tool_search", WRAPPER],
            ),
            (policy(SourceExposure::Disabled, exact), vec![]),
            (
                policy(SourceExposure::Disabled, SourceToolSelection::All),
                vec![],
            ),
        ] {
            let mut intent = profile(&[]);
            intent
                .profile
                .tools
                .sources
                .insert(source.clone(), selection);
            let (_, active) = select_tools(&registrations(), &[], &intent).unwrap();
            assert_eq!(names(&active), expected);
        }
        let mut intent = profile(&[]);
        intent.profile.tools.sources.insert(
            source,
            SourcePolicyDocument::direct(
                SourceToolSelection::exact(vec!["missing".into()]).unwrap(),
            ),
        );
        assert!(select_tools(&registrations(), &[], &intent).is_err());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn available_catalog_retains_captured_mcp_contract_for_workflow_fixed_calls() {
        use crate::runtime::identity::ToolCallId;
        use crate::tools::executor::PreflightOutcome;
        use rustx_transcript::tools::types::{ToolCall, ToolInvocationId};

        for selected in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("business.json");
            std::fs::write(
                &path,
                serde_json::json!({
                    "type": "object", "properties": {
                        "arguments": {"type": "integer"},
                        "business_mode": {"type": "string"},
                    },
                    "required": ["arguments", "business_mode"],
                    "additionalProperties": false,
                })
                .to_string(),
            )
            .unwrap();
            let server_id = crate::runtime::identity::McpServerId::new("search");
            let mut definition = definition(
                "search",
                ToolOrigin::Mcp {
                    server_id: server_id.clone(),
                    source: None,
                    annotations: None,
                    plugin: None,
                },
            );
            let mut intent = profile(&[]);
            if selected {
                intent.profile.tools.sources.insert(
                    rustx_declarations::capabilities::source::ToolSourceId::Mcp(server_id),
                    rustx_declarations::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
                );
            }
            let uri = url::Url::from_file_path(&path).unwrap().to_string();
            definition.input_schema = serde_json::json!({
                "type": "object", "$ref": uri,
            })
            .into();
            let error = select_tools(
                &[ToolRegistration::plain(
                    definition.clone(),
                    Arc::new(NoopTool),
                )],
                &[],
                &intent,
            )
            .expect_err("a reference URI does not authorize resource retrieval");
            assert!(error.contains("does not fetch resources"));

            let mut captured: serde_json::Value =
                serde_json::from_reader(std::fs::File::open(&path).unwrap()).unwrap();
            captured["$id"] = serde_json::json!(uri);
            definition.input_schema = serde_json::json!({
                "type": "object", "$ref": uri, "$defs": {"captured": captured},
            })
            .into();
            let registration = ToolRegistration::plain(definition.clone(), Arc::new(NoopTool));
            std::fs::remove_file(path).unwrap();
            let (available, active) = select_tools(&[registration], &[], &intent).unwrap();
            let business = serde_json::json!({
                "arguments": 1, "business_mode": "authored business value",
            });
            let invocation_id = ToolInvocationId::Workflow {
                node: Box::new(rustx_transcript::runtime::workflow::test_instance(
                    "review", "search",
                )),
                retry: 0,
            };
            let prepared = available
                .registration(&definition)
                .unwrap()
                .prepare_fixed(invocation_id.clone(), &definition, &business)
                .unwrap();
            let PreflightOutcome::Ready(prepared) = prepared else {
                panic!("available Workflow leaf must retain its captured contract");
            };
            assert_eq!(prepared.invocation.arguments, business);
            let invalid = serde_json::json!({
                "arguments": "not an integer", "business_mode": "authored business value",
            });
            assert!(matches!(
                available
                    .registration(&definition)
                    .unwrap()
                    .prepare_fixed(invocation_id, &definition, &invalid)
                    .unwrap(),
                PreflightOutcome::Rejected { .. }
            ));
            if selected {
                let active = ToolRegistry::from_registrations(active.registrations()).unwrap();
                assert_eq!(active.model_definitions().len(), 3);
                assert!(matches!(
                    active
                        .preflight(&ToolCall {
                            id: ToolCallId::new("model-call"),
                            tool_id: definition.id.clone(),
                            name: definition.name.clone(),
                            arguments: business,
                            arguments_error: None,
                        })
                        .unwrap(),
                    PreflightOutcome::Ready(_)
                ));
                assert!(matches!(
                    active
                        .preflight(&ToolCall {
                            id: ToolCallId::new("invalid-model-call"),
                            tool_id: definition.id.clone(),
                            name: definition.name.clone(),
                            arguments: invalid,
                            arguments_error: None,
                        })
                        .unwrap(),
                    PreflightOutcome::Rejected { .. }
                ));
            } else {
                assert_eq!(names(&active), [] as [&str; 0]);
            }
        }
    }

    #[test]
    fn plugin_tools_require_the_profile_plugin_and_are_not_ordinary_tools() {
        let extension = [ToolRegistration::plain(
            crate::tools::native::todo_tool_definition(),
            Arc::new(NoopTool),
        )];
        let mut intent = profile(&[]);
        let todo = crate::tools::native::TODO_TOOL_NAME;
        assert_eq!(
            names(
                &select_tools(&registrations(), &extension, &intent)
                    .unwrap()
                    .1
            ),
            [] as [&str; 0]
        );
        intent
            .profile
            .tools
            .native
            .insert("todo".into(), SourceExposure::Direct);
        let (available, active) = select_tools(&registrations(), &extension, &intent).unwrap();
        assert_eq!(names(&active), [todo, "tool_search", WRAPPER]);
        assert!(!available.definition_refs().any(|tool| tool.name == todo));
        intent
            .profile
            .tools
            .native
            .insert("todo".into(), SourceExposure::CodeMode);
        let (available, active) = select_tools(&registrations(), &extension, &intent).unwrap();
        assert_eq!(names(&active), ["tool_search", WRAPPER]);
        assert_eq!(names(&available.script_registry), [todo]);
        intent
            .profile
            .tools
            .native
            .insert(todo.into(), SourceExposure::Direct);
        assert!(intent.validate().unwrap_err().contains("Plugin"));
    }

    #[test]
    fn dispatch_allowlists_do_not_expose_child_or_workflow_private_tools() {
        use rustx_events::runtime::subagent::SubagentName;
        use rustx_transcript::runtime::workflow::WorkflowId;
        let agent = SubagentName::parse("reviewer").unwrap();
        let workflow = WorkflowId::parse("review").unwrap();
        let mut run = definition("review", ToolOrigin::Builtin);
        run.id = crate::tools::native::workflow_tool_id(&workflow);
        let available = crate::tools::native::AGENT_CONTROL_TOOL_NAMES
            .into_iter()
            .map(|name| definition(name, ToolOrigin::Builtin))
            .chain([run, definition("private", ToolOrigin::Builtin)])
            .map(|tool| ToolRegistration::plain(tool, Arc::new(NoopTool)))
            .collect::<Vec<_>>();
        let mut intent = profile(&[]);
        intent.profile.tools.mode = CodeMode::Direct;
        intent.admitted_agents.insert(agent.clone());
        assert!(select_tools(&available, &[], &intent).unwrap().1.is_empty());
        intent.admitted_workflows.insert(
            workflow,
            rustx_declarations::capabilities::selection::ToolExposure::Direct,
        );
        let (catalog, active) = select_tools(&available, &[], &intent).unwrap();
        assert_eq!(names(&active), ["review"]);
        assert!(
            catalog
                .definitions()
                .iter()
                .all(|tool| !crate::tools::native::is_agent_control(&tool.name))
        );
        intent.profile.agents = vec![agent];
        assert!(intent.profile.tools.native.is_empty());
        let (_, active) = select_tools(&available, &[], &intent).unwrap();
        assert_eq!(
            names(&active),
            [
                "agent__spawn",
                "agent__list",
                "agent__send",
                "agent__answer",
                "agent__stop",
                "review"
            ]
        );
        for control in crate::tools::native::AGENT_CONTROL_TOOL_NAMES {
            let mut authored = intent.clone();
            authored
                .profile
                .tools
                .native
                .insert(control.into(), SourceExposure::Direct);
            assert!(
                authored
                    .validate()
                    .unwrap_err()
                    .contains("composed automatically"),
                "{control}"
            );
            assert!(
                select_tools(&available, &[], &authored).is_err(),
                "{control}"
            );
        }
    }

    #[test]
    fn reserved_names_are_rejected_even_when_the_profile_selects_nothing() {
        for origin in [
            ToolOrigin::Builtin,
            ToolOrigin::Mcp {
                server_id: crate::runtime::identity::McpServerId::new("server"),
                source: None,
                annotations: None,
                plugin: None,
            },
        ] {
            let registrations = [ToolRegistration::plain(
                definition(
                    rustx_transcript::runtime::workflow::WORKFLOW_OUTPUT_TOOL_NAME,
                    origin,
                ),
                Arc::new(NoopTool),
            )];
            assert!(
                select_tools(&registrations, &[], &profile(&[]))
                    .unwrap_err()
                    .contains("workflow_output")
            );
        }
    }

    #[test]
    fn conversation_history_tools_route_through_capture_and_routed_registries() {
        let available: Vec<_> = crate::tools::native::definitions(
            crate::tools::native::NativeToolPolicies::default(),
            &crate::runtime::subagent::AgentCatalog::empty(),
        )
        .into_iter()
        .map(|(definition, _)| ToolRegistration::plain(definition, Arc::new(NoopTool)))
        .collect();
        for (mode, expect_direct, expect_script) in [
            (CodeMode::Direct, true, false),
            (CodeMode::Hybrid, false, true),
            (CodeMode::CodeOnly, false, true),
        ] {
            let mut policy = AgentActivation::default();
            policy.profile.tools.mode = mode;
            let (catalog, direct) = select_tools(&available, &[], &policy).expect("select tools");
            for name in crate::tools::native::CONVERSATION_HISTORY_TOOL_NAMES {
                assert_eq!(
                    direct.names().contains(&name),
                    expect_direct,
                    "{name} direct in {mode:?}"
                );
                assert_eq!(
                    catalog.script_registry.names().contains(&name),
                    expect_script,
                    "{name} script in {mode:?}"
                );
            }
        }
    }
}

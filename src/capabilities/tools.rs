//! Profile-owned Tool exposure and global invocation-policy preservation.
//! Discovery and materialization do not grant model-facing authority. Plugins
//! and Agent/Workflow dispatch are independently selected by the same profile.

use std::collections::{BTreeMap, BTreeSet};

use crate::tools::executor::{ToolRegistration, ToolRegistry, ValidatedToolRegistration};
use crate::tools::types::ToolDefinition;

/// Startup activation controls supplied by current runtime/project settings
/// and CLI options. They are never Session-persisted.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentActivation {
    /// Complete root profile intent, independent of admitted catalogs.
    pub profile: crate::local_runtime::config::AgentProfileDocument,
    pub admitted_agents: BTreeSet<crate::runtime::subagent::SubagentName>,
    pub admitted_workflows: BTreeSet<crate::runtime::workflow::WorkflowId>,
    /// Skill selections of admitted Named Agents/Workflow nodes for capture
    /// comparison. Each Agent prepares its own selected dependency environment.
    pub delegated_skills: Vec<crate::runtime::agent_profile::AgentSkillSelection>,
}

impl Default for AgentActivation {
    fn default() -> Self {
        Self {
            profile: crate::local_runtime::config::builtin_root_profile(),
            admitted_agents: BTreeSet::new(),
            admitted_workflows: BTreeSet::new(),
            delegated_skills: Vec::new(),
        }
    }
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
    } else {
        None
    }
}

/// Rejects an ordinary selection entry that names an extension-provided Tool.
fn reject_extension_tool(name: &str, label: &str) -> Result<(), String> {
    match extension_provided_tool(name) {
        None => Ok(()),
        Some(extension) => Err(format!(
            "Tool {label} entry {name:?} is provided by the {extension:?} Plugin; configure plugins.{extension}.enabled instead"
        )),
    }
}

impl AgentActivation {
    pub(crate) fn selects_root_skill(&self, package: &crate::skills::SkillPackage) -> bool {
        self.profile.skills.as_ref().map_or_else(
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
        self.profile.tools.validate_spelling()?;
        for name in &self.profile.tools.builtin {
            reject_extension_tool(name, "profile selection")?;
        }
        Ok(())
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
    /// Validated, generation-owned Resources capability facts. Presence here
    /// permits profile resolution; only source-wide selection grants access.
    resource_sources: BTreeSet<super::ToolSourceId>,
}

impl PartialEq for AvailableToolCatalog {
    fn eq(&self, other: &Self) -> bool {
        self.tools == other.tools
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
            resource_sources: BTreeSet::new(),
        }
    }

    /// Creates an available catalog from captured executable contracts in
    /// deterministic registration order. This projection performs no I/O.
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
            resource_sources: BTreeSet::new(),
        }
    }

    pub(crate) fn with_resource_sources(mut self, sources: BTreeSet<super::ToolSourceId>) -> Self {
        self.resource_sources = sources;
        self
    }

    /// Sources with validated execution bindings eligible for a Resources grant.
    #[must_use]
    pub fn resource_sources(&self) -> &BTreeSet<super::ToolSourceId> {
        &self.resource_sources
    }

    /// The exact executable registrations of this authorized generation.
    /// Model exposure is independently selected and never widened here.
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

    /// Every available Tool definition, including inactive definitions.
    #[must_use]
    /// Borrowed canonical definitions; observation never clones the whole registry.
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
    // Root MCP selection is optional availability, not a frozen child's
    // exact executable contract. Keep its typed diagnostic and frozen intent
    // while failed sources contribute no declarations. Undefined
    // selections, missing exact tools in a complete catalog, and other profile errors
    // remain fatal. An enabled Workflow that is not admitted is off.
    if let Some(diagnostic) = profile.diagnostics.iter().find(|diagnostic| {
        !matches!(
            diagnostic,
            crate::runtime::agent_profile::AgentProfileDiagnostic::WorkflowUnavailable { .. }
                | crate::runtime::agent_profile::AgentProfileDiagnostic::Tool(
                    super::selection::ToolSelectionError::SourceUnavailable {
                        source: super::ToolSourceId::Mcp(_),
                        reason: super::selection::SourceResolutionFailure::Unavailable { .. },
                        ..
                    }
                )
        )
    }) {
        use super::selection::{SourceResolutionFailure, ToolSelectionError};
        use crate::runtime::agent_profile::AgentProfileDiagnostic;

        let mut failure = format!(
            "selected Agent capability cannot be admitted: {:?}",
            diagnostic.redacted()
        );
        if let AgentProfileDiagnostic::Tool(ToolSelectionError::SourceUnavailable {
            source: super::ToolSourceId::ManagedPython(_),
            reason: SourceResolutionFailure::Unavailable { reason },
            ..
        }) = diagnostic
        {
            // Managed source availability already owns the bounded,
            // credential-redacted diagnostic for this exact package.
            failure.push_str("; ");
            failure.push_str(reason);
        }
        return Err(failure);
    }
    Ok(())
}

/// Applies the bounded startup selection pipeline to one complete available
/// registration set, then composes the extension-provided Tool surfaces of
/// the same Agent composition (Issue #259).
///
/// The returned registry contains only active Tools. The available catalog
/// contains every provided *ordinary* available Tool and is safe to project
/// independently.
///
/// `extensions` is deliberately outside the catalog. The available catalog is
/// the ordinary capability universe — it is what `--tools`, `--exclude-tools`,
/// a role's `tools.builtin`, and a Workflow capability selection resolve
/// against — and an extension Tool is not selectable through any of them. It
/// still passes the same per-registration validation and the same final
/// registry identity check, so it can never shadow or be shadowed by an
/// ordinary capability of the same name.
pub(crate) fn select_tools(
    available: &[ToolRegistration],
    extensions: &[ToolRegistration],
    resource_bindings: &BTreeMap<super::ToolSourceId, crate::tools::mcp::McpResourceBinding>,
    policy: &AgentActivation,
    skills: &crate::skills::SkillSnapshot,
    availability: &super::CapabilityAvailability,
) -> Result<
    (
        AvailableToolCatalog,
        ToolRegistry,
        crate::runtime::agent_profile::ResolvedAgentProfile,
    ),
    String,
> {
    // Validate every candidate before projecting availability. Selection can
    // intentionally hide ordinary tools (an empty or a strict
    // allowlist), but it must never hide an identity collision with a
    // runtime-owned protocol name.
    let mut captured = Vec::with_capacity(available.len() + extensions.len());
    for registration in available.iter().chain(extensions) {
        if let crate::tools::ToolOrigin::Host { namespace, name } = &registration.definition.origin
        {
            for other in available.iter().chain(extensions) {
                if other.definition.id == registration.definition.id {
                    continue;
                }
                let (other_namespace, other_name) = match &other.definition.origin {
                    crate::tools::ToolOrigin::Builtin => (None, other.definition.name.as_str()),
                    crate::tools::ToolOrigin::Mcp { server_id, .. } => {
                        (Some(server_id.as_str()), other.definition.name.as_str())
                    }
                    crate::tools::ToolOrigin::ManagedPython { package } => {
                        (Some(package.as_str()), other.definition.name.as_str())
                    }
                    crate::tools::ToolOrigin::Host { namespace, name } => {
                        (namespace.as_deref(), name.as_str())
                    }
                };
                if namespace.as_deref() == other_namespace && name == other_name {
                    return Err("Host Tool collides with an effective capability identity".into());
                }
            }
        }

        // Validate each available capability even when activation hides it.
        // A one-entry registry reuses native registration validation without
        // treating same-name, source-qualified available tools as collisions.
        let validated = ToolRegistry::from_registrations([registration.clone()])
            .map_err(|error| format!("available Tool selection is invalid: {error}"))?;
        captured.extend(validated.validated_registrations());
    }
    // Available tools also execute as fixed Workflow leaves. Keep the exact
    // captured validators rather than discarding them after validation, and
    // reuse the same capture when projecting the model-facing active set.
    let extensions = captured.split_off(available.len());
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
    let available = captured
        .into_iter()
        .map(ValidatedToolRegistration::into_registration)
        .collect::<Vec<_>>();
    let extensions = extensions
        .into_iter()
        .map(ValidatedToolRegistration::into_registration)
        .collect::<Vec<_>>();
    let definitions = available
        .iter()
        .map(|registration| &registration.definition)
        .collect::<Vec<_>>();
    let profile = resolve_profile(&available_catalog, policy, skills, availability)?;
    validate_root_selection(&profile)?;
    let selected = selected_definitions(&definitions, &profile);
    let plugin_tools = crate::extensions::composed_extension_tool_names(&profile.extensions);
    let resource_tools = crate::tools::mcp::resource_definitions(
        resource_bindings
            .iter()
            .filter(|(source, _)| profile.resource_sources.contains(*source))
            .map(|(source, binding)| (source.clone(), binding.clone()))
            .collect(),
    );
    let registrations = selected
        .into_iter()
        .map(|definition| {
            available
                .iter()
                .find(|registration| std::ptr::eq(&raw const registration.definition, definition))
                .expect("selected available definition")
                .clone()
        })
        // The composition, and the reason it is an append rather than a
        // filter pass: no ordinary selection outcome — an empty whitelist, an exact
        // allowlist, an exclusion — participates in whether an extension
        // Tool is active. The frozen extension composition already decided.
        .chain(
            extensions
                .iter()
                .filter(|registration| plugin_tools.contains(&registration.definition.name))
                .cloned(),
        )
        .chain(resource_tools)
        .chain(
            profile
                .tool_selection
                .iter()
                .any(|selector| {
                    matches!(
                        selector,
                        super::selection::AgentToolSelection::CodeMode { .. }
                    )
                })
                .then(crate::tools::code_mode::registration),
        );
    let active = ToolRegistry::from_registrations(registrations)
        .map_err(|error| format!("active Tool selection is invalid: {error}"))?;
    Ok((available_catalog, active, profile))
}

pub(crate) fn inspect_profile(
    available: &[&ToolDefinition],
    policy: &AgentActivation,
    skills: &crate::skills::SkillSnapshot,
    availability: &super::CapabilityAvailability,
) -> Result<crate::runtime::agent_profile::ResolvedAgentProfile, String> {
    let catalog = AvailableToolCatalog::metadata(available.iter().map(|tool| (*tool).clone()));
    resolve_profile(&catalog, policy, skills, availability)
}

#[cfg(test)]
pub(crate) fn select_definitions<'a>(
    available: &[&'a ToolDefinition],
    policy: &AgentActivation,
    skills: &crate::skills::SkillSnapshot,
    availability: &super::CapabilityAvailability,
) -> Result<Vec<&'a ToolDefinition>, String> {
    let profile = inspect_profile(available, policy, skills, availability)?;
    Ok(selected_definitions(available, &profile))
}
fn resolve_profile(
    available: &AvailableToolCatalog,
    policy: &AgentActivation,
    skills: &crate::skills::SkillSnapshot,
    availability: &super::CapabilityAvailability,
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
    .with_root_agents(&policy.profile.agents, &policy.admitted_agents))
}
fn selected_definitions<'a>(
    available: &[&'a ToolDefinition],
    profile: &crate::runtime::agent_profile::ResolvedAgentProfile,
) -> Vec<&'a ToolDefinition> {
    available
        .iter()
        .copied()
        .filter(|definition| {
            profile.tools.iter().any(|tool| tool.id == definition.id)
                || profile
                    .workflows
                    .iter()
                    .any(|id| definition.id == crate::tools::native::workflow_tool_id(id))
                || (!profile.agents.is_empty()
                    && definition.origin == crate::tools::types::ToolOrigin::Builtin
                    && crate::tools::native::is_agent_control(&definition.name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::AgentActivation;
    fn select_tools(
        available: &[ToolRegistration],
        extensions: &[ToolRegistration],
        policy: &AgentActivation,
    ) -> Result<(super::AvailableToolCatalog, ToolRegistry), String> {
        let availability = available
            .iter()
            .filter_map(|entry| entry.definition.origin.source())
            .map(|id| (id, crate::capabilities::CapabilitySourceState::Ready))
            .collect();
        super::select_tools(
            available,
            extensions,
            &std::collections::BTreeMap::new(),
            policy,
            &crate::skills::SkillSnapshot::new(Vec::new()),
            &availability,
        )
        .map(|(catalog, registry, _)| (catalog, registry))
    }
    use crate::runtime::identity::ToolId;
    use crate::tools::deadline::ToolProgressCapability;
    use crate::tools::executor::{
        ToolExecutionContext, ToolExecutionHandle, ToolExecutor, ToolRegistration, ToolRegistry,
    };
    use crate::tools::types::{
        ToolDefinition, ToolExecutionResult, ToolExecutionStatus, ToolInvocation, ToolOrigin,
        ToolReplayPolicy,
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
            id: ToolId::new(format!("tool-{name}")),
            name: name.to_owned(),
            description: format!("{name} tool"),
            input_schema: serde_json::json!({
                "type": "object",
                "additionalProperties": false
            })
            .into(),
            execution_policy: crate::tools::types::ToolExecutionPolicy::ForegroundOnly,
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
        result.profile.tools.builtin = native.iter().map(|name| (*name).into()).collect();
        result
    }

    #[test]
    fn resource_existence_grants_no_root_tool_authority() {
        let (available, active) = select_tools(&registrations(), &[], &profile(&[])).unwrap();
        assert_eq!(available.definitions().len(), 3);
        assert!(active.is_empty());
    }

    #[test]
    fn native_whitelist_selects_exactly_and_preserves_invocation_policy() {
        let (available, active) = select_tools(&registrations(), &[], &profile(&["read"])).unwrap();
        assert_eq!(names(&active), ["read"]);
        assert_eq!(active.definitions()[0], available.definitions()[0]);
        for name in ["missing", "todo", "workflow_output"] {
            assert!(select_tools(&registrations(), &[], &profile(&[name])).is_err());
        }
    }

    #[test]
    fn source_policy_exposes_direct_tools_or_code_mode_by_policy() {
        use crate::capabilities::selection::{
            SourceExposure, SourcePolicyDocument, SourceToolSelection,
        };
        let source = crate::capabilities::ToolSourceId::Mcp(
            crate::runtime::identity::McpServerId::new("search"),
        );
        let exact = SourceToolSelection::exact(vec!["search".into()]).unwrap();
        for (selection, expected) in [
            (SourcePolicyDocument::DIRECT_ALL, vec!["search"]),
            (SourcePolicyDocument::direct(exact.clone()), vec!["search"]),
            (
                SourcePolicyDocument {
                    exposure: SourceExposure::CodeMode,
                    selection: exact.clone(),
                },
                vec!["code_mode"],
            ),
            (
                SourcePolicyDocument {
                    exposure: SourceExposure::CodeMode,
                    selection: SourceToolSelection::All,
                },
                vec!["code_mode"],
            ),
            (
                SourcePolicyDocument {
                    exposure: SourceExposure::Disabled,
                    selection: exact,
                },
                vec![],
            ),
            (
                SourcePolicyDocument {
                    exposure: SourceExposure::Disabled,
                    selection: SourceToolSelection::All,
                },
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
    #[allow(clippy::too_many_lines)] // Frozen contracts are checked through both available and active owners.
    fn available_catalog_retains_captured_mcp_contract_for_workflow_fixed_calls() {
        use crate::runtime::identity::ToolCallId;
        use crate::tools::executor::PreflightOutcome;
        use crate::tools::types::{ToolCall, ToolInvocationId};

        for selected in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("business.json");
            std::fs::write(
                &path,
                serde_json::json!({
                    "type": "object", "properties": {
                        "elevation_reason": {"type": "integer"},
                        "business_mode": {"type": "string"},
                    },
                    "required": ["elevation_reason", "business_mode"],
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
                    plugin: None,
                },
            );
            let mut intent = profile(&[]);
            if selected {
                intent.profile.tools.sources.insert(
                    crate::capabilities::ToolSourceId::Mcp(server_id),
                    crate::capabilities::selection::SourcePolicyDocument::DIRECT_ALL,
                );
            }
            let uri = url::Url::from_file_path(&path).unwrap().to_string();
            definition.input_schema = serde_json::json!({
                "type": "object", "$ref": uri,
            })
            .into();
            // An available declaration is compiled before active projection.
            // Neither selected nor unselected tools can grant host-file access.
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

            // Resource bytes are captured by the owner, outside compilation,
            // and delivered with their original identity in a closed document.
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
                "elevation_reason": 1, "business_mode": "authored business value",
            });
            let invocation_id = ToolInvocationId::Workflow {
                node: Box::new(crate::runtime::workflow::test_instance("review", "search")),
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
            assert_eq!(prepared.elevation_reason, None);
            let invalid = serde_json::json!({
                "elevation_reason": "not an integer", "business_mode": "authored business value",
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
                // Reprojection and model observation must reuse the same frozen
                // owner-supplied resource capture without host retrieval.
                let active = ToolRegistry::from_registrations(active.registrations()).unwrap();
                assert_eq!(active.model_definitions().len(), 1);
                assert!(matches!(
                    active
                        .preflight(&ToolCall {
                            id: ToolCallId::new("model-call"),
                            tool_id: definition.id.clone(),
                            name: definition.name.clone(),
                            arguments: serde_json::json!({"arguments": business}),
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
                            arguments: serde_json::json!({"arguments": invalid}),
                            arguments_error: None,
                        })
                        .unwrap(),
                    PreflightOutcome::Rejected { .. }
                ));
            } else {
                assert!(active.is_empty());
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
        assert!(
            select_tools(&registrations(), &extension, &intent)
                .unwrap()
                .1
                .is_empty()
        );
        intent.profile.extensions.todo.enabled = true;
        let (available, active) = select_tools(&registrations(), &extension, &intent).unwrap();
        assert_eq!(names(&active), ["todo"]);
        assert!(
            !available
                .definitions()
                .iter()
                .any(|tool| tool.name == "todo")
        );
        intent.profile.tools.builtin.push("todo".into());
        assert!(intent.validate().unwrap_err().contains("Plugin"));
    }

    /// Issue #462 A02/A04/A05/A06/A15: the Agent control group is composed
    /// from the Root `agents` admission alone. Discovered-but-unselected
    /// definitions and Workflow-only admissions compose none of it; an empty
    /// ordinary selection does not suppress it; no ordinary selection can
    /// author any of its five names.
    #[test]
    fn dispatch_allowlists_do_not_expose_child_or_workflow_private_tools() {
        use crate::runtime::subagent::SubagentName;
        use crate::runtime::workflow::WorkflowId;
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
        intent.admitted_agents.insert(agent.clone());
        intent.admitted_workflows.insert(workflow.clone());
        // Discovered and admissible, but not selected by `agents`.
        assert!(select_tools(&available, &[], &intent).unwrap().1.is_empty());
        // A Workflow-only admission is not a Root Agent admission.
        intent.profile.workflows = vec![workflow];
        let (catalog, active) = select_tools(&available, &[], &intent).unwrap();
        assert_eq!(names(&active), ["review"]);
        // The composed group never enters the ordinary selectable universe.
        assert!(
            catalog
                .definitions()
                .iter()
                .all(|tool| !crate::tools::native::is_agent_control(&tool.name))
        );
        intent.profile.agents = vec![agent];
        assert_eq!(intent.profile.tools.builtin, [] as [std::string::String; 0]);
        let (_, active) = select_tools(&available, &[], &intent).unwrap();
        assert_eq!(
            names(&active),
            [
                "subagent",
                "list_agents",
                "send_message",
                "wait_agent",
                "interrupt_agent",
                "review"
            ]
        );
        for control in crate::tools::native::AGENT_CONTROL_TOOL_NAMES {
            let mut authored = intent.clone();
            authored.profile.tools.builtin = vec![control.into()];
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
                plugin: None,
            },
        ] {
            let registrations = [ToolRegistration::plain(
                definition(crate::tools::executor::WORKFLOW_OUTPUT_TOOL_NAME, origin),
                Arc::new(NoopTool),
            )];
            assert!(
                select_tools(&registrations, &[], &profile(&[]))
                    .unwrap_err()
                    .contains("workflow_output")
            );
        }
    }
}

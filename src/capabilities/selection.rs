//! Source-qualified selection from one immutable capability generation.
use super::{AvailableToolCatalog, CapabilityAvailability, CapabilitySourceState, ToolSourceId};
use crate::tools::types::{ToolDefinition, ToolOrigin};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use rustx_types::capabilities::selection::{
    BUILTIN_TOOL_NAMES, CodeMode, ExactToolSelector, NATIVE_GROUPS, RouteStatus, SourceDemand,
    SourceExposure, SourcePolicyDocument, SourceRoutes, SourceToolSelection, ToolExposure,
    ToolOwner, ToolRoute, ToolRouteProjection, ToolSelectionDocument,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuiltinSelectionClass {
    Ordinary,
    AgentControl,
    Derived,
    PluginOwned(&'static str),
    Unknown,
}

pub(crate) fn classify_builtin_selection(name: &str) -> BuiltinSelectionClass {
    if crate::tools::native::is_agent_control(name) {
        return BuiltinSelectionClass::AgentControl;
    }
    if let Some(extension) = super::extension_provided_tool(name) {
        return BuiltinSelectionClass::PluginOwned(extension);
    }
    if crate::tools::native::jobs::NAMES.contains(&name)
        || crate::tools::mcp::is_resource_tool(name)
        || name == crate::tools::code_mode::NAME
    {
        return BuiltinSelectionClass::Derived;
    }
    if BUILTIN_TOOL_NAMES.contains(&name) || NATIVE_GROUPS.contains(&name) {
        BuiltinSelectionClass::Ordinary
    } else {
        BuiltinSelectionClass::Unknown
    }
}

/// Typed facts for admission owners; they choose their own failure policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum SourceResolutionFailure {
    Undefined,
    Unprepared,
    Unavailable {
        #[serde(skip)]
        reason: String,
    },
}
impl std::fmt::Display for SourceResolutionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Undefined => f.write_str("source is not defined or discovered"),
            Self::Unprepared => f.write_str("source is eligible but not prepared"),
            Self::Unavailable { reason } => f.write_str(reason),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum ToolSelectionError {
    SourceUnavailable {
        selector: String,
        source: ToolSourceId,
        reason: SourceResolutionFailure,
    },
    ExactToolAbsent {
        source: ToolSourceId,
        name: String,
    },
    UnknownCapability {
        selector: String,
    },
}
impl ToolSelectionError {
    pub(crate) fn redacted(&self) -> Self {
        let mut fact = self.clone();
        if let Self::SourceUnavailable {
            reason: SourceResolutionFailure::Unavailable { reason },
            ..
        } = &mut fact
        {
            "source preparation failed".clone_into(reason);
        }
        fact
    }
}

impl std::fmt::Display for ToolSelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SourceUnavailable {
                selector,
                source,
                reason,
            } => write!(
                f,
                "{selector} requires unavailable source {source}: {reason}"
            ),
            Self::ExactToolAbsent { source, name } => write!(
                f,
                "ready source {source} does not publish exact Tool {name:?}"
            ),
            Self::UnknownCapability { selector } => write!(f, "unknown capability {selector}"),
        }
    }
}
impl std::error::Error for ToolSelectionError {}

/// Read whether one fully prepared generation can supply declarations.
///
/// # Errors
/// Returns the precise absence, authority, or materialization failure.
pub fn source_state(
    source: &ToolSourceId,
    availability: &CapabilityAvailability,
) -> Result<(), SourceResolutionFailure> {
    match availability.get(source) {
        None => Err(SourceResolutionFailure::Undefined),
        Some(CapabilitySourceState::Unprepared) => Err(SourceResolutionFailure::Unprepared),
        Some(CapabilitySourceState::Unavailable { reason }) => {
            Err(SourceResolutionFailure::Unavailable {
                reason: reason.clone(),
            })
        }
        Some(CapabilitySourceState::Ready) => Ok(()),
    }
}

/// Complete typed source resolution for later Agent/Workflow admission policy.
#[derive(Debug, PartialEq)]
pub enum SourceToolResolution<'a> {
    Unavailable(SourceResolutionFailure),
    Ready {
        selected: Vec<&'a ToolDefinition>,
        missing_exact: Vec<String>,
    },
}
/// Resolve source trust and exact identities without deciding admission policy.
pub fn resolve_source<'a>(
    source: &ToolSourceId,
    selection: &SourceToolSelection,
    definitions: impl IntoIterator<Item = &'a ToolDefinition>,
    availability: &CapabilityAvailability,
) -> SourceToolResolution<'a> {
    if let Err(reason) = source_state(source, availability) {
        return SourceToolResolution::Unavailable(reason);
    }
    let mut published: BTreeMap<_, _> = definitions
        .into_iter()
        .filter(|definition| definition.origin.source().as_ref() == Some(source))
        .map(|definition| (definition.source_local_name().to_owned(), definition))
        .collect();
    match selection {
        SourceToolSelection::All => SourceToolResolution::Ready {
            selected: published.into_values().collect(),
            missing_exact: Vec::new(),
        },
        SourceToolSelection::Exact(names) => {
            let mut selected = Vec::new();
            let mut missing_exact = Vec::new();
            for name in names.as_slice() {
                if let Some(tool) = published.remove(name) {
                    selected.push(tool);
                } else {
                    missing_exact.push(name.clone());
                }
            }
            selected.sort_by(|a, b| a.source_local_name().cmp(b.source_local_name()));
            missing_exact.sort();
            SourceToolResolution::Ready {
                selected,
                missing_exact,
            }
        }
    }
}

pub(crate) fn resolve_selector<'a>(
    selector: &ExactToolSelector,
    available: &'a AvailableToolCatalog,
    availability: &CapabilityAvailability,
) -> Result<&'a ToolDefinition, ToolSelectionError> {
    resolve_metadata(
        selector,
        available.tools().iter().map(|tool| &tool.definition),
        availability,
    )
}
pub(crate) fn resolve_metadata<'a>(
    selector: &ExactToolSelector,
    available: impl IntoIterator<Item = &'a ToolDefinition>,
    availability: &CapabilityAvailability,
) -> Result<&'a ToolDefinition, ToolSelectionError> {
    match selector {
        ExactToolSelector::Builtin { name } => available
            .into_iter()
            .find(|definition| definition.origin == ToolOrigin::Builtin && definition.name == *name)
            .ok_or_else(|| ToolSelectionError::UnknownCapability {
                selector: selector.canonical(),
            }),
        ExactToolSelector::Source { source_id, name } => {
            source_state(source_id, availability).map_err(|reason| {
                ToolSelectionError::SourceUnavailable {
                    selector: selector.canonical(),
                    source: source_id.clone(),
                    reason,
                }
            })?;
            available
                .into_iter()
                .find(|definition| {
                    definition.origin.source().as_ref() == Some(source_id)
                        && definition.source_local_name() == name
                })
                .ok_or_else(|| ToolSelectionError::ExactToolAbsent {
                    source: source_id.clone(),
                    name: name.clone(),
                })
        }
    }
}
/// A lookup never treats a rendered MCP alias as a native capability.
#[must_use]
pub fn definition_route<'a>(
    routes: &'a ToolRouteProjection,
    definition: &ToolDefinition,
) -> Option<&'a ToolRoute> {
    if let Some(source) = definition.origin.source() {
        return routes
            .sources
            .get(&source)?
            .tools
            .get(definition.source_local_name());
    }
    if matches!(definition.origin, ToolOrigin::Host { .. })
        || definition
            .id
            .as_str()
            .starts_with(crate::runtime::workflow::WORKFLOW_TOOL_ID_PREFIX)
    {
        return routes.registered.get(&definition.id);
    }
    routes.native.get(&definition.name)
}

pub(crate) fn automatic(mode: CodeMode) -> ToolExposure {
    if mode == CodeMode::Direct {
        ToolExposure::Direct
    } else {
        ToolExposure::CodeMode
    }
}

fn project_resources(
    source: &ToolSourceId,
    selection: &ToolSelectionDocument,
    catalog: &AvailableToolCatalog,
    status: RouteStatus,
) -> ToolRoute {
    use RouteStatus::{Allowed, Pending, Unresolved};
    let policy = &selection.sources[source];
    let configured = None;
    let owner = ToolOwner::McpResources;
    if !policy.allows_resources() {
        return ToolRoute::blocked(owner, configured, RouteStatus::MissingDependency);
    }
    if !matches!(status, Allowed | Pending) {
        return ToolRoute::blocked(owner, configured, status);
    }
    if status == Allowed && !catalog.resource_sources().contains(source) {
        return ToolRoute::blocked(owner, configured, Unresolved);
    }
    let group = automatic(selection.mode);
    let exposure = if policy.exposure == SourceExposure::Direct && group == ToolExposure::Direct {
        SourceExposure::Direct
    } else {
        SourceExposure::CodeMode
    };
    ToolRoute::project(owner, configured, exposure, selection.mode)
}

pub(crate) fn project_source(
    source: &ToolSourceId,
    selection: &ToolSelectionDocument,
    catalog: &AvailableToolCatalog,
    availability: &CapabilityAvailability,
    errors: &mut Vec<ToolSelectionError>,
) -> SourceRoutes {
    use RouteStatus::{Allowed, CodeModeOff, Disabled, Pending, Unresolved};
    let policy = &selection.sources[source];
    let demand = selection.demand(source);
    let mut tools = BTreeMap::new();
    let status = if !policy.is_enabled() {
        Disabled
    } else if demand == SourceDemand::None {
        if policy.demands(SourceExposure::CodeMode) {
            CodeModeOff
        } else {
            Disabled
        }
    } else {
        match resolve_source(
            source,
            &policy.selection,
            catalog.definition_refs(),
            availability,
        ) {
            SourceToolResolution::Unavailable(SourceResolutionFailure::Unprepared)
                if demand == SourceDemand::Lazy =>
            {
                Pending
            }
            SourceToolResolution::Unavailable(reason) => {
                errors.push(ToolSelectionError::SourceUnavailable {
                    selector: source.to_string(),
                    source: source.clone(),
                    reason,
                });
                Unresolved
            }
            SourceToolResolution::Ready {
                selected,
                missing_exact,
            } => {
                for name in missing_exact {
                    errors.push(ToolSelectionError::ExactToolAbsent {
                        source: source.clone(),
                        name,
                    });
                }
                for tool in selected {
                    let raw = tool.source_local_name();
                    tools.insert(
                        raw.to_owned(),
                        ToolRoute::project(
                            ToolOwner::Source,
                            policy.tool_exposure.get(raw).copied(),
                            policy.exposure_for(raw),
                            selection.mode,
                        ),
                    );
                }
                Allowed
            }
        }
    };
    let names = match &policy.selection {
        SourceToolSelection::Exact(names) => names.as_slice().iter().collect::<Vec<_>>(),
        SourceToolSelection::All => policy.tool_exposure.keys().collect(),
    };
    for name in names {
        tools.entry(name.clone()).or_insert_with(|| {
            let reason = match status {
                Allowed if policy.selection == SourceToolSelection::All => {
                    RouteStatus::UnmatchedOverride
                }
                Allowed => Unresolved,
                _ if policy.exposure_for(name) == SourceExposure::Disabled => Disabled,
                _ => status,
            };
            ToolRoute::blocked(
                ToolOwner::Source,
                policy.tool_exposure.get(name).copied(),
                reason,
            )
        });
    }
    let resources = project_resources(source, selection, catalog, status);
    let script = if status == Allowed && selection.mode == CodeMode::Direct {
        CodeModeOff
    } else {
        status
    };
    SourceRoutes {
        exposure: policy.exposure,
        demand,
        status,
        script,
        tools,
        resources,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::identity::McpServerId;
    use crate::tools::deadline::{
        ForegroundPolicy, ToolExecutionDeadlinePolicy, ToolProgressCapability,
    };
    use crate::tools::executor::{
        ToolExecutionContext, ToolExecutionHandle, ToolExecutor, ToolRegistration, ToolRegistry,
    };
    use crate::tools::types::*;
    use std::sync::Arc;

    struct Unused;
    impl ToolExecutor for Unused {
        fn start<'a>(
            &'a self,
            _: ToolInvocation,
            _: ToolExecutionContext<'a>,
        ) -> ToolExecutionHandle<'a> {
            panic!("selection never executes")
        }
        fn progress_capability(&self) -> ToolProgressCapability {
            ToolProgressCapability::None
        }
    }
    fn definition(origin: ToolOrigin) -> ToolDefinition {
        ToolDefinition {
            output_schema: None,
            id: crate::runtime::identity::ToolId::new(format!("{origin:?}")),
            name: "check".into(),
            description: "check".into(),
            input_schema: serde_json::json!({"type":"object","additionalProperties":false}).into(),
            execution_policy: ToolExecutionPolicy::ForegroundOnly,
            replay_policy: ToolReplayPolicy::Never,
            origin,
        }
    }

    #[test]
    fn qualified_selection_distinguishes_source_health_names_and_exact_identity() {
        let builtin = definition(ToolOrigin::Builtin);
        let server_id = McpServerId::new("python:check");
        let mcp = definition(ToolOrigin::Mcp {
            server_id: server_id.clone(),
            source: None,
            annotations: None,
            plugin: None,
        });
        let catalog = AvailableToolCatalog::new(
            [builtin.clone(), mcp.clone()]
                .into_iter()
                .flat_map(|definition| {
                    ToolRegistry::from_registrations([ToolRegistration::plain(
                        definition,
                        Arc::new(Unused),
                    )])
                    .unwrap()
                    .validated_registrations()
                })
                .collect(),
        );
        let local = ExactToolSelector::Builtin {
            name: "check".into(),
        };
        let remote = ExactToolSelector::Source {
            source_id: ToolSourceId::Mcp(server_id.clone()),
            name: "check".into(),
        };
        let mut availability = CapabilityAvailability::from([(
            ToolSourceId::Mcp(server_id.clone()),
            CapabilitySourceState::Ready,
        )]);
        assert_eq!(
            resolve_selector(&local, &catalog, &availability).unwrap(),
            &builtin
        );
        assert_eq!(
            resolve_selector(&remote, &catalog, &availability).unwrap(),
            &mcp
        );
        let invalid = ExactToolSelector::Source {
            source_id: ToolSourceId::Mcp(server_id.clone()),
            name: "unknown".into(),
        };
        assert!(matches!(
            resolve_selector(&invalid, &catalog, &availability),
            Err(ToolSelectionError::ExactToolAbsent { .. })
        ));
        availability.insert(
            ToolSourceId::Mcp(server_id),
            CapabilitySourceState::Unavailable {
                reason: "offline".into(),
            },
        );
        assert!(matches!(
            resolve_selector(&invalid, &catalog, &availability),
            Err(ToolSelectionError::SourceUnavailable { .. })
        ));
        assert_eq!(
            resolve_selector(&local, &catalog, &availability).unwrap(),
            &builtin
        );
        let mut changed = builtin;
        changed.description.push_str(" changed");
        assert!(catalog.registration(&changed).is_err());
    }

    #[test]
    fn registration_policy_is_frozen_independently_of_executor_and_model_input() {
        let executor: Arc<dyn ToolExecutor> = Arc::new(Unused);
        let definition = definition(ToolOrigin::Builtin);
        let leaf_registry = ToolRegistry::from_registrations([ToolRegistration::plain(
            definition.clone(),
            executor.clone(),
        )])
        .unwrap();
        let leaf = leaf_registry.registrations().remove(0);
        let composite = ForegroundPolicy::Composite {
            total: ToolExecutionDeadlinePolicy::new(std::time::Duration::from_mins(10), None),
        };
        let mut registry = ToolRegistry::new();
        registry
            .register_with_execution_metadata(
                definition.clone(),
                executor,
                |value| Ok(value.clone()),
                composite,
            )
            .unwrap();
        let rebuilt = ToolRegistry::from_registrations(registry.registrations()).unwrap();
        assert_eq!(leaf.foreground(), ForegroundPolicy::Leaf);
        assert_eq!(rebuilt.foreground_policy(&definition.id), composite);
        let changed = rebuilt.registrations().remove(0);
        let id = ToolInvocationId::Workflow {
            node: Box::new(crate::runtime::workflow::test_instance("review", "check")),
            retry: 0,
        };
        assert!(
            changed
                .prepare_fixed(id.clone(), &definition, &serde_json::json!({}))
                .is_err(),
            "a frozen Leaf cannot be rebuilt as Composite even with identical definition and executor"
        );
        assert!(matches!(
            leaf.prepare_fixed(
                id,
                &definition,
                &serde_json::json!({"timeout_seconds":0.001})
            )
            .unwrap(),
            crate::tools::executor::PreflightOutcome::Rejected { .. }
        ));
        assert_ne!(
            AvailableToolCatalog::new(leaf_registry.validated_registrations()),
            AvailableToolCatalog::new(rebuilt.validated_registrations())
        );
    }

    fn source_definition(source: &ToolSourceId, name: &str) -> ToolDefinition {
        let origin = match source {
            ToolSourceId::Mcp(id) => ToolOrigin::Mcp {
                server_id: id.clone(),
                source: None,
                annotations: None,
                plugin: None,
            },
            ToolSourceId::ManagedPython(package) => ToolOrigin::ManagedPython {
                package: package.clone(),
            },
        };
        let mut result = definition(origin);
        result.name = name.into();
        result.id = crate::runtime::identity::ToolId::new(format!("{source}/{name}"));
        result
    }
    #[test]
    fn direct_demand_precedes_global_hiding_and_respects_exact_overrides() {
        let source = ToolSourceId::Mcp(McpServerId::new("docs"));
        let python = ToolSourceId::ManagedPython("docs".into());
        let exact = SourceToolSelection::exact(vec!["read".into(), "edit".into()]).unwrap();
        let policy = SourcePolicyDocument {
            exposure: SourceExposure::Direct,
            selection: exact,
            resources: None,
            resume_code_mode: false,
            resume_code_tools: std::collections::BTreeSet::new(),
            tool_exposure: [
                ("read".into(), SourceExposure::CodeMode),
                ("edit".into(), SourceExposure::Disabled),
            ]
            .into(),
        };
        let mut selection = ToolSelectionDocument {
            sources: [
                (source.clone(), policy.clone()),
                (python.clone(), policy.clone()),
            ]
            .into(),
            ..Default::default()
        };
        assert_eq!(selection.demand(&source), SourceDemand::Lazy);
        assert_eq!(selection.demand(&python), SourceDemand::Prepare);
        let pending = project_source(
            &source,
            &selection,
            &AvailableToolCatalog::default(),
            &[(source.clone(), CapabilitySourceState::Unprepared)].into(),
            &mut Vec::new(),
        );
        assert_eq!(pending.status, RouteStatus::Pending);
        assert_eq!(pending.script, RouteStatus::Pending);
        assert_eq!(pending.tools["edit"].script, RouteStatus::Disabled);
        assert_eq!(pending.resources.script, RouteStatus::MissingDependency);
        selection.mode = CodeMode::Direct;
        assert_eq!(selection.demand(&source), SourceDemand::None);
        selection.mode = CodeMode::CodeOnly;
        let mut policy = policy;
        policy.selection = SourceToolSelection::All;
        selection.sources.insert(source.clone(), policy.clone());
        assert_eq!(selection.demand(&source), SourceDemand::Prepare);
        policy.exposure = SourceExposure::CodeMode;
        policy
            .tool_exposure
            .insert("read".into(), SourceExposure::Direct);
        selection.sources.insert(source.clone(), policy.clone());
        assert_eq!(selection.demand(&source), SourceDemand::Prepare);
        policy.exposure = SourceExposure::Disabled;
        assert_eq!(policy.exposure_for("read"), SourceExposure::Disabled);
        selection.sources.insert(source.clone(), policy);
        assert_eq!(selection.demand(&source), SourceDemand::None);
    }

    #[test]
    fn exact_raw_overrides_and_resources_intersect_each_server_independently() {
        let docs = ToolSourceId::Mcp(McpServerId::new("docs"));
        let other = ToolSourceId::Mcp(McpServerId::new("other"));
        let catalog = AvailableToolCatalog::metadata(
            ["read", "write", "other"].map(|name| source_definition(&docs, name)),
        )
        .with_resource_sources([docs.clone(), other.clone()].into());
        let available = [
            (docs.clone(), CapabilitySourceState::Ready),
            (other.clone(), CapabilitySourceState::Ready),
        ]
        .into();
        let mut selection = ToolSelectionDocument::default();
        selection
            .sources
            .insert(other.clone(), SourcePolicyDocument::DIRECT_ALL);
        selection.sources.insert(
            docs.clone(),
            SourcePolicyDocument {
                exposure: SourceExposure::CodeMode,
                selection: SourceToolSelection::All,
                resources: None,
                resume_code_mode: false,
                resume_code_tools: std::collections::BTreeSet::new(),
                tool_exposure: [
                    ("read".into(), SourceExposure::Direct),
                    ("write".into(), SourceExposure::Disabled),
                    ("*".into(), SourceExposure::Direct),
                ]
                .into(),
            },
        );
        let mut errors = Vec::new();
        let mut exact = selection.clone();
        let policy = exact.sources.get_mut(&docs).unwrap();
        policy.selection = SourceToolSelection::exact(vec!["read".into()]).unwrap();
        policy.tool_exposure.clear();
        policy.resources = Some(true);
        assert_eq!(
            project_source(&docs, &exact, &catalog, &available, &mut errors)
                .resources
                .script,
            RouteStatus::Allowed
        );
        exact.sources.get_mut(&other).unwrap().resources = Some(false);
        assert_ne!(
            project_source(&other, &exact, &catalog, &available, &mut errors)
                .resources
                .script,
            RouteStatus::Allowed
        );
        for mode in [CodeMode::Hybrid, CodeMode::Direct, CodeMode::CodeOnly] {
            selection.mode = mode;
            let routes = project_source(&docs, &selection, &catalog, &available, &mut errors);
            let peer = project_source(&other, &selection, &catalog, &available, &mut errors);
            assert_eq!(routes.demand, SourceDemand::Prepare);
            assert_eq!(
                routes.script == RouteStatus::Allowed,
                mode != CodeMode::Direct
            );
            assert_eq!(
                routes.tools["read"].direct == RouteStatus::Allowed,
                mode != CodeMode::CodeOnly
            );
            assert_eq!(
                routes.tools["read"].script == RouteStatus::Allowed,
                mode != CodeMode::Direct
            );
            assert!(!routes.tools["write"].reachable());
            assert_eq!(routes.tools["*"].direct, RouteStatus::UnmatchedOverride);
            assert_ne!(routes.tools["other"].direct, RouteStatus::Allowed);
            assert_ne!(routes.resources.direct, RouteStatus::Allowed);
            assert_eq!(
                routes.resources.script == RouteStatus::Allowed,
                mode != CodeMode::Direct
            );
            assert_eq!(
                peer.resources.direct == RouteStatus::Allowed,
                mode == CodeMode::Direct
            );
        }
        selection.mode = CodeMode::Hybrid;
        let peer = project_source(&other, &selection, &catalog, &available, &mut errors);
        assert_eq!(peer.resources.direct, RouteStatus::ScriptOnly);
        assert_eq!(peer.resources.script, RouteStatus::Allowed);
        assert_eq!(errors.len(), 0);
    }

    #[test]
    fn all_exact_and_same_names_use_canonical_source_provenance() {
        let mcp = ToolSourceId::Mcp(McpServerId::new("github"));
        let python = ToolSourceId::ManagedPython("data-analysis".into());
        let tools = [
            source_definition(&mcp, "b"),
            source_definition(&python, "a"),
            source_definition(&mcp, "a"),
        ];
        let availability = [
            (mcp.clone(), CapabilitySourceState::Ready),
            (python.clone(), CapabilitySourceState::Ready),
        ]
        .into();
        for source in [&mcp, &python] {
            let SourceToolResolution::Ready {
                selected,
                missing_exact,
            } = resolve_source(source, &SourceToolSelection::All, &tools, &availability)
            else {
                panic!("ready source")
            };
            assert_eq!(missing_exact, [] as [std::string::String; 0]);
            assert!(
                selected
                    .iter()
                    .all(|tool| tool.origin.source().as_ref() == Some(source))
            );
            assert_eq!(selected.len(), if source == &mcp { 2 } else { 1 });
            let exact = resolve_source(
                source,
                &SourceToolSelection::exact(vec!["a".into()]).unwrap(),
                &tools,
                &availability,
            );
            assert_eq!(
                exact,
                SourceToolResolution::Ready {
                    selected: vec![
                        tools
                            .iter()
                            .find(|tool| tool.origin.source().as_ref() == Some(source)
                                && tool.name == "a")
                            .unwrap()
                    ],
                    missing_exact: vec![]
                }
            );
        }
    }
    #[test]
    fn resolution_classifies_absence_authority_materialization_and_exact_absence() {
        let source = ToolSourceId::Mcp(McpServerId::new("github"));
        let tools = [source_definition(&source, "a")];
        for mode in [
            SourceToolSelection::All,
            SourceToolSelection::exact(vec!["a".into()]).unwrap(),
        ] {
            for (state, expected) in [
                (None, SourceResolutionFailure::Undefined),
                (
                    Some(CapabilitySourceState::Unprepared),
                    SourceResolutionFailure::Unprepared,
                ),
                (
                    Some(CapabilitySourceState::unavailable("offline")),
                    SourceResolutionFailure::Unavailable {
                        reason: "offline".into(),
                    },
                ),
            ] {
                let availability = state
                    .map(|state| (source.clone(), state))
                    .into_iter()
                    .collect();
                assert_eq!(
                    resolve_source(&source, &mode, &tools, &availability),
                    SourceToolResolution::Unavailable(expected)
                );
            }
        }
        let ready = [(source.clone(), CapabilitySourceState::Ready)].into();
        assert_eq!(
            resolve_source(
                &source,
                &SourceToolSelection::exact(vec!["missing".into()]).unwrap(),
                &tools,
                &ready
            ),
            SourceToolResolution::Ready {
                selected: vec![],
                missing_exact: vec!["missing".into()]
            }
        );
    }
    #[test]
    fn authoring_has_one_strict_source_vocabulary_and_rejects_duplicate_exact_names() {
        #[derive(serde::Deserialize)]
        struct Document {
            tools: ToolSelectionDocument,
        }
        let valid = r#"[tools]
native = {read = "direct", grep = "code_mode"}

[tools.sources.github]
exposure = "direct"
selection = "all"

[tools.sources."python:data-analysis"]
exposure = "code_mode"
selection = ["run_python", "inspect_dataframe"]
"#;
        let parsed: Document = toml::from_str(valid).unwrap();
        parsed.tools.validate_spelling().unwrap();
        assert_eq!(
            parsed.tools.sources[&ToolSourceId::Mcp(McpServerId::new("github"))],
            SourcePolicyDocument::DIRECT_ALL
        );
        let python = &parsed.tools.sources[&ToolSourceId::ManagedPython("data-analysis".into())];
        assert_eq!(python.exposure, SourceExposure::CodeMode);
        assert_eq!(
            python.selection,
            SourceToolSelection::exact(vec!["run_python".into(), "inspect_dataframe".into()])
                .unwrap()
        );
        for bad in [
            "mcp = {}",
            "python = {}",
            "sources = {github = 'all'}",
            "sources = {github = ['a']}",
            "sources = {github = ['direct', 'all']}",
            "sources = {github = {selection = 'all'}}",
            "sources = {github = {exposure = 'direct'}}",
            "sources = {github = {exposure = 'both', selection = 'all'}}",
            "sources = {github = {exposure = 'direct', selection = '*'}}",
            "sources = {github = {exposure = 'direct', selection = 'all', enabled = false}}",
            "sources = {'python:' = {exposure = 'direct', selection = 'all'}}",
            "sources = {github = {exposure = 'disabled', selection = ['a','a']}}",
            "sources = {github = {exposure = 'direct', selection = ['']}}",
        ] {
            assert!(
                toml::from_str::<ToolSelectionDocument>(bad).is_err(),
                "{bad}"
            );
        }
        let error = toml::from_str::<ToolSelectionDocument>(
            "sources = {github = {exposure = 'direct', selection = []}}",
        )
        .unwrap_err();
        assert!(
            error.message().contains("use exposure = \"disabled\""),
            "{error}"
        );
        for bad in [
            "builtin = ['read']",
            "native = {read = 'both'}",
            "codemode = 'auto'",
            "derived = {jobs = 'disabled'}",
            "sources = { docs = {exposure='direct', selection=['read'], tool_exposure={write='direct'}} }",
        ] {
            assert!(
                toml::from_str::<ToolSelectionDocument>(bad).is_err(),
                "{bad}"
            );
        }
        for bad in [
            "native = {todo_write = 'direct'}",
            "native = {codemode = 'disabled'}",
            "native = {workflow_output = 'code_mode'}",
        ] {
            let parsed: ToolSelectionDocument = toml::from_str(bad).unwrap();
            assert!(parsed.validate_spelling().is_err(), "{bad}");
        }
    }
    #[test]
    fn root_and_named_agent_documents_keep_source_all() {
        let selection = "[tools.sources.github]\nexposure = 'direct'\nselection = 'all'\n";
        let root: crate::local_runtime::config::CurrentRuntimeConfig = toml::from_str(
            "[agent.model]\nmodel = 'local/test'\n[agent.tools.sources.github]\nexposure = 'direct'\nselection = 'all'\n",
        )
        .unwrap();
        let named: crate::local_runtime::config::NamedAgentProfileDocument = toml::from_str(
            &format!("description = 'Review'\ninstructions = 'Review code'\n{selection}"),
        )
        .unwrap();
        let source = ToolSourceId::Mcp(McpServerId::new("github"));
        assert_eq!(
            root.agent.tools.sources[&source],
            SourcePolicyDocument::DIRECT_ALL
        );
        assert_eq!(
            named.tools.sources.as_ref().unwrap()[&source],
            SourcePolicyDocument::DIRECT_ALL
        );
    }

    #[test]
    fn exact_leaf_resolution_preserves_broad_names_and_source_provenance() {
        let sources = [
            ToolSourceId::Mcp(McpServerId::new("a/b ? 工具")),
            ToolSourceId::ManagedPython("data-analysis".into()),
        ];
        let availability = sources
            .iter()
            .cloned()
            .map(|source| (source, CapabilitySourceState::Ready))
            .collect();
        for name in ["run", " leading / 工具*? ", "all"] {
            let tools = sources
                .iter()
                .map(|source| source_definition(source, name))
                .collect::<Vec<_>>();
            for (index, source) in sources.iter().enumerate() {
                let selector = ExactToolSelector::Source {
                    source_id: source.clone(),
                    name: name.into(),
                };
                assert_eq!(
                    resolve_metadata(&selector, &tools, &availability).unwrap(),
                    &tools[index]
                );
                assert!(matches!(
                    resolve_metadata(&selector, [&tools[1 - index]], &availability),
                    Err(ToolSelectionError::ExactToolAbsent { .. })
                ));
            }
        }
    }

    #[test]
    fn ordering_is_independent_of_source_and_definition_insertion_order() {
        let a = ToolSourceId::Mcp(McpServerId::new("a"));
        let b = ToolSourceId::ManagedPython("b".into());
        let make = |entries: Vec<_>| ToolSelectionDocument {
            native: [("read".into(), SourceExposure::Direct)].into(),
            sources: entries.into_iter().collect(),
            ..Default::default()
        };
        let exact =
            SourcePolicyDocument::direct(SourceToolSelection::exact(vec!["x".into()]).unwrap());
        let one = make(vec![
            (a.clone(), SourcePolicyDocument::DIRECT_ALL),
            (b.clone(), exact.clone()),
        ]);
        let two = make(vec![
            (b.clone(), exact),
            (a.clone(), SourcePolicyDocument::DIRECT_ALL),
        ]);
        assert_eq!(one, two);
        let tools = [source_definition(&a, "b"), source_definition(&a, "a")];
        let ready = [(a.clone(), CapabilitySourceState::Ready)].into();
        assert_eq!(
            resolve_source(&a, &SourceToolSelection::All, &tools, &ready),
            resolve_source(&a, &SourceToolSelection::All, tools.iter().rev(), &ready)
        );
    }
    #[test]
    fn exact_multi_entry_projects_only_the_named_tools_for_both_source_kinds() {
        for source in [
            ToolSourceId::Mcp(McpServerId::new("github")),
            ToolSourceId::ManagedPython("data-analysis".into()),
        ] {
            let tools = [
                source_definition(&source, "c"),
                source_definition(&source, "a"),
                source_definition(&source, "b"),
            ];
            let ready = [(source.clone(), CapabilitySourceState::Ready)].into();
            assert_eq!(
                resolve_source(
                    &source,
                    &SourceToolSelection::exact(vec!["b".into(), "a".into()]).unwrap(),
                    &tools,
                    &ready
                ),
                SourceToolResolution::Ready {
                    selected: vec![&tools[1], &tools[2]],
                    missing_exact: vec![]
                }
            );
        }
    }
    #[test]
    fn source_names_matching_extensions_are_selected_by_provenance() {
        for source in [
            ToolSourceId::Mcp(McpServerId::new("github")),
            ToolSourceId::ManagedPython("analysis".into()),
        ] {
            for name in std::iter::once(crate::tools::native::TODO_TOOL_NAME)
                .chain(crate::tools::native::GOAL_TOOL_NAMES)
                .chain(crate::tools::native::SCHEDULE_TOOL_NAMES)
            {
                let tool = source_definition(&source, name);
                let registry = ToolRegistry::from_registrations([ToolRegistration::plain(
                    tool.clone(),
                    Arc::new(Unused),
                )])
                .unwrap();
                assert_eq!(
                    crate::extensions::ExtensionToolPlaneShape::of_published_registry(&registry),
                    crate::extensions::NativeAgentExtensions::none().expected_tool_plane()
                );
                let availability = [(source.clone(), CapabilitySourceState::Ready)].into();
                for mode in [
                    SourceToolSelection::All,
                    SourceToolSelection::exact(vec![name.into()]).unwrap(),
                ] {
                    let document = ToolSelectionDocument {
                        sources: [(source.clone(), SourcePolicyDocument::direct(mode.clone()))]
                            .into(),
                        ..Default::default()
                    };
                    let authored = toml::to_string(&document).unwrap();
                    let parsed: ToolSelectionDocument = toml::from_str(&authored).unwrap();
                    parsed.validate_spelling().unwrap();
                    let SourceToolResolution::Ready {
                        selected,
                        missing_exact,
                    } = resolve_source(&source, &mode, [&tool], &availability)
                    else {
                        panic!("ready source")
                    };
                    assert_eq!(selected, vec![&tool]);
                    assert_eq!(missing_exact, [] as [std::string::String; 0]);
                    assert_eq!(selected[0].origin.source(), Some(source.clone()));
                }
            }
            let availability = [(
                source.clone(),
                crate::capabilities::CapabilitySourceState::Ready,
            )]
            .into();
            let registration = ToolRegistration::plain(
                source_definition(&source, crate::tools::native::TODO_TOOL_NAME),
                Arc::new(Unused),
            );
            let policy = super::super::AgentActivation {
                profile: crate::local_runtime::config::AgentProfileDocument {
                    tools: crate::capabilities::selection::ToolSelectionDocument {
                        sources: [(source, SourcePolicyDocument::DIRECT_ALL)].into(),
                        mode: CodeMode::Direct,
                        ..Default::default()
                    },
                    ..crate::local_runtime::config::builtin_root_profile()
                },
                ..Default::default()
            };
            let (_, selected, _) = super::super::tools::select_tools(
                std::slice::from_ref(&registration),
                &[],
                &BTreeMap::new(),
                &policy,
                &crate::skills::SkillSnapshot::new(Vec::new()),
                &availability,
            )
            .unwrap();
            assert_eq!(selected.definitions().len(), 1);
            let mut policy = policy;
            policy
                .profile
                .tools
                .native
                .insert("todo".into(), SourceExposure::Direct);
            let extension = crate::tools::native::todo_tool_registration();
            let error = super::super::tools::select_tools(
                &[registration],
                &[extension],
                &BTreeMap::new(),
                &policy,
                &crate::skills::SkillSnapshot::new(Vec::new()),
                &availability,
            )
            .unwrap_err();
            assert!(
                error.contains("active Tool selection is invalid"),
                "{error}"
            );
            assert!(error.contains("todo"), "{error}");
        }
    }

    #[test]
    fn todo_member_cannot_be_selected_as_a_native_group() {
        assert!(
            ToolSelectionDocument {
                native: [("todo_write".into(), SourceExposure::Direct)].into(),
                ..Default::default()
            }
            .validate_spelling()
            .is_err()
        );
    }

    #[test]
    fn exact_and_all_share_the_canonical_materialized_name_universe() {
        for name in [
            "todo",
            "a b",
            " leading ",
            "a*?/[b]\\c",
            "工具",
            "all",
            "\t",
        ] {
            let wire: rmcp::model::Tool = serde_json::from_value(
                serde_json::json!({"name":name,"inputSchema":{"type":"object"}}),
            )
            .unwrap();
            let canonical = crate::tools::mcp::CanonicalMcpTool::try_from(wire).unwrap();
            for source in [
                ToolSourceId::Mcp(McpServerId::new("github")),
                ToolSourceId::ManagedPython("analysis".into()),
            ] {
                let tool = source_definition(&source, &canonical.name);
                ToolRegistry::from_registrations([ToolRegistration::plain(
                    tool.clone(),
                    Arc::new(Unused),
                )])
                .unwrap();
                let exact = SourceToolSelection::exact(vec![canonical.name.clone()]).unwrap();
                let document = ToolSelectionDocument {
                    sources: [(source.clone(), SourcePolicyDocument::direct(exact.clone()))].into(),
                    ..Default::default()
                };
                let parsed: ToolSelectionDocument =
                    toml::from_str(&toml::to_string(&document).unwrap()).unwrap();
                parsed.validate_spelling().unwrap();
                let availability = [(source.clone(), CapabilitySourceState::Ready)].into();
                for mode in [SourceToolSelection::All, exact] {
                    let SourceToolResolution::Ready {
                        selected,
                        missing_exact,
                    } = resolve_source(&source, &mode, [&tool], &availability)
                    else {
                        panic!("ready")
                    };
                    assert_eq!(selected, vec![&tool]);
                    assert_eq!(missing_exact, [] as [std::string::String; 0]);
                }
            }
        }
        let empty: rmcp::model::Tool =
            serde_json::from_value(serde_json::json!({"name":"","inputSchema":{"type":"object"}}))
                .unwrap();
        assert!(crate::tools::mcp::CanonicalMcpTool::try_from(empty).is_err());
    }
}

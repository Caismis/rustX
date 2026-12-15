//! Immutable, content-free projection of generation owners' native facts.
//!
//! Construction copies decisions; it cannot select a capability, prepare a
//! source, or admit a Workflow. No provider configuration or authored prose
//! enters this representation.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::capabilities::{CapabilityAvailability, CapabilitySourceState, ToolSourceId};
use crate::runtime::agent_profile::{AgentProfileDiagnostic, ResolvedAgentProfile};
use crate::runtime::identity::ToolId;
use crate::runtime::subagent::SubagentName;
use crate::runtime::workflow::{
    WorkflowAdmission, WorkflowAdmissionDiagnostic, WorkflowCatalog, WorkflowId,
};
use crate::skills::{SkillDiagnostic, SkillProvenance, SkillSnapshot};
use crate::tools::types::ToolOrigin;

mod routes;
pub use routes::{
    EffectiveSourceRoutes, EffectiveToolRoute, EffectiveToolRoutes, ExposureOrigin,
    PermissionOrigin, PermissionOrigins,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct CapabilityInspection {
    pub definitions: Vec<ResourceDefinition>,
    pub resource_diagnostics: Vec<ResourceDiagnostic>,
    pub main: Option<AgentInspection>,
    pub agents: BTreeMap<SubagentName, AgentInspection>,
    pub workflows: BTreeMap<WorkflowId, WorkflowInspection>,
    pub sources: BTreeMap<ToolSourceId, SourceInspection>,
    pub skills: Vec<SkillProvenance>,
    pub skill_diagnostics: Vec<SkillDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct AgentInspection {
    pub identity: AgentIdentity,
    pub source: Option<std::path::PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_direct: Option<Vec<String>>,
    pub tools: Vec<ToolInspection>,
    /// The runtime-composed Agent control group. It is derived from the
    /// admitted `agents` alone, never from `tool_selection`, and is either
    /// empty or all five controls.
    pub agent_controls: Vec<ToolInspection>,
    pub tool_selection: crate::capabilities::selection::ToolSelectionDocument,
    pub routes: EffectiveToolRoutes,
    pub skills: Vec<SkillProvenance>,
    pub agents: Vec<SubagentName>,
    pub workflows: Vec<WorkflowId>,
    #[serde(rename = "plugins")]
    pub extensions: Vec<ExtensionInspection>,
    pub diagnostics: Vec<AgentProfileDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum AgentIdentity {
    Main,
    Named(SubagentName),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct ToolInspection {
    pub id: ToolId,
    pub name: String,
    pub origin: ToolOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum NativeExtension {
    AgentStatus,
    Todo,
    Goal,
    Scheduler,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct ExtensionInspection {
    pub identity: NativeExtension,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "diagnostics", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum WorkflowInspection {
    Enabled,
    Disabled(Vec<WorkflowAdmissionDiagnostic>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum SourceInspection {
    Unprepared,
    Ready,
    Unavailable,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ResourceFamily {
    Agent,
    Workflow,
    ManagedPython,
    Mcp,
    Skill,
}

/// A defined identity is independent of selection and materialization. Clients
/// present these native facts without discovering paths or computing overlays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ResourceDefinition {
    pub family: ResourceFamily,
    pub name: String,
    pub location: crate::runtime::resources::ResourceLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<rustx_types::plugins::PluginProvenance>,
    pub valid: bool,
}

impl AgentInspection {
    pub(crate) fn from_resolved(profile: &ResolvedAgentProfile, skills: &SkillSnapshot) -> Self {
        Self {
            declared_direct: None,
            tool_selection: profile.tool_selection.clone(),
            routes: (&profile.routes).into(),
            identity: AgentIdentity::Main,
            source: None,
            tools: profile
                .tools
                .iter()
                .map(|tool| ToolInspection {
                    id: tool.id.clone(),
                    name: tool.name.clone(),
                    origin: tool.origin.clone(),
                })
                .collect(),
            skills: skills
                .provenance()
                .iter()
                .filter(|entry| profile.skills.contains(&entry.name))
                .cloned()
                .collect(),
            agent_controls: Self::controls_for(|name| {
                profile
                    .routes
                    .native
                    .get(name)
                    .is_some_and(|route| route.reachable())
            }),
            agents: profile.agents.iter().cloned().collect(),
            workflows: profile.workflows.iter().cloned().collect(),
            extensions: vec![
                ExtensionInspection {
                    identity: NativeExtension::AgentStatus,
                    active: profile.extensions.agent_status().is_some(),
                },
                ExtensionInspection {
                    identity: NativeExtension::Todo,
                    active: profile.extensions.todo().is_some(),
                },
                ExtensionInspection {
                    identity: NativeExtension::Goal,
                    active: profile.extensions.goal().is_some(),
                },
                ExtensionInspection {
                    identity: NativeExtension::Scheduler,
                    active: profile.extensions.scheduler().is_some(),
                },
            ],
            diagnostics: profile
                .diagnostics
                .iter()
                .map(AgentProfileDiagnostic::redacted)
                .collect(),
        }
    }

    pub(crate) fn set_root_agents(&mut self, agents: impl IntoIterator<Item = SubagentName>) {
        use crate::capabilities::selection::RouteStatus;
        use crate::runtime::agent_profile::{AgentScope, supervision_routes};

        let agents = agents
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        let bash = self.routes.native.get("bash").is_some_and(|route| {
            route.direct == RouteStatus::Allowed || route.script == RouteStatus::Allowed
        });
        let (controls, jobs) = supervision_routes(
            bash,
            &self.tool_selection,
            AgentScope::Root,
            !agents.is_empty(),
        );
        for name in crate::tools::native::AGENT_CONTROL_TOOL_NAMES {
            self.routes.native.insert(name.into(), (&controls).into());
        }
        for name in crate::tools::native::jobs::NAMES {
            self.routes.native.insert(name.into(), (&jobs).into());
        }
        self.agent_controls = Self::controls_for(|_| controls.reachable());
        self.agents = agents.into_iter().collect();
    }

    fn controls_for(allowed: impl Fn(&str) -> bool) -> Vec<ToolInspection> {
        crate::tools::native::AGENT_CONTROL_TOOL_NAMES
            .iter()
            .filter(|name| allowed(name))
            .map(|name| ToolInspection {
                id: crate::tools::native::agent_control_tool_id(name),
                name: (*name).to_owned(),
                origin: ToolOrigin::Builtin,
            })
            .collect()
    }
}

/// What one resource diagnostic belongs to.
///
/// Attribution is a native fact, decided where the identity is known: the
/// catalog entry keyed by that identity. It is never derived from a field path
/// or from a source file several identities share, so a client never has to
/// guess which resource a diagnostic is about.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResourceDiagnosticSubject {
    /// Exactly one resource identity's definition is invalid.
    Resource {
        family: ResourceFamily,
        name: String,
    },
    /// A family's source document or collection failed as a whole. No single
    /// identity owns it, and it is not a diagnostic of any identity it holds.
    Collection { family: ResourceFamily },
}

/// Bounded resource diagnostics expose source ownership, never source contents.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct ResourceDiagnostic {
    pub subject: ResourceDiagnosticSubject,
    pub file: Option<std::path::PathBuf>,
    /// The authored field the loader located the failure at. It locates the
    /// failure inside `file`; it is not an identity.
    pub field: String,
    pub reason: String,
}
impl ResourceDiagnostic {
    /// A diagnostic of exactly one resource identity.
    pub(crate) fn resource(
        family: ResourceFamily,
        name: &(impl std::fmt::Display + ?Sized),
        error: &crate::runtime::resources::RuntimeResourceLoadError,
    ) -> Self {
        Self::attributed(
            ResourceDiagnosticSubject::Resource {
                family,
                name: name.to_string(),
            },
            error,
        )
    }
    /// A diagnostic of one family's source document or collection as a whole.
    pub(crate) fn collection(
        family: ResourceFamily,
        error: &crate::runtime::resources::RuntimeResourceLoadError,
    ) -> Self {
        Self::attributed(ResourceDiagnosticSubject::Collection { family }, error)
    }
    /// A Managed Python package the source lifecycle could not read. Its
    /// failure is a package error, not a resource-load error, so only the
    /// static reason crosses this boundary.
    pub(crate) fn invalid_package(name: &str) -> Self {
        Self {
            subject: ResourceDiagnosticSubject::Resource {
                family: ResourceFamily::ManagedPython,
                name: name.to_string(),
            },
            file: None,
            field: String::new(),
            reason: "Managed Python package is invalid or unreadable".into(),
        }
    }
    /// Every diagnostic of the named Agent catalog, each attributed from the
    /// catalog entry that owns it.
    pub(crate) fn of_agents(
        catalog: &crate::runtime::subagent::AgentCatalog,
    ) -> impl Iterator<Item = Self> + '_ {
        catalog
            .invalid()
            .iter()
            .map(|(name, error)| Self::resource(ResourceFamily::Agent, name, error))
            .chain(
                catalog
                    .discovery_diagnostics
                    .iter()
                    .map(|error| Self::collection(ResourceFamily::Agent, error)),
            )
    }
    /// Every diagnostic of the Workflow catalog, each attributed from the
    /// catalog entry that owns it.
    pub(crate) fn of_workflows(catalog: &WorkflowCatalog) -> impl Iterator<Item = Self> + '_ {
        catalog
            .invalid()
            .iter()
            .map(|(id, error)| Self::resource(ResourceFamily::Workflow, id, error))
            .chain(
                catalog
                    .discovery_diagnostics
                    .iter()
                    .map(|error| Self::collection(ResourceFamily::Workflow, error)),
            )
    }
    /// Every diagnostic of the Managed Python catalog, each attributed from the
    /// catalog entry that owns it.
    pub(crate) fn of_managed_python(
        catalog: &crate::runtime::resources::ManagedPythonCatalog,
    ) -> impl Iterator<Item = Self> + '_ {
        catalog
            .packages()
            .iter()
            .filter(|(_, package)| package.is_err())
            .map(|(id, _)| {
                Self::invalid_package(id.managed_python().expect("Python catalog identity"))
            })
            .chain(
                catalog
                    .discovery_diagnostics
                    .iter()
                    .map(|error| Self::collection(ResourceFamily::ManagedPython, error)),
            )
    }
    fn attributed(
        subject: ResourceDiagnosticSubject,
        error: &crate::runtime::resources::RuntimeResourceLoadError,
    ) -> Self {
        Self {
            subject,
            file: error.source_file.clone(),
            field: error.field_path.clone().unwrap_or_default(),
            reason: error
                .diagnostic_reason
                .unwrap_or("resource is invalid or unreadable")
                .into(),
        }
    }
}

impl CapabilityInspection {
    pub(crate) fn collect<'a>(
        main: Option<&ResolvedAgentProfile>,
        agents: impl Iterator<
            Item = (
                &'a SubagentName,
                &'a ResolvedAgentProfile,
                &'a std::path::Path,
            ),
        >,
        workflows: &WorkflowCatalog,
        availability: &CapabilityAvailability,
        skills: &SkillSnapshot,
    ) -> Self {
        Self {
            definitions: workflows
                .locations
                .iter()
                .map(|(id, location)| ResourceDefinition {
                    plugin: None,
                    family: ResourceFamily::Workflow,
                    name: id.to_string(),
                    location: location.clone(),
                    valid: !workflows.invalid().contains_key(id),
                })
                .collect(),
            resource_diagnostics: Vec::new(),
            main: main.map(|profile| {
                let mut inspection = AgentInspection::from_resolved(profile, skills);
                for id in &profile.workflows {
                    if let Some(program) = workflows.get(id)
                        && let Some(route) = inspection
                            .routes
                            .registered
                            .get_mut(&crate::tools::native::workflow_tool_id(id))
                    {
                        route.bind(program.permissions(), PermissionOrigin::Workflow);
                    }
                }
                inspection
            }),
            agents: agents
                .map(|(name, profile, source)| {
                    let mut projection = AgentInspection::from_resolved(profile, skills);
                    projection.identity = AgentIdentity::Named(name.clone());
                    projection.source = Some(source.to_path_buf());
                    (name.clone(), projection)
                })
                .collect(),
            workflows: workflows
                .entries()
                .iter()
                .map(|(id, entry)| {
                    (
                        id.clone(),
                        match &entry.admission {
                            WorkflowAdmission::Enabled(_) => WorkflowInspection::Enabled,
                            WorkflowAdmission::Disabled(reasons) => WorkflowInspection::Disabled(
                                reasons
                                    .iter()
                                    .map(WorkflowAdmissionDiagnostic::redacted)
                                    .collect(),
                            ),
                        },
                    )
                })
                .collect(),
            sources: availability
                .iter()
                .map(|(id, state)| {
                    (
                        id.clone(),
                        match state {
                            CapabilitySourceState::Unprepared => SourceInspection::Unprepared,
                            CapabilitySourceState::Ready => SourceInspection::Ready,
                            CapabilitySourceState::Unavailable { .. } => {
                                SourceInspection::Unavailable
                            }
                        },
                    )
                })
                .collect(),
            skills: skills.provenance().to_vec(),
            skill_diagnostics: skills
                .diagnostics()
                .iter()
                .map(SkillDiagnostic::redacted)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::selection::{SourceResolutionFailure, ToolSelectionError};
    use crate::runtime::agent_profile::{AgentProfileAuthority, AgentScope, resolve_agent_profile};
    use crate::runtime::identity::McpServerId;

    #[test]
    fn cfg275_redacted_native_variants_deserialize_to_neutral_private_fields() {
        use crate::runtime::workflow::WorkflowDependencyFailure;
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/runtime-client/redacted-diagnostics-v34.json"
        ))
        .unwrap();
        let source = SourceResolutionFailure::Unavailable {
            reason: "SECRET_EXTERNAL_ERROR".into(),
        };
        assert_eq!(serde_json::to_value(&source).unwrap(), fixture["source"]);
        let decoded: SourceResolutionFailure =
            serde_json::from_value(fixture["source"].clone()).unwrap();
        assert_eq!(
            decoded,
            SourceResolutionFailure::Unavailable {
                reason: String::new()
            }
        );
        let workflow = WorkflowDependencyFailure::Materialization {
            detail: "SECRET_MATERIALIZATION".into(),
        };
        assert_eq!(
            serde_json::to_value(&workflow).unwrap(),
            fixture["workflow"]
        );
        let decoded: WorkflowDependencyFailure =
            serde_json::from_value(fixture["workflow"].clone()).unwrap();
        assert_eq!(
            decoded,
            WorkflowDependencyFailure::Materialization {
                detail: String::new()
            }
        );
        for value in fixture["skills"].as_array().unwrap() {
            let mut tainted = value.clone();
            let payload = if tainted["kind"] == "package_invalid" {
                &mut tainted["cause"]
            } else {
                &mut tainted
            };
            payload["detail"] = "SECRET_PARSER_PAYLOAD".into();
            let decoded: SkillDiagnostic = serde_json::from_value(tainted).unwrap();
            assert_eq!(
                decoded,
                decoded.redacted(),
                "skipped fields deserialize to neutral values"
            );
            assert_eq!(serde_json::to_value(&decoded).unwrap(), *value);
            assert!(!format!("{decoded:?}").contains("SECRET_"));
        }
    }

    #[test]
    fn cfg275_wire_fixture_preserves_native_tags_and_order() {
        let value: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/runtime-client/capabilities-v38.json"
        ))
        .unwrap();
        let inspection: CapabilityInspection = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&inspection).unwrap(), value);
        assert!(matches!(
            inspection.skill_diagnostics[0],
            SkillDiagnostic::DuplicateIdentity { .. }
        ));
        assert!(matches!(
            inspection.workflows.values().next().unwrap(),
            WorkflowInspection::Disabled(_)
        ));
        assert_eq!(
            inspection
                .resource_diagnostics
                .iter()
                .map(|diagnostic| &diagnostic.subject)
                .collect::<Vec<_>>(),
            [
                &ResourceDiagnosticSubject::Resource {
                    family: ResourceFamily::Mcp,
                    name: "broken".into()
                },
                &ResourceDiagnosticSubject::Collection {
                    family: ResourceFamily::Workflow
                },
            ]
        );
    }

    #[test]
    fn inherited_and_exact_route_evidence_survives_offline_inspection() {
        use crate::capabilities::selection::{RouteStatus, SourceExposure};
        use crate::runtime::permission::{ResourcePermissionSet, ResourcePermissionValue};
        let source = ToolSourceId::Mcp(McpServerId::new("optional"));
        let document = crate::toml_authoring::parse::<
            crate::local_runtime::config::NamedAgentProfileDocument,
        >(
            br#"description = "Inspect"
instructions = "Review the input"
[tools.sources.optional]
exposure = "code_mode"
selection = ["inspect", "raw.name"]
[tools.sources.optional.tool_exposure]
"raw.name" = "disabled"
"#,
        )
        .unwrap();
        let availability =
            CapabilityAvailability::from([(source.clone(), CapabilitySourceState::Unprepared)]);
        let skills = SkillSnapshot::new(Vec::new());
        let profile = resolve_agent_profile(
            &document.lower().unwrap(),
            &AgentProfileAuthority {
                tools: &crate::capabilities::AvailableToolCatalog::metadata([]),
                availability: &availability,
                skills: &skills,
                workflows: &std::collections::BTreeSet::new(),
                scope: AgentScope::OneShotChild,
            },
        );
        let mut inspection = AgentInspection::from_resolved(&profile, &skills);
        let routes = inspection.routes.sources.get_mut(&source).unwrap();
        assert_eq!(routes.exposure, SourceExposure::CodeMode);
        assert_eq!(routes.status, RouteStatus::Pending);
        assert_eq!(routes.tools["inspect"].origin, ExposureOrigin::Inherited);
        assert_eq!(routes.tools["raw.name"].origin, ExposureOrigin::Configured);
        assert_eq!(routes.tools["raw.name"].direct, RouteStatus::Disabled);
        let source_policy = ResourcePermissionSet {
            plan: ResourcePermissionValue::Deny,
            ..Default::default()
        };
        routes.bind_mcp(Some(source_policy), |name| {
            matches!(name, "raw.name" | "read_mcp_resource").then(ResourcePermissionSet::default)
        });
        assert_eq!(routes.resources.permissions, Some(source_policy));
        assert_eq!(
            routes.resource_tools["read_mcp_resource"]
                .permission_origins
                .unwrap()
                .full_access,
            PermissionOrigin::ExactTool
        );
        assert_eq!(
            routes.resource_tools["read_mcp_resource"].direct,
            routes.resources.direct
        );
        assert_eq!(routes.tools["inspect"].permissions, Some(source_policy));
        assert_eq!(
            routes.tools["inspect"].permission_origins.unwrap().plan,
            PermissionOrigin::Source
        );
        assert_eq!(
            routes.tools["raw.name"].permissions,
            Some(ResourcePermissionSet::default())
        );
        assert_eq!(
            routes.tools["raw.name"].permission_origins.unwrap().plan,
            PermissionOrigin::ExactTool
        );
        assert_eq!(routes.tools["raw.name"].script, RouteStatus::Disabled);
        let wire = serde_json::to_vec(&inspection).unwrap();
        assert_eq!(
            serde_json::from_slice::<AgentInspection>(&wire).unwrap(),
            inspection
        );
    }

    #[test]
    fn cfg275_online_reason_and_redaction_are_owned_before_inspection() {
        let source = ToolSourceId::Mcp(McpServerId::new("optional"));
        let document = crate::toml_authoring::parse::<crate::local_runtime::config::NamedAgentProfileDocument>(
            b"description = 'SECRET_DESCRIPTION'\ninstructions = 'SECRET_INSTRUCTIONS'\n[tools.sources.optional]\nexposure = 'direct'\nselection = ['inspect']\n",
        ).unwrap();
        let profile = document.lower().unwrap();
        let tools = crate::capabilities::AvailableToolCatalog::metadata([]);
        let skills = SkillSnapshot::new(Vec::new());
        let resolve = |state| {
            let availability =
                crate::capabilities::CapabilityAvailability::from([(source.clone(), state)]);
            let resolved = resolve_agent_profile(
                &profile,
                &AgentProfileAuthority {
                    tools: &tools,
                    availability: &availability,
                    skills: &skills,
                    workflows: &std::collections::BTreeSet::new(),
                    scope: AgentScope::OneShotChild,
                },
            );
            CapabilityInspection::collect(
                Some(&resolved),
                std::iter::empty(),
                &WorkflowCatalog::empty(),
                &availability,
                &skills,
            )
        };
        let unavailable = resolve(CapabilitySourceState::unavailable(
            "SECRET_EXTERNAL_FAILURE",
        ));
        let missing = resolve(CapabilitySourceState::Ready);
        assert!(matches!(
            unavailable.main.as_ref().unwrap().diagnostics[0],
            AgentProfileDiagnostic::Tool(ToolSelectionError::SourceUnavailable {
                reason: SourceResolutionFailure::Unavailable { .. },
                ..
            })
        ));
        assert!(matches!(
            missing.main.as_ref().unwrap().diagnostics[0],
            AgentProfileDiagnostic::Tool(ToolSelectionError::ExactToolAbsent { .. })
        ));
        let wire = serde_json::to_string(&unavailable).unwrap();
        assert!(!wire.contains("SECRET"));
        assert!(!format!("{unavailable:?}").contains("SECRET"));
        assert_eq!(
            serde_json::to_value(serde_json::from_str::<CapabilityInspection>(&wire).unwrap())
                .unwrap(),
            serde_json::to_value(&unavailable).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&missing).unwrap(),
            serde_json::to_value(resolve(CapabilitySourceState::Ready)).unwrap()
        );
    }
}

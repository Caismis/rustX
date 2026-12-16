//! Immutable process-local runtime resources (Issue #106).
//!
//! Resource discovery belongs to runtime composition and to the application
//! configuration owner's off-side preparation, which hands the runtime a
//! complete [`PreparedRuntimeResources`] candidate. An admitted attempt
//! receives one [`RuntimeResourceSnapshot`] by `Arc` and never consults a
//! loader or the filesystem again. Historical request values
//! remain frozen by [`crate::model::RequestSnapshot`]; this process-local
//! snapshot is never persisted as a second history plane.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::capabilities::{
    CapabilityAvailability, CapabilitySnapshot, PreparedCapabilityCandidate,
};
use crate::context::ContextAssembly;
use crate::runtime::identity::{CapabilityRevision, RuntimeResourceRevision};
use crate::runtime::subagent::catalog::{AgentCatalog, SubagentName};
use crate::runtime::workflow::WorkflowCatalog;

pub(crate) const PROJECT_CONTEXT_FILENAME: &str = "AGENTS.md";
const MAX_RESOURCE_DIAGNOSTIC_BYTES: usize = 4096;

// The authoring scope a resource identity was discovered in. (A plain
// comment: this wire type's schema carries no description.)
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SourceScope {
    User,
    Workspace,
    Session,
}

/// Frozen authored ownership of a complete resource identity. Discovery records
/// the losing location without parsing or borrowing any of its fields.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct ResourceLocation {
    pub scope: SourceScope,
    pub path: PathBuf,
    pub shadowed: Option<PathBuf>,
}

/// One runtime-loaded project instruction file.
///
/// The value carries both the canonical source identity and the exact
/// content loaded for its generation, so a subagent child can be handed the
/// frozen chain by value and never has to rediscover or reinterpret it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectContextFile {
    /// The deterministic absolute source path.
    pub path: PathBuf,
    /// The exact UTF-8 content loaded for this generation, with an optional
    /// UTF-8 BOM removed in the same way as Pi's resource loader.
    pub content: String,
}

/// All instruction readers and capture verification remove exactly one UTF-8 BOM.
pub(crate) fn strip_instruction_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Inert canonical Managed Python sources frozen with the full generation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedPythonCatalog {
    pub(crate) locations:
        std::collections::BTreeMap<crate::capabilities::ToolSourceId, ResourceLocation>,
    pub(crate) discovery_diagnostics: Vec<crate::runtime::resources::RuntimeResourceLoadError>,
    packages: std::collections::BTreeMap<
        crate::capabilities::ToolSourceId,
        Result<crate::tools::python::PythonToolPackage, crate::tools::python::PythonToolError>,
    >,
}
impl ManagedPythonCatalog {
    /// Captured package bytes or a bounded failure for each winning identity.
    #[must_use]
    pub fn new(
        packages: std::collections::BTreeMap<
            crate::capabilities::ToolSourceId,
            Result<crate::tools::python::PythonToolPackage, crate::tools::python::PythonToolError>,
        >,
    ) -> Self {
        Self {
            packages,
            locations: std::collections::BTreeMap::new(),
            discovery_diagnostics: Vec::new(),
        }
    }
    #[must_use]
    pub const fn packages(
        &self,
    ) -> &std::collections::BTreeMap<
        crate::capabilities::ToolSourceId,
        Result<crate::tools::python::PythonToolPackage, crate::tools::python::PythonToolError>,
    > {
        &self.packages
    }
}

/// Configuration carried by the same immutable generation as resources.
///
/// `config` and `models` are the execution bindings native owners consume.
/// `authored` is the application-composed source/provenance/redacted record of
/// where that configuration came from; the runtime carries it inert so a
/// reader always observes a configuration together with its own provenance.
/// Authored source capture is process-local and never persisted as Session
/// intent.
#[derive(Clone)]
pub struct RuntimeConfiguration {
    /// The resolved configuration document this generation executes.
    pub config: Arc<crate::local_runtime::config::CurrentRuntimeConfig>,
    pub models: crate::model::invocation::ModelBindingRegistry,
    pub resource_definitions: Vec<crate::runtime::capability_inspection::ResourceDefinition>,
    pub resource_diagnostics: Vec<crate::runtime::capability_inspection::ResourceDiagnostic>,
    pub authored: crate::local_runtime::configuration::generation::AuthoredConfiguration,
}

/// The context binding of a configuration candidate: the complete
/// configuration the candidate generation carries and the project instruction
/// sources resolved with it. Composition of that configuration is the
/// application configuration owner's concern.
pub(crate) struct ContextBinding {
    pub(crate) configuration: RuntimeConfiguration,
    pub(crate) project_context_files: Vec<ProjectContextFile>,
    pub(crate) skills: Arc<crate::skills::SkillSnapshot>,
}

/// The complete immutable resource generation observed by an attempt.
#[derive(Clone)]
pub struct RuntimeResourceSnapshot {
    configuration: Option<Arc<RuntimeConfiguration>>,
    revision: RuntimeResourceRevision,
    inspection: Arc<crate::runtime::capability_inspection::CapabilityInspection>,
    inspection_agents: Arc<[SubagentName]>,
    inspection_workflows: Arc<[crate::runtime::workflow::WorkflowId]>,
    project_context_files: Arc<[ProjectContextFile]>,
    project_instructions: Option<Arc<str>>,
    skill_catalog: Option<Arc<str>>,
    skill_sources: Arc<[PathBuf]>,
    agent_profile: Option<Arc<str>>,
    context_assembly: ContextAssembly,
    capability: Arc<CapabilitySnapshot>,
    /// The exact immutable named-subagent catalog admitted into this
    /// generation (Issue #144).
    subagents: Arc<AgentCatalog>,
    resolved_agents: std::collections::BTreeMap<
        SubagentName,
        Arc<crate::runtime::agent_profile::ResolvedAgentProfile>,
    >,
    /// The immutable discovered Workflow programs of this generation.
    workflows: Arc<WorkflowCatalog>,
    managed_python: ManagedPythonCatalog,
    /// The capability-source availability state belonging to the *same*
    /// generation (Issue #144).
    ///
    /// Subagent resolution must distinguish "this generation does not
    /// authorize that capability" from "the optional source that would
    /// provide it is currently unavailable". `CapabilitySnapshot` stays
    /// focused on executable capability identity — its revision advances
    /// only when the executable set changes — so the control-plane
    /// availability that answers the second question is carried here,
    /// alongside the catalog that needs it.
    capability_availability: CapabilityAvailability,
}

impl core::fmt::Debug for RuntimeResourceSnapshot {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("RuntimeResourceSnapshot")
            .field("revision", &self.revision)
            .field("project_context_files", &self.project_context_files)
            .field("skill_sources", &self.skill_sources)
            .field("agent_profile", &self.agent_profile)
            .field("context_assembly", &self.context_assembly)
            .field("capability_revision", &self.capability.revision())
            .field("subagents", &self.subagents.names())
            .finish_non_exhaustive()
    }
}

impl RuntimeResourceSnapshot {
    /// Rebuild only the live capability plane over this exact adopted binding.
    /// Authored inputs, provider bindings and context remain the values this
    /// generation already owns.
    pub(crate) fn prepare_catalog_update(
        &self,
        capability: PreparedCapabilityCandidate,
    ) -> PreparedRuntimeResources {
        PreparedRuntimeResources {
            configuration: self.configuration.clone(),
            project_context_files: self.project_context_files.to_vec(),
            agent_profile: self.agent_profile.as_deref().map(str::to_owned),
            context_assembly: self.context_assembly.clone(),
            subagents: self.subagents.as_ref().clone(),
            workflows: self.workflows.as_ref().clone(),
            managed_python: self.managed_python.clone(),
            capability,
        }
    }

    pub(crate) fn with_runtime_catalog_failure(&self, reason: String) -> Self {
        use crate::runtime::capability_inspection::{
            ResourceDiagnostic, ResourceDiagnosticSubject, ResourceFamily,
        };
        let mut snapshot = self.clone();
        let inspection = Arc::make_mut(&mut snapshot.inspection);
        inspection
            .resource_diagnostics
            .retain(|diagnostic| diagnostic.field != "runtime.catalog");
        inspection.resource_diagnostics.push(ResourceDiagnostic {
            subject: ResourceDiagnosticSubject::Collection {
                family: ResourceFamily::Mcp,
            },
            file: None,
            field: "runtime.catalog".into(),
            reason: crate::runtime::resources::RuntimeResourceLoadError::new(reason).message,
        });
        snapshot
    }

    /// Rebinds this generation's context: its configuration is replaced by
    /// the binding's complete configuration and the root profile, project
    /// instructions and agent profile are re-derived from it. The inert Skill
    /// catalog is replaced; executable Tools, environments and providers remain
    /// shared unchanged.
    pub(crate) fn with_context_binding(&self, binding: &ContextBinding) -> Result<Self, String> {
        self.configuration.as_ref().ok_or("missing configuration")?;
        let mut snapshot = self.clone();
        let agent = &binding.configuration.config.agent;
        let mut profile = self.root_profile().ok_or("missing root profile")?.clone();
        profile.inherit_project_instructions = agent.agents_md.inherit;
        snapshot.capability = Arc::new(
            self.capability
                .as_ref()
                .clone()
                .with_skills(binding.skills.clone())
                .with_resolved_profile(Some(Arc::new(profile))),
        );
        snapshot.skill_catalog = snapshot.capability.skill_catalog().map(Arc::from);
        snapshot.skill_sources = snapshot
            .capability
            .skills()
            .locations()
            .into_iter()
            .map(PathBuf::from)
            .collect::<Vec<_>>()
            .into();
        snapshot.project_context_files = binding.project_context_files.clone().into();
        snapshot.project_instructions = if agent.agents_md.inherit {
            concatenate_project_instructions(&binding.project_context_files).map(Arc::from)
        } else {
            None
        };
        snapshot.configuration = Some(Arc::new(binding.configuration.clone()));
        snapshot.resolve_profiles();
        // Context adoption does not recover an external source. Keep the
        // runtime-owned failure until a successful catalog generation replaces it.
        Arc::make_mut(&mut snapshot.inspection)
            .resource_diagnostics
            .extend(
                self.inspection
                    .resource_diagnostics
                    .iter()
                    .filter(|diagnostic| diagnostic.field == "runtime.catalog")
                    .cloned(),
            );
        Ok(snapshot)
    }

    /// The same generation carrying `configuration`, an independently
    /// composed unit (shared capacity, execution policy, Model Catalog). The
    /// old snapshot and all of its physical resources remain immutable; the
    /// caller decides whether the change advances the revision.
    pub(crate) fn with_configuration(&self, configuration: RuntimeConfiguration) -> Self {
        let mut snapshot = self.clone();
        snapshot.configuration = Some(Arc::new(configuration));
        snapshot
    }

    /// This generation with another effective Tool environment.
    #[cfg(test)]
    pub(crate) fn with_effective_environment(
        &self,
        environment: crate::tools::environment::ToolEnvironment,
    ) -> Self {
        let mut snapshot = self.clone();
        snapshot.capability = Arc::new(self.capability.with_effective_environment(environment));
        snapshot
    }

    pub(crate) fn with_revision(mut self, revision: RuntimeResourceRevision) -> Self {
        self.revision = revision;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_test_root_agents(mut self, agents: BTreeSet<SubagentName>) -> Self {
        use crate::runtime::agent_profile::{
            AgentProfileAuthority, AgentScope, resolve_agent_profile,
        };
        let profile = crate::local_runtime::config::builtin_root_profile()
            .lower()
            .unwrap();
        let resolved = resolve_agent_profile(
            &profile,
            &AgentProfileAuthority {
                tools: self.capability.available_tools(),
                availability: &self.capability_availability,
                skills: self.capability.skills(),
                workflows: &self.workflows.enabled_ids(),
                scope: AgentScope::Root,
            },
        )
        .with_root_agents(
            &agents.into_iter().collect::<Vec<_>>(),
            &self.subagents.names().into_iter().cloned().collect(),
        );
        self.capability = Arc::new(
            self.capability
                .as_ref()
                .clone()
                .with_resolved_profile(Some(Arc::new(resolved))),
        );
        self.refresh_inspection();
        self
    }

    /// Test-only resolved Root profile carrying an explicit Workflow
    /// authority list — the headless fixture has no `rustx.toml` authoring
    /// layer, so scheduled-workflow preparation needs the list injected.
    #[cfg(test)]
    pub(crate) fn with_test_root_workflows(
        mut self,
        workflows: BTreeSet<crate::runtime::workflow::WorkflowId>,
    ) -> Self {
        use crate::runtime::agent_profile::{
            AgentProfileAuthority, AgentScope, resolve_agent_profile,
        };
        let mut profile = crate::local_runtime::config::builtin_root_profile()
            .lower()
            .unwrap();
        profile.workflows = workflows;
        let resolved = resolve_agent_profile(
            &profile,
            &AgentProfileAuthority {
                tools: self.capability.available_tools(),
                availability: &self.capability_availability,
                skills: self.capability.skills(),
                workflows: &self.workflows.enabled_ids(),
                scope: AgentScope::Root,
            },
        );
        self.capability = Arc::new(
            self.capability
                .as_ref()
                .clone()
                .with_resolved_profile(Some(Arc::new(resolved))),
        );
        self.refresh_inspection();
        self
    }

    /// Preserve configuration identity while resolving newly admitted demand.
    pub(crate) fn with_admitted_capability(
        mut self,
        capability: Arc<CapabilitySnapshot>,
        availability: CapabilityAvailability,
    ) -> Self {
        self.capability = capability;
        self.capability_availability = availability;
        self.resolve_profiles();
        self
    }

    fn resolve_profiles(&mut self) {
        use crate::runtime::agent_profile::{
            AgentProfileAuthority, AgentScope, resolve_agent_profile,
        };
        let workflows = self.workflows.enabled_ids();
        let authority = AgentProfileAuthority {
            tools: self.capability.available_tools(),
            availability: &self.capability_availability,
            skills: self.capability.skills(),
            workflows: &workflows,
            scope: AgentScope::OneShotChild,
        };
        self.resolved_agents = self
            .subagents
            .definitions()
            .map(|definition| {
                (
                    definition.name().clone(),
                    Arc::new(resolve_agent_profile(definition.profile(), &authority)),
                )
            })
            .collect();
        self.refresh_inspection();
    }
    fn refresh_inspection(&mut self) {
        self.inspection = Arc::new(
            crate::runtime::capability_inspection::CapabilityInspection::collect(
                self.root_profile(),
                self.resolved_agents.iter().map(|(name, profile)| {
                    (
                        name,
                        profile.as_ref(),
                        self.subagents
                            .get(name)
                            .expect("resolved definition")
                            .instructions_source(),
                    )
                }),
                &self.workflows,
                &self.capability_availability,
                self.capability.skills(),
            ),
        );
        if let Some(configuration) = &self.configuration {
            Arc::make_mut(&mut self.inspection)
                .definitions
                .clone_from(&configuration.resource_definitions);
            Arc::make_mut(&mut self.inspection)
                .resource_diagnostics
                .clone_from(&configuration.resource_diagnostics);
        }
        self.index_inspection();
    }
    fn index_inspection(&mut self) {
        Arc::make_mut(&mut self.inspection).bind_live_policies(
            self.configuration
                .as_ref()
                .map(|configuration| configuration.config.as_ref()),
            &self.capability,
            &self.managed_python,
        );
        self.inspection_agents = self.inspection.agents.keys().cloned().collect();
        self.inspection_workflows = self.inspection.workflows.keys().cloned().collect();
    }
    pub(crate) fn inspection_agent_at(
        &self,
        ordinal: usize,
    ) -> Option<(
        &SubagentName,
        &crate::runtime::capability_inspection::AgentInspection,
    )> {
        let name = self.inspection_agents.get(ordinal)?;
        Some((name, self.inspection.agents.get(name)?))
    }
    pub(crate) fn inspection_workflow_at(
        &self,
        ordinal: usize,
    ) -> Option<(
        &crate::runtime::workflow::WorkflowId,
        &crate::runtime::capability_inspection::WorkflowInspection,
    )> {
        let name = self.inspection_workflows.get(ordinal)?;
        Some((name, self.inspection.workflows.get(name)?))
    }
    /// Read the frozen generation facts without resolution or execution.
    #[must_use]
    pub fn inspection(&self) -> &crate::runtime::capability_inspection::CapabilityInspection {
        &self.inspection
    }

    pub fn resolved_agent(
        &self,
        name: &SubagentName,
    ) -> Option<&crate::runtime::agent_profile::ResolvedAgentProfile> {
        self.resolved_agents.get(name).map(AsRef::as_ref)
    }
    #[must_use]
    pub fn root_profile(&self) -> Option<&crate::runtime::agent_profile::ResolvedAgentProfile> {
        self.capability.resolved_profile()
    }

    /// Builds one immutable generation from explicit already-loaded values
    /// and its compatible committed capability snapshot.
    #[must_use]
    pub fn new(
        revision: RuntimeResourceRevision,
        project_context_files: Vec<ProjectContextFile>,
        agent_profile: Option<String>,
        context_assembly: ContextAssembly,
        capability: Arc<CapabilitySnapshot>,
    ) -> Self {
        #[cfg(test)]
        crate::local_runtime::static_effects::observe(
            crate::local_runtime::static_effects::Effect::ResourcePublication,
        );
        let mut agent_profile = agent_profile;
        if let Some(profile) = capability.resolved_profile()
            && agent_profile.is_none()
            && !profile.instructions.is_empty()
        {
            agent_profile = Some(profile.instructions.clone());
        }
        let project_instructions = if capability
            .resolved_profile()
            .is_none_or(|profile| profile.inherit_project_instructions)
        {
            concatenate_project_instructions(&project_context_files).map(Arc::<str>::from)
        } else {
            None
        };
        let skill_catalog = capability.skill_catalog().map(Arc::<str>::from);
        let skill_sources = capability
            .skills()
            .locations()
            .into_iter()
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        let mut inspection = crate::runtime::capability_inspection::CapabilityInspection::collect(
            capability.resolved_profile(),
            std::iter::empty(),
            &WorkflowCatalog::empty(),
            &CapabilityAvailability::new(),
            capability.skills(),
        );
        let managed_python = ManagedPythonCatalog::default();
        inspection.bind_live_policies(None, &capability, &managed_python);
        Self {
            configuration: None,
            revision,
            inspection: Arc::new(inspection),
            inspection_agents: Arc::default(),
            inspection_workflows: Arc::default(),
            project_context_files: project_context_files.into(),
            project_instructions,
            skill_catalog,
            skill_sources: skill_sources.into(),
            agent_profile: agent_profile.map(Arc::<str>::from),
            context_assembly,
            capability,
            subagents: Arc::new(AgentCatalog::empty()),
            resolved_agents: std::collections::BTreeMap::new(),
            workflows: Arc::new(WorkflowCatalog::empty()),
            managed_python,
            capability_availability: CapabilityAvailability::new(),
        }
    }

    /// Freezes the generation's admitted named-subagent catalog.
    #[must_use]
    pub fn with_subagent_catalog(mut self, catalog: AgentCatalog) -> Self {
        self.subagents = Arc::new(catalog);
        self.resolve_profiles();
        self
    }

    /// The inert package identities belonging to this generation.
    #[must_use]
    pub const fn managed_python_catalog(&self) -> &ManagedPythonCatalog {
        &self.managed_python
    }

    /// Freezes inert discovery, without granting preparation authority.
    #[must_use]
    pub fn with_managed_python_catalog(mut self, catalog: ManagedPythonCatalog) -> Self {
        self.managed_python = catalog;
        self.index_inspection();
        self
    }

    /// Freezes the discovered Workflow catalog for this generation.
    #[must_use]
    pub fn with_workflow_catalog(mut self, catalog: WorkflowCatalog) -> Self {
        self.workflows = Arc::new(catalog);
        self.resolve_profiles();
        self
    }

    /// Freezes the capability-source availability belonging to this exact
    /// generation.
    #[must_use]
    pub fn with_capability_availability(mut self, availability: CapabilityAvailability) -> Self {
        self.capability_availability = availability;
        self.resolve_profiles();
        self
    }

    /// Completes a fully prepared generation after its compatible capability
    /// candidate has committed.
    #[must_use]
    pub(crate) fn from_prepared(
        revision: RuntimeResourceRevision,
        prepared: PreparedRuntimeResourceData,
        capability: Arc<CapabilitySnapshot>,
    ) -> Self {
        let mut snapshot = Self::new(
            revision,
            prepared.project_context_files,
            prepared.agent_profile,
            prepared.context_assembly,
            capability,
        );
        snapshot.configuration = prepared.configuration;
        snapshot.subagents = Arc::new(prepared.subagents);
        snapshot.workflows = Arc::new(prepared.workflows);
        snapshot.managed_python = prepared.managed_python;
        snapshot.capability_availability = prepared.capability_availability;
        snapshot.resolved_agents = prepared.resolved_agents;
        snapshot.inspection = prepared.inspection;
        if let Some(config) = &snapshot.configuration {
            Arc::make_mut(&mut snapshot.inspection)
                .definitions
                .clone_from(&config.resource_definitions);
            Arc::make_mut(&mut snapshot.inspection)
                .resource_diagnostics
                .clone_from(&config.resource_diagnostics);
        }
        snapshot.index_inspection();
        snapshot
    }

    #[must_use]
    pub fn configuration(&self) -> Option<&Arc<RuntimeConfiguration>> {
        self.configuration.as_ref()
    }

    /// The process-local generation identity.
    #[must_use]
    pub const fn revision(&self) -> RuntimeResourceRevision {
        self.revision
    }

    /// Ordered project instruction sources, global/root-most to workspace.
    #[must_use]
    pub fn project_context_files(&self) -> &[ProjectContextFile] {
        &self.project_context_files
    }

    /// The exact concatenated project instruction text.
    #[must_use]
    pub fn project_instructions(&self) -> Option<&str> {
        self.project_instructions.as_deref()
    }

    /// The exact compact Skill catalog frozen for this generation.
    #[must_use]
    pub fn skill_catalog(&self) -> Option<&str> {
        self.skill_catalog.as_deref()
    }

    /// Canonical source identities of the discovered `SKILL.md` files.
    #[must_use]
    pub fn skill_sources(&self) -> &[PathBuf] {
        &self.skill_sources
    }

    /// The immutable agent profile/persona of this runtime generation.
    #[must_use]
    pub fn agent_profile(&self) -> Option<&str> {
        self.agent_profile.as_deref()
    }

    /// One static System input for execution, compaction budgeting and
    /// configuration comparison, derived from this admitted generation.
    pub(crate) fn native_system_input(&self) -> crate::context::NativeContextInput {
        crate::context::NativeContextInput {
            core_runtime_identity: Some(format!(
                "{}\n\nCurrent working directory: {}",
                crate::context::DEFAULT_SYSTEM_PROMPT,
                self.capability.workspace_root().display()
            )),
            agent_profile: self.agent_profile().map(str::to_owned),
            workspace_instructions: self.project_instructions().map(str::to_owned),
            skill_guidance: self.skill_catalog().map(str::to_owned),
            tool_mode: self.capability.resolved_profile().map_or_else(
                crate::capabilities::selection::CodeMode::default,
                |profile| profile.tool_selection.mode,
            ),
            code_mode: self.capability.code_mode_directory(),
            permission_reminder: None,
        }
    }

    /// The certified-extension registry frozen with this generation.
    #[must_use]
    pub fn context_assembly(&self) -> &ContextAssembly {
        &self.context_assembly
    }

    /// The compatible immutable capability snapshot published with this
    /// resource generation.
    #[must_use]
    pub fn capability(&self) -> &Arc<CapabilitySnapshot> {
        &self.capability
    }

    /// The compatible capability revision.
    #[must_use]
    pub fn capability_revision(&self) -> CapabilityRevision {
        self.capability.revision()
    }

    /// The immutable named-subagent catalog admitted into this generation.
    ///
    /// A subagent invocation resolves against exactly this catalog: an
    /// attempt that owns generation R1 keeps resolving R1 even after a
    /// configuration publication has committed R2 as runtime-current.
    #[must_use]
    pub fn subagents(&self) -> &AgentCatalog {
        &self.subagents
    }

    /// The explicitly main-admitted profile ids.
    #[must_use]
    pub fn delegatable_agents(&self) -> &BTreeSet<SubagentName> {
        static EMPTY: BTreeSet<SubagentName> = BTreeSet::new();
        self.root_profile()
            .map_or(&EMPTY, |profile| &profile.agents)
    }

    /// The immutable discovered Workflow catalog.
    #[must_use]
    pub fn workflows(&self) -> &WorkflowCatalog {
        &self.workflows
    }

    /// The capability-source availability state of this exact generation.
    #[must_use]
    pub const fn capability_availability(&self) -> &CapabilityAvailability {
        &self.capability_availability
    }
}

/// A complete off-side resource candidate. Nothing in this value is visible
/// to an admitted attempt until the runtime publishes it.
pub struct PreparedRuntimeResources {
    configuration: Option<Arc<RuntimeConfiguration>>,
    project_context_files: Vec<ProjectContextFile>,
    agent_profile: Option<String>,
    context_assembly: ContextAssembly,
    subagents: AgentCatalog,
    workflows: WorkflowCatalog,
    managed_python: ManagedPythonCatalog,
    capability: PreparedCapabilityCandidate,
}

/// The non-capability half of a prepared resource candidate after the
/// capability candidate has been moved into its commit boundary.
#[derive(Clone)]
pub(crate) struct PreparedRuntimeResourceData {
    pub(crate) configuration: Option<Arc<RuntimeConfiguration>>,
    inspection: Arc<crate::runtime::capability_inspection::CapabilityInspection>,
    resolved_agents: std::collections::BTreeMap<
        SubagentName,
        Arc<crate::runtime::agent_profile::ResolvedAgentProfile>,
    >,
    project_context_files: Vec<ProjectContextFile>,
    agent_profile: Option<String>,
    context_assembly: ContextAssembly,
    subagents: AgentCatalog,
    workflows: WorkflowCatalog,
    managed_python: ManagedPythonCatalog,
    capability_availability: CapabilityAvailability,
}

impl PreparedRuntimeResourceData {
    /// Replaces the candidate's context with `binding`'s complete
    /// configuration and project instruction sources.
    pub(crate) fn set_context_binding(&mut self, binding: &ContextBinding) {
        if let Some(configuration) = &mut self.configuration {
            *configuration = Arc::new(binding.configuration.clone());
        }
        self.project_context_files
            .clone_from(&binding.project_context_files);
    }
}

impl PreparedRuntimeResources {
    #[must_use]
    pub fn with_configuration(mut self, configuration: RuntimeConfiguration) -> Self {
        self.configuration = Some(Arc::new(configuration));
        self
    }

    /// Builds one complete prepared resource candidate.
    #[must_use]
    pub fn new(
        project_context_files: Vec<ProjectContextFile>,
        agent_profile: Option<String>,
        context_assembly: ContextAssembly,
        capability: PreparedCapabilityCandidate,
    ) -> Self {
        Self {
            configuration: None,
            project_context_files,
            agent_profile,
            context_assembly,
            subagents: AgentCatalog::empty(),
            workflows: WorkflowCatalog::empty(),
            managed_python: ManagedPythonCatalog::default(),
            capability,
        }
    }

    /// Adds the candidate generation's validated named-subagent catalog.
    ///
    /// A loader validates its catalog against the *same* prepared candidate
    /// it publishes, so a definition naming an unknown capability, Skill, or
    /// model rejects the whole candidate off-side and the previous complete
    /// generation stays authoritative.
    #[must_use]
    pub fn with_subagent_catalog(mut self, catalog: AgentCatalog) -> Self {
        self.subagents = catalog;
        self
    }

    /// Adds inert package discovery to the atomic candidate.
    #[must_use]
    pub fn with_managed_python_catalog(mut self, catalog: ManagedPythonCatalog) -> Self {
        self.managed_python = catalog;
        self
    }

    /// Adds the compiled Workflow catalog to the candidate generation.
    #[must_use]
    pub fn with_workflow_catalog(mut self, catalog: WorkflowCatalog) -> Self {
        self.workflows = catalog;
        self
    }

    /// The candidate capability plane a loader validates its catalog
    /// against, before either half is published.
    #[must_use]
    pub const fn capability_candidate(&self) -> &PreparedCapabilityCandidate {
        &self.capability
    }

    /// The candidate generation's named-subagent catalog.
    #[must_use]
    pub const fn subagent_catalog(&self) -> &AgentCatalog {
        &self.subagents
    }

    pub(crate) fn into_parts(self) -> (PreparedCapabilityCandidate, PreparedRuntimeResourceData) {
        let Self {
            configuration,
            project_context_files,
            agent_profile,
            context_assembly,
            subagents,
            workflows,
            managed_python,
            capability,
        } = self;
        let capability_availability = capability.availability().clone();
        // Finalize all generation facts before capability commit. Publication
        // moves these values unchanged; no resolver runs after the commit.
        let enabled = workflows.enabled_ids();
        let authority = crate::runtime::agent_profile::AgentProfileAuthority {
            tools: capability.available_tools(),
            availability: &capability_availability,
            skills: capability.skills(),
            workflows: &enabled,
            scope: crate::runtime::agent_profile::AgentScope::OneShotChild,
        };
        let resolved_agents: std::collections::BTreeMap<_, _> = subagents
            .definitions()
            .map(|definition| {
                (
                    definition.name().clone(),
                    Arc::new(crate::runtime::agent_profile::resolve_agent_profile(
                        definition.profile(),
                        &authority,
                    )),
                )
            })
            .collect();
        let inspection = crate::runtime::capability_inspection::CapabilityInspection::collect(
            capability.resolved_profile(),
            resolved_agents.iter().map(|(name, profile)| {
                (
                    name,
                    profile.as_ref(),
                    subagents
                        .get(name)
                        .expect("resolved definition")
                        .instructions_source(),
                )
            }),
            &workflows,
            &capability_availability,
            capability.skills(),
        );
        (
            capability,
            PreparedRuntimeResourceData {
                configuration,
                inspection: Arc::new(inspection),
                resolved_agents,
                project_context_files,
                agent_profile,
                context_assembly,
                subagents,
                workflows,
                managed_python,
                capability_availability,
            },
        )
    }
}

/// One bounded resource-load failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeResourceLoadError {
    /// Bounded diagnostic safe for Runtime Client presentation.
    pub message: String,
    /// Optional authoritative local document context for offline diagnostics.
    pub source_file: Option<PathBuf>,
    pub field_path: Option<String>,
    /// Static category authored by the loader, never interpolated resource contents.
    pub diagnostic_reason: Option<&'static str>,
    pub inspection: Box<ResourceDiagnosticContext>,
}

/// Optional source context. Kept compact at the ordinary resource error boundary.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ResourceDiagnosticContext {
    pub category: Option<&'static str>,
    pub correction: Option<&'static str>,
    pub detail: Option<String>,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

impl RuntimeResourceLoadError {
    /// Creates a bounded diagnostic.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        let mut message = message.into();
        if message.len() > MAX_RESOURCE_DIAGNOSTIC_BYTES {
            let mut boundary = MAX_RESOURCE_DIAGNOSTIC_BYTES;
            while !message.is_char_boundary(boundary) {
                boundary -= 1;
            }
            message.truncate(boundary);
            message.push('…');
        }
        Self {
            message,
            source_file: None,
            field_path: None,
            diagnostic_reason: None,
            inspection: Box::default(),
        }
    }
    /// Attach context at the resource owner, without parsing diagnostic text.
    #[must_use]
    pub fn at(mut self, file: &Path, field: impl Into<String>) -> Self {
        self.source_file = Some(file.into());
        self.field_path = Some(field.into());
        self
    }
    /// Attach a safe static explanation for offline diagnostics.
    #[must_use]
    pub fn because(mut self, reason: &'static str) -> Self {
        self.diagnostic_reason = Some(reason);
        self
    }
}

impl core::fmt::Display for RuntimeResourceLoadError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for RuntimeResourceLoadError {}

/// Loads global instructions followed by instructions at the workspace boundary.
/// Each directory contributes its AGENTS.md if present.
/// The global directory is the fixed User resource root, independent of `--config`.
/// Unrelated ancestor instructions are outside this workspace's authority.
///
/// # Errors
///
/// Returns a bounded diagnostic when an existing directory cannot be canonicalized,
/// a candidate cannot be inspected/read, or selected content is not UTF-8.
pub fn load_project_context_files(
    workspace: Option<&Path>,
    user_directory: &Path,
) -> Result<Vec<ProjectContextFile>, RuntimeResourceLoadError> {
    let workspace = workspace
        .map(|workspace| {
            std::fs::canonicalize(workspace).map_err(|error| {
                RuntimeResourceLoadError::new(format!(
                    "cannot canonicalize workspace {}: {error}",
                    workspace.display()
                ))
            })
        })
        .transpose()?;
    let user_directory = match std::fs::canonicalize(user_directory) {
        Ok(path) => Some(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(RuntimeResourceLoadError::new(format!(
                "cannot canonicalize global instruction directory {}: {error}",
                user_directory.display()
            )));
        }
    };
    let mut files: Vec<ProjectContextFile> = Vec::new();
    for directory in user_directory.iter().chain(workspace.iter()) {
        if let Some(file) = load_context_file_from_directory(directory)?
            && !files.iter().any(|existing| existing.path == file.path)
        {
            files.push(file);
        }
    }
    Ok(files)
}

/// Project resource reads follow canonical targets, never lexical prefixes.
/// Missing resources remain the loader's error; existing ancestors are still
/// checked so a missing leaf cannot hide an external symlink. No syscall-race
/// protection is claimed against an actively hostile local OS user.
pub(crate) fn validate_project_resource_path(
    workspace: &Path,
    path: &Path,
) -> Result<(), RuntimeResourceLoadError> {
    fn target(path: &Path) -> std::io::Result<PathBuf> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => std::fs::canonicalize(path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let parent = path.parent().ok_or(e)?;
                let name = path
                    .file_name()
                    .ok_or_else(|| std::io::Error::other("invalid resource path"))?;
                Ok(target(parent)?.join(name))
            }
            Err(e) => Err(e),
        }
    }
    // A capture depends on the path it authorizes even when authorization
    // fails, so that repairing the path recaptures it.
    rustx_bounded_file::record_read(path);
    // The owner supplies the canonical workspace captured at launch. Do not
    // recanonicalize that authority: replacing the workspace itself with a
    // symlink must not transfer its trust to the new target.
    let resolved = target(path).map_err(|e| {
        RuntimeResourceLoadError::new(format!(
            "cannot authorize project resource {}: {e}",
            path.display()
        ))
    })?;
    if !resolved.starts_with(workspace) {
        return Err(RuntimeResourceLoadError::new(format!(
            "project resource {} is outside workspace boundary {}",
            path.display(),
            workspace.display()
        )));
    }
    Ok(())
}

fn load_context_file_from_directory(
    directory: &Path,
) -> Result<Option<ProjectContextFile>, RuntimeResourceLoadError> {
    let path = directory.join(PROJECT_CONTEXT_FILENAME);
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            rustx_bounded_file::record_read(&path);
            return Err(RuntimeResourceLoadError::new(format!(
                "cannot inspect project context file {}: {error}",
                path.display()
            )));
        }
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    validate_project_resource_path(directory, &path)
        .map_err(|error| error.at(&path, "projectInstructions"))?;
    let bytes = rustx_bounded_file::read_bounded(&path).map_err(|error| {
        RuntimeResourceLoadError::new(format!(
            "cannot read project context file {}: {error}",
            path.display()
        ))
        .at(&path, "projectInstructions")
    })?;
    let content = String::from_utf8(bytes).map_err(|error| {
        RuntimeResourceLoadError::new(format!(
            "project context file {} is not UTF-8: {error}",
            path.display()
        ))
        .at(&path, "projectInstructions")
    })?;
    let content = strip_instruction_bom(&content).to_owned();
    Ok(Some(ProjectContextFile { path, content }))
}

fn concatenate_project_instructions(files: &[ProjectContextFile]) -> Option<String> {
    let parts = files
        .iter()
        .filter(|file| !file.content.trim().is_empty())
        .map(|file| {
            let path = file
                .path
                .to_string_lossy()
                .replace('&', "&amp;")
                .replace('"', "&quot;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            format!(
                "<project_instructions path=\"{path}\">\n{}\n</project_instructions>",
                file.content
            )
        })
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| {
        format!(
            "Project-specific instructions and guidelines:\n\n{}",
            parts.join("\n\n")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{concatenate_project_instructions, load_project_context_files};

    #[test]
    fn project_context_stays_inside_workspace_boundary() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().join("root");
        let middle = root.join("middle");
        let child = middle.join("leaf");
        std::fs::create_dir_all(&child).expect("workspace");
        std::fs::write(root.join("AGENTS.md"), "\u{feff}root agents").expect("root AGENTS");
        std::fs::write(middle.join("AGENTS.md"), "middle agents").expect("middle AGENTS");
        std::fs::write(child.join("AGENTS.md"), "child agents").expect("child AGENTS");

        let files =
            load_project_context_files(Some(&child), &directory.path().join("missing-user"))
                .expect("project context");
        let canonical_root = std::fs::canonicalize(&root).expect("canonical root");
        assert_eq!(
            files
                .iter()
                .filter_map(|file| {
                    let parent = file.path.parent()?;
                    parent
                        .strip_prefix(&canonical_root)
                        .ok()
                        .map(|relative| (relative.to_path_buf(), file.content.clone()))
                })
                .collect::<Vec<_>>(),
            vec![(
                std::path::PathBuf::from("middle/leaf"),
                "child agents".to_owned(),
            ),]
        );
        assert_eq!(
            concatenate_project_instructions(&files),
            Some(format!(
                "Project-specific instructions and guidelines:\n\n<project_instructions path=\"{}\">\nchild agents\n</project_instructions>",
                files[0].path.display()
            ))
        );
    }

    #[test]
    fn guidance_discovery_only_loads_agents_md() {
        let directory = tempfile::tempdir().unwrap();
        let global = directory.path().join("user");
        let workspace = directory.path().join("workspace");
        for root in [&global, &workspace] {
            std::fs::create_dir_all(root).unwrap();
            std::fs::write(root.join("AGENTS.override.md"), "override").unwrap();
            std::fs::write(root.join("CLAUDE.md"), "other guidance").unwrap();
        }
        assert_eq!(
            load_project_context_files(Some(&workspace), &global).unwrap(),
            [] as [crate::runtime::resources::ProjectContextFile; 0]
        );
        std::fs::write(global.join("AGENTS.md"), "global").unwrap();
        std::fs::write(workspace.join("AGENTS.md"), "workspace").unwrap();
        let files = load_project_context_files(Some(&workspace), &global).unwrap();
        assert_eq!(
            files
                .iter()
                .map(|file| file.content.as_str())
                .collect::<Vec<_>>(),
            ["global", "workspace"]
        );
    }

    #[test]
    fn project_context_bom_removal_is_deterministic() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let workspace = directory.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        std::fs::write(workspace.join("AGENTS.md"), b"\xef\xbb\xbfwith bom").expect("context file");

        let files =
            load_project_context_files(Some(&workspace), &directory.path().join("missing-user"))
                .expect("project context");
        let canonical_workspace = std::fs::canonicalize(&workspace).expect("canonical workspace");
        let selected = files
            .iter()
            .find(|file| file.path.starts_with(&canonical_workspace))
            .expect("context file");
        assert_eq!(selected.content, "with bom");
    }

    #[test]
    fn overlapping_global_and_workspace_context_is_loaded_once() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("AGENTS.md"), "shared guidance").unwrap();
        let files = load_project_context_files(Some(directory.path()), &directory.path().join("."))
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].content, "shared guidance");
    }

    #[test]
    fn instruction_source_markers_preserve_content_and_escape_paths() {
        let files = [
            super::ProjectContextFile {
                path: "global/\"<&>指令.md".into(),
                content: "  exact global guidance\n".into(),
            },
            super::ProjectContextFile {
                path: "empty.md".into(),
                content: " \n\t".into(),
            },
            super::ProjectContextFile {
                path: "workspace/AGENTS.md".into(),
                content: "workspace guidance".into(),
            },
        ];
        assert_eq!(
            concatenate_project_instructions(&files).unwrap(),
            "Project-specific instructions and guidelines:\n\n<project_instructions path=\"global/&quot;&lt;&amp;&gt;指令.md\">\n  exact global guidance\n\n</project_instructions>\n\n<project_instructions path=\"workspace/AGENTS.md\">\nworkspace guidance\n</project_instructions>"
        );
        assert!(concatenate_project_instructions(&files[1..2]).is_none());
        assert!(concatenate_project_instructions(&[]).is_none());
    }
}

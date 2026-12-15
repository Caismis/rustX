//! The immutable active capability snapshot.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::capabilities::tools::AvailableToolCatalog;
use crate::protocol::manifest::CapabilitiesManifest;
use crate::runtime::identity::{CapabilityRevision, ConversationId};
use crate::skills::SkillSnapshot;
use crate::tools::environment::ToolEnvironment;
use crate::tools::executor::ToolRegistry;
use crate::tools::mcp::{McpRuntimeLeaseAuthority, McpRuntimeLeaseSet, McpServerBindings};

/// The immutable capability snapshot observed by one attempt.
///
/// ```text
/// CapabilitySnapshot
/// ├── CapabilityRevision
/// ├── immutable ToolRegistry handle
/// ├── immutable Skill snapshot/catalog
/// ├── SkillId + SkillVersionId bindings
/// └── effective ToolEnvironment
/// ```
///
/// The snapshot is fully immutable: an attempt uses exactly this snapshot
/// for its complete lifetime, and Skill candidates never mutate it. The
/// The `ToolRegistry` handle is the immutable registry for this exact
/// capability revision; a later candidate owns a different registry handle.
#[derive(Clone)]
pub struct CapabilitySnapshot {
    conversation_id: ConversationId,
    workspace_root: PathBuf,
    revision: CapabilityRevision,
    tool_registry: Arc<ToolRegistry>,
    available_tools: Arc<AvailableToolCatalog>,
    skills: Arc<SkillSnapshot>,
    resolved_profile: Option<Arc<crate::runtime::agent_profile::ResolvedAgentProfile>>,
    selected_skill_entries: Arc<[crate::skills::SkillCatalogEntry]>,
    effective_environment: ToolEnvironment,
    /// The physical MCP lease authority paired with this exact immutable
    /// capability generation. It is deliberately part of the snapshot
    /// rather than read from mutable coordinator-current state at attempt
    /// admission.
    mcp_lease_authority: Arc<McpRuntimeLeaseAuthority>,
    /// The MCP server bindings of this exact generation (Issue #145): the
    /// configured set plus the synthesized managed-Python-package bindings
    /// (Issue #174).
    ///
    /// This is source authority, not live runtime state: it is what a
    /// subagent resolution freezes so a child can establish its own
    /// transport to exactly the servers its selected tools need. It is
    /// deliberately part of the immutable snapshot rather than read from
    /// mutable coordinator-current inputs, so a reload between the parent's
    /// freeze and the child's materialization cannot change the transport
    /// the child connects.
    mcp_servers: Arc<McpServerBindings>,
}

/// Two snapshots are equal when their capability content is equal: the
/// revision, ordered canonical tool definitions, Skill snapshot, environment
/// identities, and effective environment. Executor pointer identity is not
/// compared.
impl PartialEq for CapabilitySnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.conversation_id == other.conversation_id
            && self.workspace_root == other.workspace_root
            && self.revision == other.revision
            && self.tool_registry.definitions() == other.tool_registry.definitions()
            && self.available_tools == other.available_tools
            && self
                .resolved_profile
                .as_ref()
                .map(|profile| &profile.routes)
                == other
                    .resolved_profile
                    .as_ref()
                    .map(|profile| &profile.routes)
            && self.skills == other.skills
            && self.effective_environment == other.effective_environment
    }
}

impl core::fmt::Debug for CapabilitySnapshot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CapabilitySnapshot")
            .field("conversation_id", &self.conversation_id)
            .field("workspace_root", &self.workspace_root)
            .field("revision", &self.revision)
            .field("available_tools", &self.available_tools)
            .field("skills", &self.skills)
            .field("effective_environment", &self.effective_environment)
            .finish_non_exhaustive()
    }
}

impl CapabilitySnapshot {
    /// Replace inert discovery metadata without changing executable capability
    /// identity or its physical resource owners.
    pub(crate) fn with_skills(mut self, skills: Arc<SkillSnapshot>) -> Self {
        if self.skills == skills {
            return self;
        }
        self.skills = skills;
        let profile = self.resolved_profile.clone();
        self.with_resolved_profile(profile)
    }
    pub(crate) fn with_resolved_profile(
        mut self,
        profile: Option<Arc<crate::runtime::agent_profile::ResolvedAgentProfile>>,
    ) -> Self {
        self.selected_skill_entries = self
            .skills
            .catalog_entries()
            .iter()
            .filter(|entry| {
                profile
                    .as_ref()
                    .is_none_or(|profile| profile.skills.contains(&entry.name))
            })
            .cloned()
            .collect::<Vec<_>>()
            .into();
        self.resolved_profile = profile;
        self
    }
    #[must_use]
    pub fn resolved_profile(&self) -> Option<&crate::runtime::agent_profile::ResolvedAgentProfile> {
        self.resolved_profile.as_deref()
    }

    /// Builds the immutable snapshot from the prepared candidate pieces.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        conversation_id: ConversationId,
        workspace_root: PathBuf,
        revision: CapabilityRevision,
        tool_registry: Arc<ToolRegistry>,
        available_tools: Arc<AvailableToolCatalog>,
        skills: Arc<SkillSnapshot>,
        effective_environment: ToolEnvironment,
        mcp_lease_authority: Arc<McpRuntimeLeaseAuthority>,
        mcp_servers: Arc<McpServerBindings>,
    ) -> Self {
        Self {
            conversation_id,
            workspace_root,
            revision,
            tool_registry,
            available_tools,
            selected_skill_entries: skills.catalog_entries().into(),
            skills,
            resolved_profile: None,
            effective_environment,
            mcp_lease_authority,
            mcp_servers,
        }
    }

    /// This generation with another effective Tool environment.
    #[cfg(test)]
    pub(crate) fn with_effective_environment(&self, environment: ToolEnvironment) -> Self {
        Self {
            effective_environment: environment,
            ..self.clone()
        }
    }

    /// The configured MCP server bindings of this immutable generation.
    #[must_use]
    pub fn mcp_servers(&self) -> &McpServerBindings {
        &self.mcp_servers
    }

    /// The conversation owner of this immutable capability snapshot.
    #[must_use]
    pub fn conversation_id(&self) -> &ConversationId {
        &self.conversation_id
    }

    /// The canonical Workspace owner of this immutable capability snapshot.
    #[must_use]
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// The monotonic capability revision of this snapshot.
    #[must_use]
    pub fn revision(&self) -> CapabilityRevision {
        self.revision
    }

    /// The immutable `ToolRegistry` handle of the attempt's capability set.
    #[must_use]
    pub fn tool_registry(&self) -> &Arc<ToolRegistry> {
        &self.tool_registry
    }

    /// Unqualified script registrations. Namespaced sources are projected
    /// separately so their raw names cannot collide in this flat registry.
    #[must_use]
    pub fn script_registry(&self) -> &Arc<ToolRegistry> {
        &self.available_tools.script_registry
    }

    /// The route decisions frozen with this generation, including pending sources.
    #[must_use]
    pub fn tool_routes(&self) -> Option<&super::selection::ToolRouteProjection> {
        self.resolved_profile().map(|profile| &profile.routes)
    }

    /// Prepared script calls share the exact registrations used for direct
    /// calls and fixed Workflow leaves. Pending namespaces have no entries yet.
    pub(crate) fn script_registrations(
        &self,
    ) -> impl Iterator<Item = crate::tools::executor::ToolRegistration> + '_ {
        self.script_registry()
            .registrations()
            .into_iter()
            .chain(self.script_sources().cloned())
    }

    pub(crate) fn script_definitions(
        &self,
    ) -> impl Iterator<Item = &crate::tools::types::ToolDefinition> {
        self.script_registry()
            .definition_refs()
            .chain(self.script_sources().map(|entry| &entry.definition))
    }

    fn script_sources(&self) -> impl Iterator<Item = &crate::tools::executor::ToolRegistration> {
        use super::selection::{RouteStatus, SourceExposure, definition_route};
        let profile = self.resolved_profile();
        self.available_tools
            .registrations()
            .iter()
            .filter(move |entry| {
                let Some(profile) = profile else {
                    return false;
                };
                let definition = &entry.definition;
                let Some(source) = definition.origin.source() else {
                    return false;
                };
                profile
                    .tool_selection
                    .sources
                    .get(&source)
                    .is_some_and(|policy| {
                        policy.exposure_for(definition.source_local_name())
                            != SourceExposure::Disabled
                    })
                    && definition_route(&profile.routes, definition)
                        .is_some_and(|route| route.script == RouteStatus::Allowed)
            })
    }

    /// The immutable available Tool catalog, including inactive Tools.
    #[must_use]
    pub fn available_tools(&self) -> &AvailableToolCatalog {
        &self.available_tools
    }

    /// Execution bindings available to independent profile selection for MCP
    /// Resources. The resolved profile carries this Agent's actual entitlement.
    #[must_use]
    pub fn resource_sources(
        &self,
    ) -> &std::collections::BTreeSet<crate::capabilities::ToolSourceId> {
        self.available_tools.resource_sources()
    }

    /// The immutable Skill snapshot/catalog.
    #[must_use]
    pub fn skills(&self) -> &Arc<SkillSnapshot> {
        &self.skills
    }

    /// The attempt's immutable effective `ToolEnvironment`.
    ///
    /// Skills do not contribute entries. The value is the base authorized
    /// environment captured for this capability generation.
    #[must_use]
    pub fn effective_environment(&self) -> &ToolEnvironment {
        &self.effective_environment
    }

    /// Acquires the physical MCP leases paired with this immutable
    /// capability generation.
    pub(crate) fn hook_mcp_binding(
        &self,
        id: &crate::runtime::identity::McpServerId,
    ) -> Option<crate::tools::mcp::McpRuntimeBinding> {
        self.mcp_lease_authority.for_server(id)
    }

    pub(crate) fn acquire_mcp_leases(&self) -> Option<McpRuntimeLeaseSet> {
        self.mcp_lease_authority.acquire()
    }

    /// The exact rendered Skill capability guidance of this immutable
    /// capability snapshot. Context Assembly renders it into the request-time
    /// Effective System Prompt; it is not canonical conversation history.
    #[must_use]
    pub fn skill_catalog(&self) -> Option<String> {
        self.skill_catalog_for(self.tool_registry().model_definition_refs())
    }

    pub(crate) fn skill_catalog_for(
        &self,
        tools: &[crate::tools::types::ModelToolDefinition],
    ) -> Option<String> {
        use super::selection::SourceExposure::Direct;
        use crate::skills::SkillReadTool;
        let entries = self.model_skill_entries();
        if entries.is_empty() {
            return None;
        }
        let declared = |name: &str| {
            self.native_route(name) == Direct && tools.iter().any(|tool| tool.name == name)
        };
        let reader = match (declared("read"), declared("bash")) {
            (true, _) => SkillReadTool::Read,
            (_, true) => SkillReadTool::Bash,
            _ if self.code_mode_enabled() => SkillReadTool::Discovery,
            _ => return None,
        };
        Some(crate::skills::render_skill_catalog(entries, reader))
    }

    pub(crate) fn native_route(&self, name: &str) -> super::selection::SourceExposure {
        use super::selection::SourceExposure::{CodeMode, Direct, Disabled};
        let has = |registry: &ToolRegistry| {
            registry.definition_refs().any(|tool| {
                tool.origin == crate::tools::types::ToolOrigin::Builtin && tool.name == name
            })
        };
        if has(self.tool_registry()) {
            Direct
        } else if has(self.script_registry()) {
            CodeMode
        } else {
            Disabled
        }
    }

    fn code_mode_enabled(&self) -> bool {
        self.tool_registry()
            .definition_refs()
            .any(crate::tools::code_mode::is_wrapper)
    }

    pub(crate) fn code_mode_directory(
        &self,
    ) -> Option<rustx_types::context::code_mode::CodeModeDirectory> {
        self.code_mode_enabled().then(|| {
            crate::tools::code_mode::Directory::model_directory(
                self,
                self.tool_registry().model_definition_refs(),
            )
        })
    }

    /// Exact profile-selected Skill metadata, independent of Tool selection.
    #[must_use]
    pub fn model_skill_entries(&self) -> &[crate::skills::SkillCatalogEntry] {
        &self.selected_skill_entries
    }

    /// The deterministic `CapabilitiesManifest` data of this snapshot.
    #[must_use]
    pub fn to_capabilities_manifest(&self) -> CapabilitiesManifest {
        CapabilitiesManifest {
            revision: self.revision,
            // Manifest provenance is the complete immutable capability set.
            // Model visibility is projected separately through the Skill
            // snapshot's Skill-level visible catalog; `disable-model-
            // invocation` must not erase runtime ownership.
            skills: self.skills.bindings().to_vec(),
            tools: self
                .tool_registry
                .definitions()
                .iter()
                .map(|definition| crate::protocol::manifest::ToolBinding {
                    tool_id: definition.id.clone(),
                    name: definition.name.clone(),
                    origin: definition.origin.clone(),
                })
                .collect(),
            mcp: self
                .tool_registry
                .definitions()
                .into_iter()
                .filter_map(|definition| match definition.origin {
                    crate::tools::types::ToolOrigin::Mcp { server_id, .. } => Some(server_id),
                    crate::tools::types::ToolOrigin::Builtin
                    | crate::tools::ToolOrigin::Host { .. } => None,
                    crate::tools::types::ToolOrigin::ManagedPython { package } => {
                        Some(crate::tools::python::python_server_id(&package))
                    }
                })
                .chain(
                    self.resolved_profile
                        .iter()
                        .flat_map(|profile| &profile.resource_sources)
                        .map(crate::tools::mcp::source_server_id),
                )
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .map(|server_id| crate::protocol::manifest::McpBinding { server_id })
                .collect(),
        }
    }
}

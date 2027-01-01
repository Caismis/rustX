use super::units::{copy_unit_provenance, owns, unit_keys};
use super::{
    AdmittedSessionConfig, BTreeMap, CurrentRuntimeConfig, IndependentPolicy, Origin,
    ProspectiveSessionConfig, SessionLocations, application,
};
impl ProspectiveSessionConfig {
    pub(in crate::local_runtime) fn admitted_agent_dependencies(
        &self,
    ) -> std::collections::BTreeSet<rustx_events::runtime::subagent::SubagentName> {
        let mut names: std::collections::BTreeSet<_> =
            self.config.agent.agents.iter().cloned().collect();
        for entry in self.workflows.entries().values() {
            if entry
                .source
                .agent_nodes()
                .iter()
                .any(|node| self.subagents.get(&node.profile).is_none())
            {
                continue;
            }
            names.extend(
                entry
                    .source
                    .agent_nodes()
                    .iter()
                    .map(|node| node.profile.clone()),
            );
        }
        names
    }

    fn normalized_capabilities(
        &self,
    ) -> (
        CurrentRuntimeConfig,
        std::collections::BTreeSet<rustx_declarations::capabilities::source::ToolSourceId>,
    ) {
        let mut config = self.config.as_ref().clone();
        config.approval_mode =
            rustx_declarations::runtime::permission::mode::ExecutionPermissionMode::default();
        config.model_timeout_policy = super::super::config::ModelTimeoutPolicyDocument::default();
        config.tool_deadline_policy = super::super::config::ToolDeadlinePolicyDocument::default();
        config.mcp_startup_policy = super::super::config::McpStartupPolicyDocument::default();
        config.subagents = super::super::config::SubagentsDocument::default();
        config.agent.model = None;
        let demand =
            super::super::composition::admitted_source_demand(&config, self.managed_python.clone());
        config.plugin_packages.clear();
        config.hooks.clear();
        config.hook_grants.clear();
        config.phase_budget_seconds.clear();
        let mut selected = std::collections::BTreeSet::new();
        let mut include =
            |tools: &rustx_declarations::capabilities::selection::ToolSelectionDocument| {
                selected.extend(
                    tools
                        .sources
                        .keys()
                        .filter(|id| {
                            tools.demand(id)
                                != rustx_declarations::capabilities::selection::SourceDemand::None
                        })
                        .cloned(),
                );
            };
        include(&config.agent.tools);
        for name in &config.agent.agents {
            if let Some(agent) = self.subagents.get(name) {
                include(&agent.profile().tools);
            }
        }
        for entry in self.workflows.entries().values() {
            selected.extend(entry.source.required_sources().cloned());
        }
        config.mcp_servers.retain(|id, _| {
            let id = rustx_declarations::capabilities::source::ToolSourceId::Mcp(id.clone());
            demand.sources.contains(&id) || selected.contains(&id)
        });
        (config, demand.sources)
    }

    pub(crate) fn same_capabilities(&self, other: &Self) -> bool {
        let (a, demand_a) = self.normalized_capabilities();
        let (b, demand_b) = other.normalized_capabilities();
        if (&a, demand_a) != (&b, demand_b)
            || self.plugin_mcp_servers != other.plugin_mcp_servers
            || !self
                .plugin_bindings
                .same_capabilities(&other.plugin_bindings)
        {
            return false;
        }
        let agents = self.admitted_agent_dependencies();
        if agents != other.admitted_agent_dependencies()
            || agents
                .iter()
                .any(|name| self.subagents.get(name) != other.subagents.get(name))
        {
            return false;
        }
        if self.workflows.locations != other.workflows.locations
            || self
                .workflows
                .entries()
                .keys()
                .ne(other.workflows.entries().keys())
            || self.workflows.entries().keys().any(|id| {
                let view = |source: &Self| {
                    source.workflows.entries().get(id).map(|entry| {
                        (
                            entry.source.tool_identity(),
                            entry.source.run_snapshot().source_revision.clone(),
                        )
                    })
                };
                view(self) != view(other)
            })
        {
            return false;
        }
        if self.managed_python != other.managed_python {
            return false;
        }
        let selected = |source: &Self| {
            let activation = crate::capabilities::AgentActivation {
                profile: source.config.agent.clone(),
                delegated_skills: super::super::composition::delegated_skill_selections(
                    &source.config,
                    &source.subagents,
                    &source.workflows,
                ),
                ..Default::default()
            };
            source
                .skills
                .packages()
                .iter()
                .filter(|package| activation.selects_skill(package))
                .map(|package| {
                    (
                        package.id().clone(),
                        package.version_id().clone(),
                        package.source(),
                        package.location().to_owned(),
                    )
                })
                .collect::<Vec<_>>()
        };
        selected(self) == selected(other)
    }

    pub(crate) fn same_context(&self, other: &Self) -> bool {
        self.project_context_files == other.project_context_files
    }

    pub(crate) fn same_skill_catalog(&self, other: &Self) -> bool {
        self.skills == other.skills
            && self.invalid_skills == other.invalid_skills
            && self.observed_skills == other.observed_skills
    }

    pub(crate) fn same_provider(&self, other: &Self) -> bool {
        self.same_session_model(other) && self.same_workflow_models(other)
    }

    fn same_workflow_models(&self, other: &Self) -> bool {
        let (left, right) = (
            self.workflow_model_selections(),
            other.workflow_model_selections(),
        );
        left.len() == right.len()
            && left.iter().all(|(node, selection)| {
                right.get(node).is_some_and(|other_selection| {
                    self.models.same_invocation(
                    selection,
                    &other.models,
                    other_selection,
                    rustx_declarations::model::request_params::RequestParamsLayer::SessionOverrides,
                )
                })
            })
    }

    pub(crate) fn same_session_model(&self, other: &Self) -> bool {
        self.same_model(self.session_model(), other, other.session_model())
    }

    pub(crate) fn preserves_adopted_models(
        &self,
        adopted: &Self,
        allows_unbound: impl Fn(&rustx_declarations::model::catalog::ModelRef) -> bool,
    ) -> bool {
        adopted
            .workflow_model_selections()
            .values()
            .all(|selection| {
                allows_unbound(&selection.model)
                    || adopted.models.same_invocation(
                        selection,
                        &self.models,
                        selection,
                        rustx_declarations::model::request_params::RequestParamsLayer::SessionOverrides,
                    )
            })
    }

    fn workflow_model_selections(
        &self,
    ) -> std::collections::BTreeMap<
        (rustx_transcript::runtime::workflow::WorkflowId, String),
        rustx_declarations::model::session::ModelSelection,
    > {
        self.workflows
            .entries()
            .iter()
            .flat_map(|(id, entry)| {
                entry
                    .source
                    .model_policy_nodes()
                    .into_iter()
                    .filter_map(|node| Some(((id.clone(), node.path), node.policy.selection()?)))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn same_model(
        &self,
        left: &crate::model::session::SessionModelConfig,
        other: &Self,
        right: &crate::model::session::SessionModelConfig,
    ) -> bool {
        crate::model::session::same_session_invocation(&self.models, left, &other.models, right)
    }

    pub(crate) fn selection_unavailable(&self) -> Option<String> {
        crate::model::session::analyze_session_model_config(&self.models, self.session_model())
            .err()
            .map(|error| error.to_string())
    }

    pub(crate) fn same_catalog(&self, other: &Self) -> bool {
        let provenance = |source: &BTreeMap<String, Origin>| {
            source
                .iter()
                .filter(|(key, _)| owns(unit_keys(application::ApplyUnit::Provider), key))
                .map(|(key, origin)| (key.clone(), origin.clone()))
                .collect::<Vec<_>>()
        };
        let default = |source: &Self| {
            source
                .effective
                .agent
                .as_ref()
                .and_then(|agent| agent.model.clone())
        };
        self.models == other.models
            && self.config.agent.model == other.config.agent.model
            && self.effective.models == other.effective.models
            && self.effective.providers == other.effective.providers
            && default(self) == default(other)
            && provenance(&self.provenance) == provenance(&other.provenance)
    }

    pub(crate) fn with_published_catalog(mut self, published: &Self) -> Self {
        self.models = published.models.clone();
        std::sync::Arc::make_mut(&mut self.config)
            .agent
            .model
            .clone_from(&published.config.agent.model);
        self.effective
            .models
            .clone_from(&published.effective.models);
        self.effective
            .providers
            .clone_from(&published.effective.providers);
        self.effective
            .agent
            .get_or_insert_with(Default::default)
            .model = published
            .effective
            .agent
            .as_ref()
            .and_then(|agent| agent.model.clone());
        copy_unit_provenance(
            &mut self.provenance,
            &published.provenance,
            application::ApplyUnit::Provider,
        );
        self.component_revisions.insert(
            application::ApplyUnit::Provider,
            published.component_revisions[&application::ApplyUnit::Provider].clone(),
        );
        self
    }

    pub(super) fn with_creation_catalog(self, published: &Self) -> Self {
        self.with_published_catalog(published)
    }

    pub(crate) fn retaining_context_from(mut self, adopted: &Self) -> Self {
        self.project_context_files
            .clone_from(&adopted.project_context_files);
        copy_unit_provenance(
            &mut self.provenance,
            &adopted.provenance,
            application::ApplyUnit::Instructions,
        );
        self.component_revisions.insert(
            application::ApplyUnit::Instructions,
            adopted.component_revisions[&application::ApplyUnit::Instructions].clone(),
        );
        self
    }

    /// Capture process credentials after coherent User and Workspace resolution.
    /// # Errors
    /// Rejects changed physical resource authority before credential capture.
    pub fn admit(
        self,
        credentials: impl FnOnce() -> crate::credentials::CredentialSnapshot,
    ) -> Result<AdmittedSessionConfig, String> {
        self.validate_resource_authority()?;
        Ok(AdmittedSessionConfig {
            binding_revision: 1,
            credentials: credentials(),
            prospective: Box::new(self),
        })
    }
    /// Recheck physical targets immediately before resource preparation. This
    /// never rereads launch documents and is not an execution filesystem sandbox.
    pub(crate) fn validate_resource_authority(&self) -> Result<(), String> {
        if matches!(
            self.workspace_resources,
            super::WorkspaceResourceAuthority::Authored(_)
        ) && !super::capture::canonical_directory(&self.workspace)
            .is_ok_and(|current| current == self.workspace)
        {
            return Err("Workspace physical binding changed after capture".into());
        }
        let agents = self.admitted_agent_dependencies();
        for role in self
            .role_sources
            .values()
            .filter(|role| agents.contains(&role.identity))
        {
            if role.layer == "session" {
                continue;
            }
            if role.layer == "workspace"
                && matches!(
                    self.workspace_resources,
                    super::WorkspaceResourceAuthority::Bound
                )
            {
                continue;
            }
            let boundary = if role.layer == "workspace" {
                &self.workspace
            } else {
                &self.agent_root
            };
            crate::runtime::resources::validate_project_resource_path(boundary, &role.selected)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub(crate) fn validate_probe_authority(&self) -> Result<(), String> {
        if let super::WorkspaceResourceAuthority::Authored(identity) = self.workspace_resources
            && super::capture::authored_workspace_identity(&self.workspace).ok() != Some(identity)
        {
            return Err("Workspace physical binding changed after capture".into());
        }
        self.validate_resource_authority()
    }
    /// The immutable validated settings this launch resolved.
    #[must_use]
    pub fn config(&self) -> &CurrentRuntimeConfig {
        &self.config
    }

    /// Prospective Session model after validating deliberate Session intent.
    /// The Root default and its authored provenance remain separate facts.
    #[must_use]
    pub fn session_model(&self) -> &crate::model::session::SessionModelConfig {
        self.input
            .model
            .as_ref()
            .unwrap_or_else(|| self.config.initial_model())
    }

    /// Native current-file analysis. This is prospective and has no authority
    /// over an already-published runtime generation.
    #[must_use]
    pub const fn resource_inspection(
        &self,
    ) -> &crate::runtime::capability_inspection::CapabilityInspection {
        &self.inspection
    }

    /// The effective source provenance of every Skill identity this launch
    /// admitted, including what each one shadowed (Issue #280).
    #[must_use]
    pub fn skill_provenance(&self) -> &[crate::skills::SkillProvenance] {
        &self.inspection.skills
    }

    /// The typed, canonically ordered Skill discovery facts of this launch.
    ///
    /// Unused malformed packages warn. Selecting an unavailable identity in
    /// an Agent profile fails at that profile's resolution or admission boundary.
    #[must_use]
    pub fn skill_diagnostics(&self) -> &[crate::skills::SkillDiagnostic] {
        &self.inspection.skill_diagnostics
    }

    /// Safe field origins, without configuration values.
    #[must_use]
    pub const fn provenance(&self) -> &BTreeMap<String, Origin> {
        &self.provenance
    }

    /// Stable identity of the canonical workspace path.
    #[must_use]
    pub fn identity(&self) -> &str {
        &self.identity
    }
}

impl AdmittedSessionConfig {
    pub(crate) fn with_model_selection(
        &self,
        selection: crate::model::session::SessionModelConfig,
        revision: u64,
    ) -> Self {
        let mut retained = self.clone();
        retained.prospective.input.model = Some(selection);
        retained.binding_revision = revision;
        retained
    }

    pub(crate) fn with_published_catalog(
        &self,
        published: &ProspectiveSessionConfig,
        binding_revision: u64,
    ) -> Self {
        Self {
            binding_revision,
            credentials: self.credentials.clone(),
            prospective: Box::new(
                self.prospective
                    .as_ref()
                    .clone()
                    .with_published_catalog(published),
            ),
        }
    }

    pub(crate) fn with_execution_policy(&self, desired: &IndependentPolicy) -> Self {
        let mut retained = self.clone();
        retained.prospective.compose_execution_policy(desired);
        retained
    }
    pub(crate) fn with_shared_capacity(&self, desired: &IndependentPolicy) -> Self {
        let mut retained = self.clone();
        retained.prospective.compose_shared_capacity(desired);
        retained
    }
}

impl std::ops::Deref for AdmittedSessionConfig {
    type Target = ProspectiveSessionConfig;
    fn deref(&self) -> &Self::Target {
        &self.prospective
    }
}

impl std::ops::Deref for ProspectiveSessionConfig {
    type Target = SessionLocations;
    fn deref(&self) -> &Self::Target {
        &self.locations
    }
}

impl std::fmt::Debug for ProspectiveSessionConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProspectiveSessionConfig")
            .field("configuration", &"<redacted>")
            .finish_non_exhaustive()
    }
}

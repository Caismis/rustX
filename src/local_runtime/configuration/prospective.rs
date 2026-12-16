//! Comparison, composition and admission of one immutable prospective
//! Session capture. Nothing here reads a source document again.
use super::units::{copy_unit_provenance, owns, unit_keys};
use super::{
    AdmittedSessionConfig, BTreeMap, CurrentRuntimeConfig, IndependentPolicy, Origin,
    ProspectiveSessionConfig, SessionLocations, application,
};
use crate::runtime::capability_inspection::{
    ResourceDiagnostic, ResourceDiagnosticSubject, ResourceFamily,
};

const AGENT_MODEL_UNAVAILABLE: &str = "selected Agent model is unavailable";

/// The authored Agent remains available for editing. Its explicit model must
/// exist before the Root can advertise the Agent for delegation.
pub(super) fn omit_agents_without_models(
    config: &mut CurrentRuntimeConfig,
    subagents: &crate::runtime::subagent::AgentCatalog,
    models: &crate::model::catalog::ModelCatalog,
) -> Vec<ResourceDiagnostic> {
    let mut diagnostics = Vec::new();
    config.agent.agents.retain(|name| {
        let Some(definition) = subagents.get(name) else {
            // A missing or malformed Agent definition is still a source error.
            return true;
        };
        let Some(selection) = definition.model() else {
            return true;
        };
        let Some(field) = missing_agent_model_field(models, selection) else {
            return true;
        };
        diagnostics.push(ResourceDiagnostic::resource(
            ResourceFamily::Agent,
            name,
            &crate::runtime::resources::RuntimeResourceLoadError::new(AGENT_MODEL_UNAVAILABLE)
                .at(definition.instructions_source(), field)
                .because(AGENT_MODEL_UNAVAILABLE),
        ));
        false
    });
    diagnostics
}

fn missing_agent_model_field(
    models: &crate::model::catalog::ModelCatalog,
    selection: &crate::model::session::SessionModelConfig,
) -> Option<&'static str> {
    if models.model(&selection.model).is_err() {
        Some("model.model")
    } else {
        // Resolve against this catalog: an explicit auxiliary naming a missing
        // model returns Err from auxiliary_selection (it looks the model up).
        // Do not require Ok-then-filter — that dead path never sees the miss.
        match crate::model::session::auxiliary_selection(models, selection) {
            Ok(_) => None,
            Err(_) => Some("model.auxiliary"),
        }
    }
}

fn agent_model_can_bind(
    models: &crate::model::catalog::ModelCatalog,
    model: &crate::model::session::SessionModelConfig,
) -> bool {
    use crate::model::invocation::{RequestParamsLayer, analyze_selection};
    let valid = |selection: crate::model::ModelSelection, layer| {
        models
            .model(&selection.model)
            .is_ok_and(|definition| analyze_selection(definition, &selection, layer).is_ok())
    };
    valid(model.selection(), RequestParamsLayer::SessionOverrides)
        && crate::model::session::auxiliary_selection(models, model)
            .is_ok_and(|selection| valid(selection, RequestParamsLayer::AuxiliaryOverrides))
}

impl ProspectiveSessionConfig {
    /// The physical/profile closure admitted by Root selection and Workflow
    /// Agent nodes (including nested nodes and invocation overrides). Unrelated
    /// catalog entries remain inert.
    pub(in crate::local_runtime) fn admitted_agent_dependencies(
        &self,
    ) -> std::collections::BTreeSet<crate::runtime::subagent::SubagentName> {
        let mut names: std::collections::BTreeSet<_> =
            self.config.agent.agents.iter().cloned().collect();
        for id in &self.config.agent.workflows {
            if let Some(entry) = self.workflows.entries().get(id) {
                // Missing profiles are a definitive admission failure. Keep
                // their source and diagnostics, but not a fatal Session demand.
                // Unprepared external tools alone must not remove dependencies.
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
        }
        names
    }

    fn normalized_capabilities(
        &self,
    ) -> (
        CurrentRuntimeConfig,
        std::collections::BTreeSet<crate::capabilities::ToolSourceId>,
    ) {
        let mut config = self.config.as_ref().clone();
        config.approval_mode = crate::runtime::ApprovalMode::default();
        config.model_timeout_policy = super::super::config::ModelTimeoutPolicyDocument::default();
        config.tool_deadline_policy = super::super::config::ToolDeadlinePolicyDocument::default();
        config.mcp_startup_policy = super::super::config::McpStartupPolicyDocument::default();
        config.subagents = super::super::config::SubagentsDocument::default();
        config.agent.model = None;
        config.agent.agents_md = super::super::config::AgentProjectInstructionsDocument::default();
        // Inert definitions are not resource demand.
        let demand = super::super::composition::admitted_source_demand(
            &config,
            &self.subagents,
            &self.workflows,
            self.managed_python.clone(),
        );
        config.plugin_packages.clear();
        config.hooks.clear();
        config.hook_grants.clear();
        config.phase_budget_seconds.clear();
        // Freeze bindings even when a child or a deferred namespace is the
        // only consumer. Each Workflow node can replace its Profile's grants.
        let mut selected = std::collections::BTreeSet::new();
        let mut include = |tools: &crate::capabilities::selection::ToolSelectionDocument| {
            selected.extend(
                tools
                    .sources
                    .keys()
                    .filter(|id| {
                        tools.demand(id) != crate::capabilities::selection::SourceDemand::None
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
        for id in &config.agent.workflows {
            if let Some(entry) = self.workflows.entries().get(id) {
                for node in entry.source.agent_nodes() {
                    if let Some(agent) = self.subagents.get(&node.profile) {
                        include(&node.selection.effective_tools(agent));
                    }
                }
            }
        }
        config.mcp_servers.retain(|id, _| {
            let id = crate::capabilities::ToolSourceId::Mcp(id.clone());
            demand.sources.contains(&id) || selected.contains(&id)
        });
        (config, demand.sources)
    }

    /// Compare independently prepared capability inputs, excluding context and
    /// provider units. Authored revisions and shadowed/unselected metadata are
    /// not effective resource identities.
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
        if a.agent.workflows.iter().any(|id| {
            let view = |source: &Self| {
                source.workflows.entries().get(id).map(|entry| {
                    (
                        entry.source.tool_identity(),
                        entry.source.run_snapshot().source_revision.clone(),
                    )
                })
            };
            view(self) != view(other)
        }) {
            return false;
        }
        // Runtime generations retain the complete frozen package catalog.
        // A new snapshot can incorporate an undemanded package without
        // preparing it, and gives later admissions the current source bytes.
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
                .skill_discovery
                .packages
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
        self.config.agent.agents_md == other.config.agent.agents_md
            && self.project_context_files == other.project_context_files
    }

    /// Invocation overrides may select any eligible discovered Skill, including
    /// one outside the statically selected dependency closure. Catalog changes
    /// still need immutable publication, but never physical preparation.
    pub(crate) fn same_skill_catalog(&self, other: &Self) -> bool {
        self.skill_discovery == other.skill_discovery
    }

    /// Whether every invocation an Attempt of this Session would freeze is
    /// effectively unchanged: the primary and explicit Summary selection,
    /// those of every admitted named Agent and of every direct Model node of
    /// an enabled Workflow. Compared as resolved invocations
    /// ([`ModelCatalog::same_invocation`]), so authored spelling and
    /// unselected catalog entries never force a preparation, while any
    /// provider binding, wire model, limit, Profile, reasoning or parameter
    /// change does. Catalog edits reach future selections separately, through
    /// catalog publication ([`Self::same_catalog`]).
    pub(crate) fn same_provider(&self, other: &Self) -> bool {
        self.same_session_model(other)
            && self.same_agent_models(other)
            && self.same_workflow_models(other)
    }

    /// Whether two complete closures enable the same direct Workflow Model
    /// nodes with effectively the same explicit invocations.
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
                        crate::model::invocation::RequestParamsLayer::SessionOverrides,
                    )
                })
            })
    }

    /// Whether the Session's own primary and explicit Summary selections
    /// resolve to effectively the same invocations here as in `other`.
    pub(crate) fn same_session_model(&self, other: &Self) -> bool {
        self.same_model(self.session_model(), other, other.session_model())
    }

    /// Whether two complete closures admit the same named Agents with
    /// effectively the same model invocations.
    fn same_agent_models(&self, other: &Self) -> bool {
        let agents = self.admitted_agent_dependencies();
        agents == other.admitted_agent_dependencies()
            && agents.iter().all(|name| {
                let model = |source: &Self| {
                    source
                        .subagents
                        .get(name)
                        .and_then(|definition| definition.profile().model.clone())
                };
                match (model(self), model(other)) {
                    (None, None) => true,
                    (Some(left), Some(right)) => self.same_named_model(&left, other, &right),
                    _ => false,
                }
            })
    }

    /// Whether publishing this capture's catalog leaves every named Agent
    /// and Workflow Model invocation of the `adopted` closure unchanged. Which Agents are admitted
    /// and how they are defined stays the adopted closure's until Capability
    /// adoption, so an Agent this source newly admits, drops or redefines is
    /// that unit's change, never one to an adopted invocation. An adopted Agent
    /// naming no model inherits the invoking Attempt's frozen model; one naming
    /// a selection resolves it against the catalog the Session publishes, so
    /// that selection must resolve to the same invocation here.
    ///
    /// The same holds for each explicit model a direct Model node of an
    /// enabled Workflow names, at any depth. Creation may allow references
    /// that no longer bind an invocation, or that lacked one before the edit.
    pub(crate) fn preserves_adopted_models(
        &self,
        adopted: &Self,
        allows_unbound: impl Fn(&crate::model::catalog::ModelRef) -> bool,
    ) -> bool {
        adopted.admitted_agent_dependencies().iter().all(|name| {
            adopted
                .subagents
                .get(name)
                .and_then(|definition| definition.model())
                .is_none_or(|model| {
                    allows_unbound(&model.model)
                        || crate::model::session::auxiliary_selection(&adopted.models, model)
                            .is_ok_and(|auxiliary| allows_unbound(&auxiliary.model))
                        || adopted.same_named_model(model, self, model)
                })
        }) && adopted
            .workflow_model_selections()
            .values()
            .all(|selection| {
                allows_unbound(&selection.model)
                    || adopted.models.same_invocation(
                        selection,
                        &self.models,
                        selection,
                        crate::model::invocation::RequestParamsLayer::SessionOverrides,
                    )
            })
    }

    /// The explicit selection of every direct Model node in the Workflows
    /// this capture enables, by Workflow and authored path.
    fn workflow_model_selections(
        &self,
    ) -> std::collections::BTreeMap<
        (crate::runtime::workflow::WorkflowId, String),
        crate::model::ModelSelection,
    > {
        self.config
            .agent
            .workflows
            .iter()
            .filter_map(|id| Some((id, self.workflows.entries().get(id)?)))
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

    /// The exact primary and Summary invocations that `FrozenModelSpec` binds.
    fn same_named_model(
        &self,
        left: &crate::model::session::SessionModelConfig,
        other: &Self,
        right: &crate::model::session::SessionModelConfig,
    ) -> bool {
        use crate::model::invocation::RequestParamsLayer;
        self.models.same_invocation(
            &left.selection(),
            &other.models,
            &right.selection(),
            RequestParamsLayer::SessionOverrides,
        ) && match (
            crate::model::session::auxiliary_selection(&self.models, left),
            crate::model::session::auxiliary_selection(&other.models, right),
        ) {
            (Ok(left), Ok(right)) => self.models.same_invocation(
                &left,
                &other.models,
                &right,
                RequestParamsLayer::AuxiliaryOverrides,
            ),
            _ => false,
        }
    }

    /// Why this capture's catalog does not admit the Session's own selection,
    /// when it does not. Such a capture is still a valid source generation:
    /// the selection is the Session's to correct against this catalog, so it
    /// is published and the selection reported unavailable, never re-chosen.
    pub(crate) fn selection_unavailable(&self) -> Option<String> {
        crate::model::session::analyze_session_model_config(&self.models, self.session_model())
            .err()
            .map(|error| error.to_string())
    }

    /// Whether this capture publishes the same Model Catalog as `other`: the
    /// Provider unit — the selectable Models with their Profiles, the
    /// providers they bind, and the `agent.model` default the catalog is
    /// validated with — regardless of what any Session selection resolves
    /// to. A difference while every Session invocation is unchanged (or the
    /// Session's selection is no longer admitted) is a catalog-only
    /// publication: future selection changes, the current invocation does not.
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

    /// This binding with `published`'s Model Catalog (the whole Provider unit
    /// and its component revision) and every other input, including the
    /// Session's own selection and the adopted-source baseline
    /// (`source_revisions`), retained.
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

    /// Recompute Root eligibility using only the last published grants and
    /// definitions. A returned model can make a formerly omitted grant usable.
    pub(super) fn with_creation_catalog(self, published: &Self) -> Self {
        let mut candidate = self.with_published_catalog(published);
        let config = std::sync::Arc::make_mut(&mut candidate.config);
        config.agent.agents = candidate
            .root_agent_grants
            .iter()
            .filter(|name| {
                config.agent.agents.contains(name)
                    || candidate
                        .subagents
                        .get(name)
                        .and_then(|definition| definition.model())
                        .is_some_and(|model| agent_model_can_bind(&candidate.models, model))
            })
            .cloned()
            .collect();
        let omitted = omit_agents_without_models(config, &candidate.subagents, &candidate.models);
        if let Some(main) = &mut candidate.inspection.main {
            main.set_root_agents(config.agent.agents.iter().cloned());
        }
        let diagnostics = &mut candidate.inspection.resource_diagnostics;
        diagnostics.retain(|diagnostic| {
            diagnostic.reason != AGENT_MODEL_UNAVAILABLE
                || !matches!(
                    &diagnostic.subject,
                    ResourceDiagnosticSubject::Resource { family: ResourceFamily::Agent, name }
                        if config.agent.agents.iter().any(|agent| agent.as_str() == name)
                )
        });
        diagnostics.extend(omitted);
        diagnostics.sort();
        diagnostics.dedup();
        diagnostics.truncate(256);
        candidate
    }

    pub(crate) fn retaining_context_from(mut self, adopted: &Self) -> Self {
        let config = std::sync::Arc::make_mut(&mut self.config);
        config
            .agent
            .agents_md
            .clone_from(&adopted.config.agent.agents_md);
        self.project_context_files
            .clone_from(&adopted.project_context_files);
        let context = self.effective.agent.get_or_insert_with(Default::default);
        context.agents_md = adopted
            .effective
            .agent
            .as_ref()
            .and_then(|agent| agent.agents_md.clone());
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
                // The Client fenced these immutable definition bytes. The
                // Server's path can name an entirely different resource.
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

    /// An explicit Doctor plan is authorized for the directory it inspected.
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
    /// Change only Session intent, retaining the exact published resources,
    /// catalog and credential capture. No source or physical resource is reopened.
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

    /// This binding at `binding_revision` with `published`'s catalog and its
    /// own selection, context and capabilities retained.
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

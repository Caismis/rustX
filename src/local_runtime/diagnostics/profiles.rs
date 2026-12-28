use crate::local_runtime::config::CurrentRuntimeConfig;
use crate::local_runtime::configuration::{
    ProspectiveSessionConfig, UserConfigManager,
    capture::{MetadataAdmission, plugin_skill_packages},
    settings::SourceTarget,
};
use crate::local_runtime::plugin_resources::{PluginBindingSet, PluginCatalogs};
use crate::local_runtime::{
    agent_resources, composition, managed_python_resources, mcp_resources, workflow_resources,
};
use crate::runtime::agent_profile::{AgentProfileAuthority, AgentScope, resolve_agent_profile};
use crate::runtime::capability_inspection::{AgentIdentity, AgentInspection, CapabilityInspection};
use crate::runtime::resources::ManagedPythonCatalog;
use crate::runtime::subagent::{AgentCatalog, SubagentName};
use crate::runtime::workflow::WorkflowCatalog;
use crate::skills::SkillSnapshot;
use crate::tools::mcp::McpServerBindings;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(in crate::local_runtime) struct ProfileMetadata {
    captured: Option<CapabilityInspection>,
    config: Arc<CurrentRuntimeConfig>,
    agents: AgentCatalog,
    workflows: Arc<WorkflowCatalog>,
    plugins: McpServerBindings,
    python: ManagedPythonCatalog,
    pub(in crate::local_runtime) inputs: MetadataAdmission,
    pub(in crate::local_runtime) skills: SkillSnapshot,
}

impl ProfileMetadata {
    pub(in crate::local_runtime) fn from_capture(capture: ProspectiveSessionConfig) -> Self {
        let inputs = MetadataAdmission::compose(
            &capture.config,
            &capture.subagents,
            &capture.workflows,
            &capture.managed_python,
            &capture.plugin_mcp_servers,
        );
        Self {
            captured: Some(capture.inspection),
            inputs,
            skills: SkillSnapshot::from_discovery(capture.skill_discovery),
            agents: capture.subagents,
            workflows: capture.workflows,
            config: capture.config,
            plugins: capture.plugin_mcp_servers,
            python: capture.managed_python,
        }
    }

    pub(in crate::local_runtime) fn agents(&self) -> &AgentCatalog {
        &self.agents
    }

    pub(in crate::local_runtime) fn inspect_child(
        &self,
        name: &SubagentName,
    ) -> Option<AgentInspection> {
        let definition = self.agents.get(name)?;
        let resolved = resolve_agent_profile(
            definition.profile(),
            &AgentProfileAuthority {
                tools: &self.inputs.catalog,
                availability: &self.inputs.availability,
                skills: &self.skills,
                workflows: &self.workflows.enabled_exposures(),
                scope: AgentScope::OneShotChild,
            },
        );
        let mut projection = AgentInspection::from_resolved(&resolved, &self.skills);
        projection.identity = AgentIdentity::Named(name.clone());
        projection.source =
            (!name.is_builtin()).then(|| definition.instructions_source().to_path_buf());
        projection.bind_policies(Some(&self.config), &self.plugins, &self.python);
        Some(projection)
    }

    pub(in crate::local_runtime) fn into_inspection(mut self) -> CapabilityInspection {
        if let Some(captured) = self.captured.take() {
            return captured;
        }
        let activation = crate::capabilities::AgentActivation {
            profile: self.config.agent.clone(),
            running_jobs: false,
            running_delegates: false,
            admitted_agents: self.agents.names().into_iter().cloned().collect(),
            admitted_workflows: self.workflows.enabled_exposures(),
            delegated_skills: composition::delegated_skill_selections(
                &self.config,
                &self.agents,
                &self.workflows,
            ),
        };
        let main = crate::capabilities::inspect_profile(
            &self.inputs.definitions.iter().collect::<Vec<_>>(),
            &activation,
            &self.skills,
            &self.inputs.availability,
        )
        .ok();
        let mut inspection = CapabilityInspection::collect(
            main.as_ref(),
            std::iter::empty(),
            &self.workflows,
            &self.inputs.availability,
            &self.skills,
        );
        inspection.bind_policies(&self.config, &self.plugins, &self.python);
        for definition in self.agents.definitions() {
            let name = definition.name();
            if let Some(agent) = self.inspect_child(name) {
                inspection.agents.insert(name.clone(), agent);
            }
        }
        inspection
    }
}

impl UserConfigManager {
    pub(in crate::local_runtime) fn inspect_authoring_profiles(
        &self,
        target: &SourceTarget,
        config: CurrentRuntimeConfig,
        catalogs: &PluginCatalogs,
        bindings: &PluginBindingSet,
        inventory: &mut CapabilityInspection,
    ) {
        if let Some(metadata) = self.authoring_profiles(target, config, catalogs, bindings) {
            let profiles = metadata.into_inspection();
            inventory.main = profiles.main;
            inventory.agents = profiles.agents;
            inventory.sources = profiles.sources;
            inventory.workflows = profiles.workflows;
        }
    }

    pub(in crate::local_runtime) fn user_profile_metadata(&self) -> Option<ProfileMetadata> {
        let target = SourceTarget::User;
        let layer = self.capture_authored_settings(&target, None).ok()?.0?;
        let mut config = layer.resolve().ok()?;
        let catalogs = self.inspect_plugin_catalogs(None, None);
        let bindings =
            PluginBindingSet::resolve(&catalogs, &config.plugin_packages, &BTreeMap::new(), None);
        bindings.mount_hooks(&catalogs, &mut config.hooks).ok()?;
        self.authoring_profiles(&target, config, &catalogs, &bindings)
    }

    fn authoring_profiles(
        &self,
        target: &SourceTarget,
        mut config: CurrentRuntimeConfig,
        catalogs: &PluginCatalogs,
        bindings: &PluginBindingSet,
    ) -> Option<ProfileMetadata> {
        let root = self.resource_root(&SourceTarget::User);
        let workspace = target.workspace();

        let mut workflows = workflow_resources::load(workspace, &root).ok()?;
        bindings
            .mount_workflows(catalogs, &mut config, &mut workflows)
            .ok()?;
        let python =
            managed_python_resources::discover_controlled(workspace, &root, &self.resource_io)
                .ok()?;
        let mcp = mcp_resources::load(&root, workspace);
        let (plugins, _) = composition::capture_plugin_mcp_bindings(bindings, |id| {
            config.mcp_servers.contains_key(id) || mcp.definitions.contains_key(id)
        });
        for (id, entry) in mcp.definitions {
            if let Ok(document) = entry {
                let mut server = document.resolve();
                server.client_owned = matches!(
                    mcp.origins.get(&id),
                    Some(crate::local_runtime::configuration::Origin::Workspace { .. })
                );
                config.mcp_servers.insert(id, server);
            }
        }
        let mut discovery = self.discover_skills(workspace)?;
        discovery.admit_plugin_packages(plugin_skill_packages(catalogs, bindings));
        let skills = SkillSnapshot::from_discovery(discovery);
        agent_resources::selection::resolve_root_sources(&mut config, &plugins, &python).ok()?;
        let context = agent_resources::selection::ResourceContext {
            config: &config,
            skills: &skills,
            plugin_servers: &plugins,
        };
        let (mut agents, _) =
            agent_resources::load_scoped(workspace, &root.join("agents"), None, Some(&context))
                .ok()?;
        bindings
            .mount_agents(catalogs, &context, &mut agents, &mut Vec::new())
            .ok()?;
        config.agent.agents = agents.names().into_iter().cloned().collect();
        let inputs = MetadataAdmission::compose(&config, &agents, &workflows, &python, &plugins);
        workflows.admit_metadata(
            &inputs.catalog,
            &inputs.availability,
            &skills,
            &agents,
            &inputs.native_leaves,
        );
        Some(ProfileMetadata {
            captured: None,
            config: Arc::new(config),
            agents,
            workflows: Arc::new(workflows),
            python,
            plugins,
            inputs,
            skills,
        })
    }
}

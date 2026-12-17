//! Mount package-owned resources from the same immutable cut as Skills and MCP.
use super::{
    agent_resources::{self, selection::ResourceContext},
    config::CurrentRuntimeConfig,
    plugin_resources::{EffectivePlugin, PluginBindingSet, PluginCatalogs},
    workflow_resources,
};
use crate::{
    plugins::{PluginResource, PluginResourceKind, PluginSourceScope},
    runtime::{
        capability_inspection::{ResourceDefinition, ResourceFamily},
        hooks::HookFileDocument,
        resources::{ResourceLocation, SourceScope},
        subagent::{AgentCatalog, NamedAgentDefinition, SubagentName},
        workflow::{WorkflowCatalog, WorkflowId},
    },
};

struct Mounted<'a> {
    package: &'a EffectivePlugin,
    resource: &'a PluginResource,
    location: ResourceLocation,
}

impl PluginBindingSet {
    fn mounted<'a>(
        &'a self,
        catalogs: &'a PluginCatalogs,
        kind: PluginResourceKind,
    ) -> impl Iterator<Item = Mounted<'a>> {
        self.enabled().flat_map(move |package| {
            let source = &package.provenance.reference.source;
            let root = package
                .retained
                .as_ref()
                .map(|r| r.root.clone())
                .or_else(|| {
                    catalogs
                        .get(source.scope)
                        .map(|catalog| catalog.collection.join(source.binding.as_str()))
                });
            package
                .descriptor
                .resources
                .iter()
                .filter_map(move |resource| {
                    let key = match kind {
                        PluginResourceKind::Agent => "agent",
                        PluginResourceKind::Workflow => "workflow",
                        PluginResourceKind::Hook => "hook",
                    };
                    if resource.kind != kind
                        || package
                            .disabled_resources
                            .contains(&format!("{key}:{}", resource.name))
                    {
                        return None;
                    }
                    let scope = match source.scope {
                        PluginSourceScope::Workspace => SourceScope::Workspace,
                        PluginSourceScope::User => SourceScope::User,
                    };
                    Some(Mounted {
                        package,
                        resource,
                        location: ResourceLocation {
                            scope,
                            path: root.as_ref()?.join(&resource.relative),
                            shadowed: None,
                        },
                    })
                })
        })
    }

    pub(super) fn mount_hooks(
        &self,
        catalogs: &PluginCatalogs,
        hooks: &mut Vec<crate::runtime::hooks::HookRule>,
    ) -> Result<(), String> {
        for Mounted {
            package,
            resource,
            location,
        } in self.mounted(catalogs, PluginResourceKind::Hook)
        {
            // An explicit Session pin has no independent review and grant authority.
            let owner = self.bindings[&package.provenance.binding].candidate.scope();
            if owner == super::plugin_resources::PluginBindingScope::Session {
                continue;
            }
            if hooks.iter().any(|rule| rule.id == resource.identity) {
                return Err(format!("Plugin hook conflicts with {}", resource.identity));
            }
            let bytes = resource.contents.as_bytes();
            let doc: HookFileDocument = crate::toml_authoring::parse(bytes)?;
            let mut rule = doc.into_rule(resource.identity.clone())?;
            // A workspace cannot promote a locally installed, unbound command to a trusted User hook.
            rule.workspace = location.scope == SourceScope::Workspace
                || owner != super::plugin_resources::PluginBindingScope::User;
            rule.plugin = Some(package.provenance.binding.clone());
            rule.document = Some(location.path);
            rule.document_revision = Some(super::settings::revision(Some(bytes)));
            hooks.push(rule);
        }
        Ok(())
    }

    pub(super) fn mount_workflows(
        &self,
        catalogs: &PluginCatalogs,
        config: &mut CurrentRuntimeConfig,
        workflows: &mut WorkflowCatalog,
    ) -> Result<(), String> {
        for Mounted {
            package,
            resource,
            location,
        } in self.mounted(catalogs, PluginResourceKind::Workflow)
        {
            if !package.root.enabled {
                continue;
            }
            let id = WorkflowId::parse(&resource.identity).map_err(|e| e.to_string())?;
            if workflows.locations.contains_key(&id) {
                return Err(format!("Plugin workflow conflicts with {id}"));
            }
            let bytes = resource.contents.as_bytes();
            let mut doc = workflow_resources::parse_source(&id, &location.path, bytes)
                .map_err(|e| e.to_string())?;
            if package.root.code_mode {
                doc.exposure = Some(crate::capabilities::selection::ToolExposure::CodeMode);
            }
            let program = workflow_resources::compile_document(
                &id,
                &location.path,
                super::settings::revision(Some(bytes)),
                doc,
                workflows.deployment_policy(),
            )
            .map_err(|e| e.to_string())?;
            workflows.insert_plugin(program, location, package.provenance.clone());
            config.agent.workflows.push(id);
        }
        Ok(())
    }

    pub(super) fn mount_agents(
        &self,
        catalogs: &PluginCatalogs,
        context: &ResourceContext<'_>,
        agents: &mut AgentCatalog,
        definitions: &mut Vec<ResourceDefinition>,
    ) -> Result<Vec<SubagentName>, String> {
        let mut names = Vec::new();
        for Mounted {
            package,
            resource,
            location,
        } in self.mounted(catalogs, PluginResourceKind::Agent)
        {
            let name = SubagentName::parse(&resource.identity).map_err(|e| e.to_string())?;
            if agents.get(&name).is_some() || agents.invalid().contains_key(&name) {
                return Err(format!("Plugin agent conflicts with {name}"));
            }
            let definition = agent_resources::parse(&resource.contents)
                .and_then(|doc| context.resolve(&doc, location.scope == SourceScope::Workspace))
                .and_then(|profile| {
                    NamedAgentDefinition::new(name.clone(), profile, location.path.clone())
                        .map_err(|e| e.to_string())
                });
            let valid = definition.is_ok();
            match definition {
                Ok(definition) => agents.insert_plugin(definition),
                Err(reason) => agents.reject_plugin(
                    name.clone(),
                    crate::runtime::resources::RuntimeResourceLoadError::new(reason)
                        .at(&location.path, format!("agents.{name}")),
                ),
            }
            definitions.push(ResourceDefinition {
                plugin: Some(package.provenance.clone()),
                family: ResourceFamily::Agent,
                name: name.to_string(),
                location,
                valid,
            });
            if package.root.enabled && valid && !context.config.agent.agents.contains(&name) {
                names.push(name);
            }
        }
        Ok(names)
    }
}

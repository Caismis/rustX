use super::super::config::{AgentProfileDocument, CurrentRuntimeConfig};
use crate::capabilities::ToolSourceId;
use crate::capabilities::selection::{SourceExposure, ToolOwner, ToolSelectionDocument};
use crate::runtime::agent_profile::{AgentProfile, AgentSkillSelection};
use crate::skills::{SkillSnapshot, SkillSource};
use crate::tools::mcp::McpServerBindings;
use rustx_types::hooks::HookPhase;
use rustx_types::plugins::PluginSourceScope;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum RoleCapability {
    Read,
    Edit,
    Terminal,
    Background,
    Extensions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct NamedAgentProfileDocument {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "String")]
    pub name: Option<String>,
    pub description: String,
    pub instructions: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "Vec<RoleCapability>")]
    pub capabilities: Option<Vec<RoleCapability>>,
}

pub(super) fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)?
        .map(Some)
        .ok_or_else(|| serde::de::Error::custom("omit optional role fields instead of using null"))
}

impl NamedAgentProfileDocument {
    pub(crate) fn lower(&self) -> Result<AgentProfile, String> {
        self.lower_for(&super::super::config::builtin_root_profile())
    }

    fn lower_for(&self, root: &AgentProfileDocument) -> Result<AgentProfile, String> {
        use crate::runtime::subagent::catalog::{
            MAX_SUBAGENT_DESCRIPTION_BYTES, MAX_SUBAGENT_INSTRUCTIONS_BYTES,
        };
        use RoleCapability::{Background, Edit, Extensions, Read, Terminal};
        if self.description.trim().is_empty() || self.instructions.trim().is_empty() {
            return Err("A role requires a description and Markdown instructions".into());
        }
        if self.description.len() > MAX_SUBAGENT_DESCRIPTION_BYTES
            || self.instructions.len() > MAX_SUBAGENT_INSTRUCTIONS_BYTES
        {
            return Err("Agent description or instructions exceeds its native bound".into());
        }
        if self.name.as_ref().is_some_and(|name| {
            name.trim().is_empty() || name.len() > 128 || name.contains(char::is_control)
        }) {
            return Err("Use a nonblank display name of at most 128 bytes".into());
        }
        if let Some(list) = &self.capabilities {
            if list.iter().collect::<BTreeSet<_>>().len() != list.len() {
                return Err("Duplicate role capability".into());
            }
            if list.contains(&Background) && !list.contains(&Terminal) {
                return Err("background requires terminal".into());
            }
        }
        let requested = |capability| {
            self.capabilities
                .as_ref()
                .is_none_or(|list| list.contains(&capability))
        };
        let mut tools = ToolSelectionDocument {
            mode: root.tools.mode,
            ..Default::default()
        };
        let native = &root.tools.native;
        let mut inherit = |name: &str| {
            if let Some(&exposure) = native.get(name) {
                tools.native.insert(name.into(), exposure);
            }
        };
        if requested(Read) || requested(Edit) {
            inherit("read");
        }
        if requested(Edit) {
            inherit("write");
            inherit("edit");
        }
        if self.capabilities.is_none() {
            inherit("present");
        }
        if requested(Terminal) {
            inherit("bash");
        }
        if requested(Extensions) {
            inherit("todo");
            tools.sources.clone_from(&root.tools.sources);
        }
        // Root omits standalone search from its menu. Explicit reading roles
        // use the native search primitives under the same read ceiling.
        if self.capabilities.is_some() && tools.native_route("read", ToolOwner::Builtin).reachable()
        {
            for name in ["grep", "find", "ls"] {
                tools.native.insert(
                    name.into(),
                    native.get(name).copied().unwrap_or(native["read"]),
                );
            }
        }
        if requested(Background) && tools.native_route("bash", ToolOwner::Builtin).reachable() {
            tools.native.insert(
                "background".into(),
                native
                    .get("background")
                    .copied()
                    .unwrap_or(SourceExposure::Direct),
            );
        }
        Ok(AgentProfile {
            description: self.description.clone(),
            instructions: self.instructions.clone(),
            model: None,
            extensions: crate::extensions::NativeAgentExtensions::resolve(&tools, &root.extensions),
            tools,
            skills: AgentSkillSelection::default(),
            workflows: BTreeSet::new(),
            hooks: BTreeMap::new(),
            inherit_project_instructions: true,
            permissions: None,
        })
    }
}

pub(crate) struct ResourceContext<'a> {
    pub config: &'a CurrentRuntimeConfig,
    pub skills: &'a SkillSnapshot,
    pub plugin_servers: &'a McpServerBindings,
}

impl ResourceContext<'_> {
    pub(in crate::local_runtime) fn resolve(
        &self,
        doc: &NamedAgentProfileDocument,
        workspace: bool,
    ) -> Result<AgentProfile, String> {
        let mut profile = doc.lower_for(&self.config.agent)?;
        if doc
            .capabilities
            .as_ref()
            .is_some_and(|list| !list.contains(&RoleCapability::Extensions))
        {
            return Ok(profile);
        }
        if !workspace {
            profile.tools.sources.retain(|id, _| match id {
                ToolSourceId::Mcp(id) => {
                    !self
                        .config
                        .mcp_servers
                        .get(id)
                        .is_some_and(|binding| binding.client_owned)
                        && !self
                            .plugin_servers
                            .get(id)
                            .and_then(|binding| binding.plugin.as_ref())
                            .is_some_and(|plugin| {
                                plugin.provenance.reference.source.scope
                                    == PluginSourceScope::Workspace
                            })
                }
                ToolSourceId::ManagedPython(_) => true,
            });
        }
        let root_skills = self
            .config
            .agent
            .admitted_skills
            .as_ref()
            .unwrap_or(&AgentSkillSelection::All);
        profile.skills = AgentSkillSelection::Exact(
            self.skills
                .packages()
                .iter()
                .filter(|package| root_skills.selects_package(package))
                .filter(|package| {
                    workspace
                        || (package.source() != SkillSource::Workspace
                            && !package.plugin().is_some_and(|plugin| {
                                plugin.reference.source.scope == PluginSourceScope::Workspace
                            }))
                })
                .map(|package| package.name().to_owned())
                .collect(),
        );
        profile.hooks = self
            .config
            .hooks
            .iter()
            .filter(|rule| {
                rule.enabled
                    && (workspace || !rule.workspace)
                    && matches!(
                        rule.phase,
                        HookPhase::PreToolUse | HookPhase::PostToolUse | HookPhase::Stop
                    )
            })
            .map(|rule| {
                (
                    crate::runtime::hooks::lifecycle::scoped_id(rule),
                    crate::runtime::hooks::lifecycle::fingerprint(rule),
                )
            })
            .collect();
        Ok(profile)
    }
}

pub(in crate::local_runtime) fn resolve_root_sources(
    config: &mut CurrentRuntimeConfig,
    plugin_mcp_servers: &McpServerBindings,
    managed_python: &crate::runtime::resources::ManagedPythonCatalog,
) -> Result<(), String> {
    let bindings = config.mcp_bindings().map_err(|error| error.to_string())?;
    config.agent.tools.sources = super::super::mcp_resources::root_sources(&bindings);
    config
        .agent
        .tools
        .sources
        .extend(super::super::mcp_resources::root_sources(
            plugin_mcp_servers,
        ));
    for (id, package) in managed_python.packages() {
        if package.is_ok() {
            let mut policy = crate::capabilities::selection::SourcePolicyDocument::direct(
                crate::capabilities::selection::SourceToolSelection::All,
            );
            policy.restrict_to_code();
            config.agent.tools.sources.insert(id.clone(), policy);
        }
    }
    Ok(())
}

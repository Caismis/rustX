use super::super::config::{AgentExceptions, CurrentRuntimeConfig, NamedAgentProfileDocument};
use crate::capabilities::ToolSourceId;
use crate::capabilities::selection::{SourceExposure, SourcePolicyDocument, SourceToolSelection};
use crate::runtime::agent_profile::{AgentProfile, AgentSkillSelection};
use crate::skills::{SkillSnapshot, SkillSource};
use crate::tools::mcp::McpServerBindings;
use rustx_types::plugins::PluginSourceScope;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct ResourceContext<'a> {
    pub config: &'a CurrentRuntimeConfig,
    pub skills: &'a SkillSnapshot,
    pub plugin_servers: &'a McpServerBindings,
}

pub(crate) fn child_hooks(
    config: &CurrentRuntimeConfig,
) -> impl Iterator<Item = &crate::runtime::hooks::HookRule> {
    use rustx_types::hooks::HookPhase;
    config.hooks.iter().filter(|rule| {
        (rule.plugin.is_none() || rule.enabled)
            && matches!(
                rule.phase,
                HookPhase::PreToolUse | HookPhase::PostToolUse | HookPhase::Stop
            )
    })
}

pub(crate) fn root_hook(
    config: &CurrentRuntimeConfig,
    rule: &crate::runtime::hooks::HookRule,
) -> bool {
    rule.enabled
        && !config
            .child_only_hooks
            .contains(&crate::runtime::hooks::lifecycle::scoped_id(rule))
        && rule
            .plugin
            .as_ref()
            .and_then(|key| config.root_plugins.get(key.as_str()))
            .is_none_or(|policy| policy.enabled)
}

/// Apply Root choices after children have resolved against the unfiltered inventory.
pub(crate) fn apply_root_policy(
    config: &mut CurrentRuntimeConfig,
    skills: &SkillSnapshot,
    servers: &McpServerBindings,
    agents: &crate::runtime::subagent::AgentCatalog,
) {
    use crate::runtime::hooks::lifecycle::{fingerprint, scoped_id};
    for rule in &mut config.hooks {
        if rule
            .plugin
            .as_ref()
            .and_then(|key| config.root_plugins.get(key.as_str()))
            .is_some_and(|policy| !policy.enabled)
        {
            config.child_only_hooks.insert(scoped_id(rule));
        } else if !rule.enabled && rule.plugin.is_none() {
            let id = scoped_id(rule);
            let mut active = rule.clone();
            active.enabled = true;
            let version = fingerprint(&active);
            if agents
                .definitions()
                .any(|agent| agent.profile().hooks.get(&id) == Some(&version))
            {
                config.child_only_hooks.insert(id);
                *rule = active;
            }
        }
    }
    for (server, binding) in servers {
        let Some(policy) = binding
            .plugin
            .as_ref()
            .and_then(|p| config.root_plugins.get(p.provenance.binding.as_str()))
        else {
            continue;
        };
        let id = ToolSourceId::Mcp(server.clone());
        if !policy.enabled {
            config.agent.tools.sources.remove(&id);
        } else if policy.code_mode
            && let Some(source) = config.agent.tools.sources.get_mut(&id)
        {
            source.restrict_to_code();
        }
    }
    if config.root_plugins.values().any(|policy| !policy.enabled) {
        let selection = config
            .agent
            .skills
            .as_ref()
            .unwrap_or(&AgentSkillSelection::All);
        let names = skills
            .packages()
            .iter()
            .filter(|p| {
                selection.selects_package(p)
                    && p.plugin()
                        .and_then(|origin| config.root_plugins.get(origin.binding.as_str()))
                        .is_none_or(|policy| policy.enabled)
            })
            .map(|p| p.name().to_owned())
            .collect();
        config.agent.skills = Some(AgentSkillSelection::Exact(names));
    }
}

fn standalone(id: &ToolSourceId) -> bool {
    matches!(id, ToolSourceId::Mcp(server) if !server.as_str().starts_with("plugin:"))
}

fn select_tools(
    policy: &mut SourcePolicyDocument,
    choices: &BTreeMap<String, SourceExposure>,
) -> Result<(), String> {
    let mut names = match &policy.selection {
        SourceToolSelection::All => None,
        SourceToolSelection::Exact(names) => Some(names.as_slice().to_vec()),
    };
    for (name, enabled) in choices {
        if *enabled != SourceExposure::Disabled {
            if let Some(names) = &mut names
                && !names.contains(name)
            {
                names.push(name.clone());
            }
            policy.tool_exposure.insert(name.clone(), *enabled);
        } else if let Some(names) = &mut names {
            names.retain(|other| other != name);
            policy.tool_exposure.remove(name);
        } else {
            policy
                .tool_exposure
                .insert(name.clone(), SourceExposure::Disabled);
        }
    }
    if let Some(names) = names {
        if names.is_empty() {
            if policy.allows_resources() {
                for name in choices
                    .keys()
                    .filter(|name| policy.selection.contains(name))
                {
                    policy
                        .tool_exposure
                        .insert(name.clone(), SourceExposure::Disabled);
                }
            } else {
                policy.exposure = SourceExposure::Disabled;
            }
        } else {
            policy.selection = SourceToolSelection::exact(names)?;
        }
    }
    Ok(())
}

fn inherit_servers(
    profile: &mut AgentProfile,
    config: &CurrentRuntimeConfig,
    rules: &AgentExceptions,
) -> Result<(), String> {
    let sources = &mut profile.tools.sources;
    sources.retain(|id, _| !standalone(id));
    for (id, policy) in &config.agent.tools.sources {
        if standalone(id) {
            sources.insert(id.clone(), policy.clone());
        }
    }
    for (name, on) in &rules.mcp {
        let id = ToolSourceId::try_from(name.clone())?;
        if *on == SourceExposure::Disabled {
            sources.remove(&id);
            continue;
        }
        let policy = sources
            .entry(id)
            .or_insert(SourcePolicyDocument::DIRECT_ALL);
        policy.exposure = *on;
        policy.resume_code_mode = false;
    }
    for (name, tools) in &rules.mcp_tools {
        if rules.mcp.get(name) == Some(&SourceExposure::Disabled) {
            continue;
        }
        let id = ToolSourceId::try_from(name.clone())?;
        if !sources
            .get(&id)
            .is_some_and(SourcePolicyDocument::is_enabled)
        {
            let names = tools
                .iter()
                .filter(|(_, on)| **on != SourceExposure::Disabled)
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>();
            if names.is_empty() {
                continue;
            }
            sources.insert(
                id.clone(),
                SourcePolicyDocument::direct(SourceToolSelection::exact(names)?),
            );
        }
        if let Some(policy) = sources.get_mut(&id) {
            select_tools(policy, tools)?;
        }
    }
    Ok(())
}

impl ResourceContext<'_> {
    pub(in crate::local_runtime) fn resolve(
        &self,
        doc: &NamedAgentProfileDocument,
        workspace: bool,
    ) -> Result<AgentProfile, String> {
        let mut profile = doc.lower()?;
        let inherited = doc.inherit.unwrap_or_default();
        let empty = AgentExceptions::default();
        let rules = doc.exceptions.as_ref().unwrap_or(&empty);
        let root = &self.config.agent;
        profile.tools.mode = doc.tools.mode.unwrap_or(root.tools.mode);
        if inherited.native {
            profile.tools.native = root.tools.native.clone();
            for unsupported in ["goal", "scheduler"] {
                profile.tools.native.remove(unsupported);
            }
            profile.tools.native.extend(rules.native.clone());
        }
        let context = crate::extensions::AgentContextDocument {
            time: doc
                .extensions
                .time
                .as_ref()
                .unwrap_or(&root.extensions.time)
                .clone(),
        };
        profile.extensions =
            crate::extensions::NativeAgentExtensions::resolve(&profile.tools, &context);
        if inherited.mcp {
            inherit_servers(&mut profile, self.config, rules)?;
        }
        if !workspace {
            profile.tools.sources.retain(|id, _| match id {
                ToolSourceId::Mcp(id) => !self
                    .config
                    .mcp_servers
                    .get(id)
                    .is_some_and(|binding| binding.client_owned),
                ToolSourceId::ManagedPython(_) => true,
            });
        }
        profile.hooks = child_hooks(self.config)
            .filter(|rule| workspace || !rule.workspace)
            .map(|rule| (crate::runtime::hooks::lifecycle::scoped_id(rule), rule))
            .filter(|(key, rule)| {
                if let Some(binding) = &rule.plugin {
                    return if inherited.plugins {
                        rules.plugins.get(binding.as_str()).map_or_else(
                            || root_hook(self.config, rule),
                            |mode| *mode != SourceExposure::Disabled,
                        )
                    } else {
                        doc.plugins.iter().any(|p| p == binding.as_str()) || doc.hooks.contains(key)
                    };
                }
                if inherited.hooks {
                    rules
                        .hooks
                        .get(key)
                        .copied()
                        .unwrap_or_else(|| root_hook(self.config, rule))
                } else {
                    doc.hooks.contains(key)
                }
            })
            .map(|(key, rule)| {
                let mut active = rule.clone();
                active.enabled = true;
                (key, crate::runtime::hooks::lifecycle::fingerprint(&active))
            })
            .collect();
        self.apply_packages(&mut profile, doc, workspace, rules);
        Ok(profile)
    }

    fn plugin_script_only(
        &self,
        doc: &NamedAgentProfileDocument,
        rules: &AgentExceptions,
        key: &str,
    ) -> bool {
        if doc.inherit.unwrap_or_default().plugins {
            rules.plugins.get(key).map_or_else(
                || {
                    self.config
                        .root_plugins
                        .get(key)
                        .is_some_and(|policy| policy.code_mode)
                },
                |mode| *mode == SourceExposure::CodeMode,
            )
        } else {
            doc.code_mode_plugins.iter().any(|id| id == key)
        }
    }

    fn apply_packages(
        &self,
        profile: &mut AgentProfile,
        doc: &NamedAgentProfileDocument,
        workspace: bool,
        rules: &AgentExceptions,
    ) {
        let root = &self.config.agent;
        let inherited = doc.inherit.unwrap_or_default();
        let plugin_selected = |binding: &str, default: bool| {
            if inherited.plugins {
                rules.plugins.get(binding).map_or(
                    default
                        && self
                            .config
                            .root_plugins
                            .get(binding)
                            .is_none_or(|policy| policy.enabled),
                    |mode| *mode != SourceExposure::Disabled,
                )
            } else {
                doc.plugins.iter().any(|id| id == binding)
            }
        };
        for (server, binding) in self.plugin_servers {
            let Some(origin) = &binding.plugin else {
                continue;
            };
            let id = ToolSourceId::Mcp(server.clone());
            let key = origin.provenance.binding.as_str();
            if !workspace
                && origin.provenance.reference.source.scope == PluginSourceScope::Workspace
            {
                profile.tools.sources.remove(&id);
                continue;
            }
            if inherited.plugins || doc.plugins.iter().any(|name| name == key) {
                profile.tools.sources.remove(&id);
                let parent = root.tools.sources.get(&id);
                if plugin_selected(key, parent.is_some_and(SourcePolicyDocument::is_enabled)) {
                    let mut policy = parent.cloned().unwrap_or(SourcePolicyDocument::DIRECT_ALL);
                    if !policy.is_enabled() {
                        policy.exposure = SourceExposure::Direct;
                    }
                    if self.plugin_script_only(doc, rules, key) {
                        policy.restrict_to_code();
                    }
                    profile.tools.sources.insert(id, policy);
                }
            }
        }
        let all = AgentSkillSelection::All;
        let root_skills = root.skills.as_ref().unwrap_or(&all);
        let mut selected = BTreeSet::new();
        if !inherited.skills {
            // Keep unresolved selectors for admission diagnostics. Never turn a
            // missing named dependency into a silently smaller profile.
            let known: BTreeSet<_> = self
                .skills
                .packages()
                .iter()
                .filter(|package| !package.disable_model_invocation())
                .map(|package| package.name())
                .collect();
            selected.extend(
                profile
                    .skills
                    .names()
                    .iter()
                    .filter(|id| !known.contains(id.as_str()))
                    .cloned(),
            );
        }
        for package in self.skills.packages() {
            if package.disable_model_invocation()
                || (!workspace && package.source() == SkillSource::Workspace)
            {
                continue;
            }
            let name = package.name();
            let from_root = root_skills.selects_package(package);
            let enabled = if let Some(plugin) = package.plugin() {
                let key = plugin.binding.as_str();
                if !workspace && plugin.reference.source.scope == PluginSourceScope::Workspace {
                    continue;
                }
                if inherited.plugins || doc.plugins.iter().any(|binding| binding == key) {
                    plugin_selected(key, from_root) && (from_root || package.enabled_by_default())
                } else {
                    matches!(&profile.skills,AgentSkillSelection::Exact(names) if names.iter().any(|id|id==name))
                }
            } else if inherited.skills {
                rules.skills.get(name).copied().unwrap_or(from_root)
            } else {
                profile.skills.selects_package(package)
            };
            if enabled {
                selected.insert(name.to_owned());
            }
        }
        profile.skills = AgentSkillSelection::Exact(selected.into_iter().collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::selection::CodeMode;
    use crate::local_runtime::agent_resources::parse;
    use crate::skills::{SkillDiscovery, SkillDiscoveryConfig};

    fn resolve(config: &CurrentRuntimeConfig, text: &str) -> AgentProfile {
        ResourceContext {
            config,
            skills: &SkillSnapshot::new(vec![]),
            plugin_servers: &McpServerBindings::new(),
        }
        .resolve(&parse(text).unwrap(), false)
        .unwrap()
    }

    #[test]
    fn mode_and_time_follow_root_until_explicitly_overridden() {
        let mut config = CurrentRuntimeConfig::defaults(None);
        config.agent.tools.mode = CodeMode::Direct;
        config.agent.extensions.time.enabled = true;
        config.agent.extensions.time.timezone = Some(chrono_tz::Asia::Shanghai);
        let text = "[tools.native]\nread='direct'";
        let saved = crate::toml_authoring::write(&parse(text).unwrap()).unwrap();
        let child = resolve(&config, &saved);
        assert_eq!(child.tools.mode, CodeMode::Direct);
        assert_eq!(child.extensions.context(), config.agent.extensions);
        let off = resolve(&config, "[context.time]\nenabled=false");
        assert_eq!(off.tools.mode, CodeMode::Direct);
        assert!(!off.extensions.context().time.enabled);
        assert_eq!(off.extensions.context().time.timezone, None);
        let own = resolve(
            &config,
            "[inherit]\nnative=true\n[tools]\nmode='hybrid'\n[context.time]\nenabled=true\ntimezone='Europe/Paris'",
        );
        assert_eq!(own.tools.mode, CodeMode::Hybrid);
        assert_eq!(
            own.extensions.context().time.timezone,
            Some(chrono_tz::Europe::Paris)
        );
        config.agent.tools.mode = CodeMode::CodeOnly;
        config.agent.extensions.time.enabled = false;
        let changed = resolve(&config, &saved);
        assert_eq!(changed.tools.mode, CodeMode::CodeOnly);
        assert!(!changed.extensions.context().time.enabled);
        assert!(child.extensions.context().time.enabled);
        assert_eq!(
            resolve(&config, "[tools]\nmode='direct'").tools.mode,
            CodeMode::Direct
        );
    }

    #[test]
    fn explicit_native_grant_works_in_direct_mode_without_changing_other_tools() {
        let mut config = CurrentRuntimeConfig::defaults(None);
        config.agent.tools.mode = CodeMode::Hybrid;
        for tool in ["read", "edit"] {
            config
                .agent
                .tools
                .native
                .insert(tool.into(), SourceExposure::CodeMode);
        }
        let child = resolve(
            &config,
            "[tools]\nmode='direct'\n[inherit]\nnative=true\n[exceptions.native]\nread='direct'",
        );
        assert_eq!(child.tools.native["read"], SourceExposure::Direct);
        assert_eq!(child.tools.native["edit"], SourceExposure::CodeMode);
    }

    #[test]
    fn native_inheritance_follows_parent_except_for_explicit_decisions() {
        let mut config = CurrentRuntimeConfig::defaults(None);
        let native = &mut config.agent.tools.native;
        for name in ["read", "edit", "goal", "scheduler"] {
            native.insert(name.into(), SourceExposure::Direct);
        }
        let text = "[inherit]\nnative=true\n[exceptions.native]\nedit='disabled'\nbash='direct'";
        let profile = resolve(&config, text);
        assert_eq!(profile.tools.native["read"], SourceExposure::Direct);
        assert_eq!(profile.tools.native["edit"], SourceExposure::Disabled);
        assert_eq!(profile.tools.native["bash"], SourceExposure::Direct);
        for name in ["goal", "scheduler", "subagent", "workflow"] {
            assert!(!profile.tools.native.contains_key(name));
            assert!(parse(&format!("[exceptions.native]\n{name}='direct'")).is_err());
        }
        config.agent.tools.native.clear();
        assert!(!resolve(&config, text).tools.native.contains_key("read"));
        assert!(resolve(&config, "").tools.native.is_empty());
    }

    #[test]
    fn mcp_exceptions_do_not_broaden_exact_selections() {
        let mut config = CurrentRuntimeConfig::defaults(None);
        let id = ToolSourceId::try_from(String::from("github")).unwrap();
        let parent = SourcePolicyDocument::direct(
            SourceToolSelection::exact(vec!["read".into(), "list".into()]).unwrap(),
        );
        config.agent.tools.sources.insert(id.clone(), parent);
        let text =
            "[inherit]\nmcp=true\n[exceptions.mcp_tools.github]\nread='disabled'\nreview='direct'";
        let profile = resolve(&config, text);
        let policy = &profile.tools.sources[&id];
        assert!(policy.selection.contains("review") && policy.selection.contains("list"));
        assert!(!policy.selection.contains("read") && !policy.selection.contains("delete"));
        let off = resolve(
            &config,
            &format!("{text}\n[exceptions.mcp]\ngithub='disabled'"),
        );
        assert!(!off.tools.sources.contains_key(&id));
        config.agent.tools.sources.get_mut(&id).unwrap().exposure = SourceExposure::CodeMode;
        let direct = resolve(&config, &format!("[tools]\nmode='direct'\n{text}"));
        let selected = &direct.tools.sources[&id];
        assert_eq!(selected.exposure_for("review"), SourceExposure::Direct);
        assert_eq!(selected.exposure_for("list"), SourceExposure::CodeMode);
        config.agent.tools.sources.clear();
        let profile = resolve(&config, text);
        let only = &profile.tools.sources[&id];
        assert!(only.selection.contains("review") && !only.selection.contains("list"));
        assert!(parse("[exceptions.mcp]\n'plugin:kit:tools'='direct'").is_err());
    }

    #[test]
    fn explicit_model_disabled_skill_reaches_admission_diagnostics() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("hidden");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            "---\nname: hidden\ndescription: Hidden\ndisable-model-invocation: true\n---\nCheck.",
        )
        .unwrap();
        let skills = SkillSnapshot::from_discovery(
            SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(directory.path()))
                .discover(),
        );
        assert!(
            skills
                .packages()
                .iter()
                .any(|p| p.name() == "hidden" && p.disable_model_invocation())
        );
        let profile = ResourceContext {
            config: &CurrentRuntimeConfig::defaults(None),
            skills: &skills,
            plugin_servers: &McpServerBindings::new(),
        }
        .resolve(&parse("skills=['hidden']").unwrap(), true)
        .unwrap();
        assert_eq!(profile.skills.names(), ["hidden"]);
        assert_eq!(skills.catalog_entries().len(), 0);
    }

    #[test]
    fn skills_and_hooks_respect_profile_scope() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("review");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            "---\nname: review\ndescription: Review changes\n---\nCheck.",
        )
        .unwrap();
        let skills = SkillSnapshot::from_discovery(
            SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(directory.path()))
                .discover(),
        );
        let mut config = CurrentRuntimeConfig::defaults(None);
        let rule: crate::runtime::hooks::HookRule = serde_json::from_value(serde_json::json!({
            "id":"lint","phase":"pre_tool_use","deadline_seconds":2,
            "handler":{"type":"command","argv":["lint"],"cwd":"."}
        }))
        .unwrap();
        let mut project = rule.clone();
        project.workspace = true;
        config.hooks = vec![rule, project];
        let context = ResourceContext {
            config: &config,
            skills: &skills,
            plugin_servers: &McpServerBindings::new(),
        };
        let doc = parse("[inherit]\nskills=true\nhooks=true").unwrap();
        let user = context.resolve(&doc, false).unwrap();
        assert_eq!(user.skills.names().len(), 0);
        assert_eq!(user.hooks.into_keys().collect::<Vec<_>>(), ["user:lint"]);
        let project = context.resolve(&doc, true).unwrap();
        assert_eq!(project.skills.names(), ["review"]);
        assert_eq!(project.hooks.len(), 2);
        let except=parse("[inherit]\nskills=true\nhooks=true\n[exceptions.skills]\nreview=false\n[exceptions.hooks]\n'user:lint'=false").unwrap();
        let limited = context.resolve(&except, true).unwrap();
        assert_eq!(limited.skills.names().len(), 0);
        assert_eq!(
            limited.hooks.into_keys().collect::<Vec<_>>(),
            ["workspace:lint"]
        );
    }

    use crate::plugins::{
        PluginBindingKey, PluginMcpTransport, PluginProvenance, PluginRef, PluginRelease,
        PluginSourceId,
    };
    use crate::runtime::identity::McpServerId;
    use crate::tools::mcp::McpServerBinding;
    const RAW_SERVER: &str = "tools";
    fn provenance(plugin: &str) -> PluginProvenance {
        let binding = PluginBindingKey::try_from(plugin.to_owned()).unwrap();
        PluginProvenance {
            binding: binding.clone(),
            reference: PluginRef {
                source: PluginSourceId {
                    scope: PluginSourceScope::Workspace,
                    authority: "authority".to_owned(),
                    binding,
                },
                name: plugin.to_owned(),
                release: PluginRelease::Version("1.0.0".to_owned()),
                refresh: None,
            },
        }
    }

    fn plugin_binding(plugin: &str, endpoint: &str) -> (McpServerId, McpServerBinding) {
        let id = crate::tools::mcp::plugin_registration(plugin, RAW_SERVER);
        let provenance = provenance(plugin);
        let cache_key = crate::plugins::PluginCacheKey::for_binding(&provenance.reference, "test");
        let binding = McpServerBinding::from_plugin(
            crate::tools::mcp::PluginServerOrigin {
                provenance,
                cache_key: cache_key.storage_key(),
                raw_server: RAW_SERVER.to_owned(),
                reference: None,
                retained: None,
            },
            &PluginMcpTransport::StreamableHttp {
                url: endpoint.to_owned(),
                headers: BTreeMap::new(),
            },
            &crate::local_runtime::plugin_resources::PluginMcpPolicy::default(),
        );
        (id, binding)
    }

    #[test]
    fn child_can_enable_a_paused_plugin_and_hook_without_opening_root_routes() {
        use crate::runtime::subagent::{AgentCatalog, NamedAgentDefinition, SubagentName};
        let (server, binding) = plugin_binding("kit", "https://example.org/mcp");
        let id = ToolSourceId::Mcp(server.clone());
        let mut config = CurrentRuntimeConfig::defaults(None);
        config.root_plugins.insert(
            "kit".into(),
            crate::local_runtime::plugin_resources::PluginRootPolicy {
                enabled: false,
                code_mode: false,
            },
        );
        config
            .agent
            .tools
            .sources
            .insert(id.clone(), SourcePolicyDocument::DIRECT_ALL);
        config.hooks.push(
            serde_json::from_value(serde_json::json!({
                "id":"lint","enabled":false,"phase":"pre_tool_use","deadline_seconds":2,
                "handler":{"type":"command","argv":["lint"],"cwd":"."}
            }))
            .unwrap(),
        );
        let skills = SkillSnapshot::new(vec![]);
        let servers = McpServerBindings::from([(server, binding)]);
        let context = ResourceContext {
            config: &config,
            skills: &skills,
            plugin_servers: &servers,
        };
        let inherited = context
            .resolve(&parse("[inherit]\nplugins=true\nhooks=true").unwrap(), true)
            .unwrap();
        assert!(inherited.hooks.is_empty() && inherited.tools.sources.is_empty());
        let doc = parse("description='Reviewer'\nhooks=['user:lint']\n[inherit]\nplugins=true\n[exceptions.plugins]\nkit='code_mode'").unwrap();
        let profile = context.resolve(&doc, true).unwrap();
        assert_eq!(
            profile.tools.sources[&id].exposure,
            SourceExposure::CodeMode
        );
        assert!(profile.hooks.contains_key("user:lint"));
        let agent = NamedAgentDefinition::new(
            SubagentName::parse("review").unwrap(),
            profile,
            "review.toml".into(),
        )
        .unwrap();
        apply_root_policy(
            &mut config,
            &skills,
            &servers,
            &AgentCatalog::new([agent]).unwrap(),
        );
        assert!(!config.agent.tools.sources.contains_key(&id));
        assert!(!root_hook(&config, &config.hooks[0]));
        assert!(config.child_only_hooks.contains("user:lint"));
    }

    #[test]
    fn plugin_servers_only_follow_their_own_group_and_scope() {
        let (server, binding) = plugin_binding("kit", "https://example.org/mcp");
        let id = ToolSourceId::Mcp(server.clone());
        let mut config = CurrentRuntimeConfig::defaults(None);
        let parent = SourcePolicyDocument::direct(
            SourceToolSelection::exact(vec!["search".into()]).unwrap(),
        );
        config.agent.tools.sources.insert(id.clone(), parent);
        let context = ResourceContext {
            config: &config,
            skills: &SkillSnapshot::new(vec![]),
            plugin_servers: &McpServerBindings::from([(server, binding)]),
        };
        for text in [
            "plugins=['kit']",
            "[inherit]
plugins=true",
        ] {
            let doc = parse(text).unwrap();
            assert!(
                context
                    .resolve(&doc, false)
                    .unwrap()
                    .tools
                    .sources
                    .is_empty()
            );
            let profile = context.resolve(&doc, true).unwrap();
            assert!(profile.tools.sources[&id].selection.contains("search"));
            assert!(!profile.tools.sources[&id].selection.contains("delete"));
        }
        for text in [
            "[inherit]
mcp=true",
            "[inherit]
plugins=true
[exceptions.plugins]
kit='disabled'",
        ] {
            assert!(
                context
                    .resolve(&parse(text).unwrap(), true)
                    .unwrap()
                    .tools
                    .sources
                    .is_empty()
            );
        }
    }
}

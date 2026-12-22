use super::{Catalog, HostError, Source, SourceExposure, SourceToolSelection, Tool, diagnostic};
use crate::tools::{mcp, native, types::ToolDefinition};

pub(crate) fn group(definition: &ToolDefinition) -> &'static str {
    let name = definition.name.as_str();
    if native::jobs::NAMES.contains(&name) {
        "jobs"
    } else if native::is_agent_control(name) {
        "agent"
    } else if native::GOAL_TOOL_NAMES.contains(&name) {
        "goal"
    } else if native::fleet::NAMES.contains(&name) {
        "fleet"
    } else if native::SCHEDULE_TOOL_NAMES.contains(&name) {
        "scheduler"
    } else if mcp::is_resource_tool(name) {
        "mcp_resources"
    } else if name == "todo_write" {
        "todo"
    } else {
        ""
    }
}

pub(crate) fn group_description(group: &str) -> Option<&'static str> {
    Some(match group {
        "jobs" => "Inspect and control background jobs.",
        "agent" => "Delegate work to named agents and coordinate their progress.",
        "goal" => "Manage the active conversation goal.",
        "fleet" => "Create a stopped Fleet or collaborate with peers during an active Run.",
        "scheduler" => "Manage scheduled tasks.",
        "todo" => "Track the current task list.",
        "mcp_resources" => "Browse and read MCP resources.",
        _ => return None,
    })
}

pub(super) fn identifier(name: &str) -> String {
    if name.is_empty() {
        return "_".into();
    }
    name.chars()
        .enumerate()
        .map(|(i, c)| {
            if c.is_ascii_alphabetic() || matches!(c, '_' | '$') || (i > 0 && c.is_ascii_digit()) {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn comparable(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn loose(name: &str) -> String {
    name.trim().replace(['.', '/'], "__")
}

fn ambiguous(name: &str, left: &str, right: &str) -> HostError {
    diagnostic(
        "ambiguous_name",
        format!(
            "Ambiguous Code Mode name {name:?} matches {left:?} and {right:?}. Use a unique qualified name."
        ),
    )
}

fn unique<'a, T: Copy>(
    name: &str,
    candidates: impl IntoIterator<Item = (T, &'a str, &'a str)>,
) -> Result<Option<T>, HostError> {
    let wanted = comparable(name);
    let mut best = None;
    let mut conflict = None;
    for (item, alias, canonical) in candidates {
        let exact = alias == name || identifier(alias) == name;
        if !exact && (wanted.is_empty() || comparable(alias) != wanted) {
            continue;
        }
        match best {
            Some((_, previous, was_exact)) if was_exact == exact => {
                conflict = Some(ambiguous(name, previous, canonical));
            }
            Some((_, _, true)) => (),
            _ => {
                best = Some((item, canonical, exact));
                conflict = None;
            }
        }
    }
    if let Some(error) = conflict {
        return Err(error);
    }
    Ok(best.map(|(item, _, _)| item))
}

pub(super) enum Lookup<'a> {
    Known(&'a Tool),
    Pending(
        &'a Source,
        Option<crate::runtime::permission::ResourcePermissionSet>,
    ),
}

impl Tool {
    pub(super) fn local(&self) -> &str {
        self.name
            .strip_prefix(&self.namespace)
            .and_then(|s| s.strip_prefix("__"))
            .unwrap_or(&self.name)
    }
}

impl<'a> Catalog<'a> {
    pub(super) fn namespace(&self, name: &str) -> Result<Option<&'a str>, HostError> {
        let name = loose(name);
        let mut namespaces = self.namespaces.keys().copied();
        if let Some(key) = unique(&name, namespaces.clone().map(|key| (key, key, key)))? {
            return Ok(Some(key));
        }
        unique(
            &name,
            namespaces
                .by_ref()
                .filter_map(|key| Some((key, key.strip_prefix("mcp__")?, key))),
        )
    }

    pub(super) fn check_ids(&self, tools: &[&Tool]) -> Result<(), HostError> {
        if tools.is_empty() {
            return Ok(());
        }
        let selected = tools
            .iter()
            .map(|&tool| (tool.id.as_str(), tool))
            .collect::<std::collections::BTreeMap<_, _>>();
        for &tool in &self.tools {
            if let Some(&other) = selected.get(tool.id.as_str())
                && !std::ptr::eq(tool, other)
            {
                return Err(ambiguous(&tool.id, &tool.name, &other.name));
            }
        }
        Ok(())
    }

    pub(super) fn missing_tool(&self, name: &str) -> HostError {
        use std::fmt::Write as _;
        let mut message = format!("Tool {name:?} is unavailable in this directory.");
        if let Ok(Some(namespace)) = self.namespace(name) {
            let _ = write!(
                message,
                " This is a namespace. Use return await api({namespace:?}) to list its tools."
            );
        } else {
            let query = name.rsplit("__").next().unwrap_or(name);
            let suggestions = self
                .rank(query, None, 5)
                .into_iter()
                .map(|tool| format!("tools.{}", tool.id))
                .collect::<Vec<_>>();
            if !suggestions.is_empty() {
                let _ = write!(message, " Related tools: {}.", suggestions.join(", "));
            }
            message.push_str(" Use return await api() to inspect admitted tools.");
        }
        diagnostic("tool_unavailable", message)
    }

    pub(super) fn lookup(&self, name: &str) -> Result<Option<Lookup<'a>>, HostError> {
        let found = self.find(name)?;
        if let Some(Lookup::Known(tool)) = &found {
            self.check_ids(std::slice::from_ref(tool))?;
        }
        Ok(found)
    }

    fn find(&self, name: &str) -> Result<Option<Lookup<'a>>, HostError> {
        let name = loose(name);
        if name.is_empty() {
            return Ok(None);
        }
        for (split, _) in name.rmatch_indices("__") {
            let local = &name[split + 2..];
            if local.is_empty() {
                continue;
            }
            let Some(key) = self.namespace(&name[..split])? else {
                continue;
            };
            if let Some(source) = self.namespaces[key].pending {
                let binding = &source.grant.binding;
                let permissions =
                    if let SourceToolSelection::Exact(names) = &source.grant.policy.selection {
                        let eligible = names.as_slice().iter().filter(|name| {
                            source.grant.policy.exposure_for(name) != SourceExposure::Disabled
                        });
                        let Some(raw) = unique(
                            local,
                            eligible.map(|name| (name, name.as_str(), name.as_str())),
                        )?
                        else {
                            return Ok(None);
                        };
                        binding.tool_permissions.get(raw).copied()
                    } else {
                        binding.tool_permissions.get(local).copied()
                    };
                return Ok(Some(Lookup::Pending(
                    source,
                    permissions.or(binding.permissions),
                )));
            }
            let matching = self
                .tools
                .iter()
                .copied()
                .filter(|tool| tool.namespace == key);
            return unique(
                local,
                matching.map(|tool| (tool, tool.local(), tool.name.as_str())),
            )
            .map(|tool| tool.map(Lookup::Known));
        }
        let tools = self.tools.iter().copied();
        if let Some(tool) = unique(
            &name,
            tools
                .clone()
                .map(|tool| (tool, tool.name.as_str(), tool.name.as_str())),
        )? {
            return Ok(Some(Lookup::Known(tool)));
        }
        unique(
            &name,
            tools.filter_map(|tool| {
                let (_, local) = tool.name.rsplit_once("__")?;
                Some((tool, local, tool.name.as_str()))
            }),
        )
        .map(|tool| tool.map(Lookup::Known))
    }
}

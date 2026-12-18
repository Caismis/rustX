use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rustx_types::context::code_mode::CodeModeDirectory;

use super::{
    Directory, Tool, identifier, names, pending_grants, source_namespace, source_server_id,
};
use crate::capabilities::CapabilitySnapshot;
use crate::runtime::identity::ToolId;
use crate::tools::types::ToolDefinition;

const PENDING: &str =
    "Connecting in background. Look up this namespace or call a tool by name to wait.";

fn source_entry((id, policy, _, runtime): super::GrantRef<'_>) -> (String, String) {
    let namespace = source_namespace(id);
    let snapshot = match runtime.connection().hot_catalog() {
        Some(Ok(snapshot)) => snapshot,
        Some(Err(())) => {
            return (
                namespace,
                "Use api('namespace') to load or retry discovery.".into(),
            );
        }
        None => return (namespace, PENDING.into()),
    };
    if super::validate_selection(id, policy, &snapshot).is_err() {
        return (namespace, "Selected tools unavailable".into());
    }
    (namespace, source_description(policy, &snapshot))
}

fn source_description(
    policy: &super::SourcePolicyDocument,
    snapshot: &super::McpCatalogSnapshot,
) -> String {
    let discovery = &snapshot.discovery;
    let mut names = String::new();
    for tool in &discovery.tools {
        if policy.exposure_for(&tool.name) == super::SourceExposure::Disabled {
            continue;
        }
        if !names.is_empty() {
            names.push_str(", ");
        }
        names.push_str(&tool.name);
        if names.len() >= 256 {
            break;
        }
    }
    if names.is_empty() {
        "No available tools".into()
    } else {
        discovery
            .instructions
            .as_deref()
            .and_then(summary)
            .or_else(|| summary(&names))
            .unwrap_or_else(|| "Resolved namespace".into())
    }
}

impl Directory {
    pub(crate) fn model_directory(
        snapshot: &CapabilitySnapshot,
        declared: &[crate::tools::types::ModelToolDefinition],
    ) -> CodeModeDirectory {
        let direct = declared.iter().map(|tool| &tool.id).collect();
        guidance(
            snapshot.script_definitions(),
            pending_grants(snapshot).map(source_entry),
            &direct,
            |_, definition| {
                let source = definition.origin.source()?;
                snapshot
                    .hook_mcp_binding(&source_server_id(&source))?
                    .instructions
            },
        )
    }

    pub(crate) fn guidance(&self, direct: &BTreeSet<&ToolId>) -> CodeModeDirectory {
        guidance(
            self.prepared
                .iter()
                .map(|tool| &tool.registration().definition),
            self.sources.iter().map(|source| {
                let description = source.bound.get().map_or_else(
                    || PENDING.into(),
                    |bound| source_description(&source.grant.policy, &bound.snapshot),
                );
                (source.namespace.clone(), description)
            }),
            direct,
            |namespace, _| self.instructions.get(namespace).cloned(),
        )
    }
}

fn guidance<'a>(
    definitions: impl Iterator<Item = &'a ToolDefinition>,
    sources: impl Iterator<Item = (String, String)>,
    direct: &BTreeSet<&ToolId>,
    instructions: impl Fn(&str, &ToolDefinition) -> Option<Arc<str>>,
) -> CodeModeDirectory {
    let mut directory = CodeModeDirectory::default();
    let mut groups = BTreeMap::new();
    let mut ambiguous_tools = BTreeSet::new();
    for definition in definitions {
        let Some((namespace, name)) = Tool::prepared_names(definition) else {
            continue;
        };
        if namespace.is_empty() {
            let id = identifier(&name);
            if direct.contains(&definition.id) || !directory.tools.insert(id.clone()) {
                ambiguous_tools.insert(id);
            }
        } else {
            groups.entry(namespace).or_insert_with_key(|namespace| {
                names::group_description(namespace)
                    .map(str::to_owned)
                    .or_else(|| instructions(namespace, definition).and_then(|text| summary(&text)))
                    .unwrap_or_else(|| "Resolved namespace".into())
            });
        }
    }
    for id in ambiguous_tools {
        directory.omitted |= directory.tools.remove(&id);
    }
    groups.extend(sources);
    let mut ambiguous = BTreeSet::new();
    for (namespace, summary) in groups {
        let id = identifier(&namespace);
        if directory.namespaces.insert(id.clone(), summary).is_some() {
            ambiguous.insert(id);
        }
    }
    for id in ambiguous {
        directory.namespaces.remove(&id);
        directory.omitted = true;
    }
    directory.bounded()
}

fn summary(text: &str) -> Option<String> {
    let mut result = String::new();
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() || c.is_control() {
            space = !result.is_empty();
            continue;
        }
        let c = match c {
            '<' => '‹',
            '>' => '›',
            _ => c,
        };
        if result.len() + usize::from(space) + c.len_utf8() > 256 {
            result.truncate(result.floor_char_boundary(253));
            result.push('…');
            break;
        }
        if space {
            result.push(' ');
            space = false;
        }
        result.push(c);
    }
    (!result.is_empty() && result != PENDING).then_some(result)
}

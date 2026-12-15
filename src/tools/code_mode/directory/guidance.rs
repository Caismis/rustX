use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rustx_types::context::code_mode::CodeModeDirectory;

use super::{
    Directory, Tool, identifier, names, pending_grants, source_namespace, source_server_id,
};
use crate::capabilities::CapabilitySnapshot;
use crate::runtime::identity::ToolId;
use crate::tools::types::ToolDefinition;

const PENDING: &str = "Pending connection";

impl Directory {
    pub(crate) fn model_directory(snapshot: &CapabilitySnapshot) -> CodeModeDirectory {
        let direct = snapshot
            .tool_registry()
            .definition_refs()
            .map(|tool| &tool.id)
            .collect();
        guidance(
            snapshot.script_definitions(),
            pending_grants(snapshot).map(|(id, ..)| source_namespace(&id)),
            &direct,
            |_, definition| {
                let source = definition.origin.source()?;
                snapshot
                    .hook_mcp_binding(&source_server_id(&source))?
                    .instructions
            },
        )
    }

    #[cfg(test)]
    pub(super) fn guidance(&self, direct: &BTreeSet<&ToolId>) -> CodeModeDirectory {
        guidance(
            self.prepared
                .iter()
                .map(|tool| &tool.registration().definition),
            self.sources.iter().map(|source| source.namespace.clone()),
            direct,
            |namespace, _| self.instructions.get(namespace).cloned(),
        )
    }
}

fn guidance<'a>(
    definitions: impl Iterator<Item = &'a ToolDefinition>,
    pending: impl Iterator<Item = String>,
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
    for namespace in pending {
        groups.insert(namespace, PENDING.into());
    }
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

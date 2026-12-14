//! The Attempt prompt is computed from the admitted snapshot alone. A later
//! lazy binding belongs to that invocation's Directory and cannot rewrite it.
use std::collections::{BTreeMap, BTreeSet};

use super::{Directory, Tool, identifier, names, pending_grants, signatures, source_namespace};
use crate::capabilities::CapabilitySnapshot;
use crate::runtime::identity::ToolId;

const INTRO: &str = "Code Mode\nStart with return await api() for the overview. Combine related lookups with return await api('name', {query:'task', namespace:'source'}). Only named or scoped discovery connects a pending source. Unscoped searchTools(query) and ALL_TOOLS cover resolved tools only. Emit results with return, text or image. Inspect returned business errors, including MCP isError, content and structuredContent. Text blocks remain text.";
const LIMIT: usize = 8192;
const MORE: &str = "\nMore tools or details omitted. Use return await api() and ask for a namespace or tool by name.";

impl Directory {
    pub(crate) fn model_guidance(snapshot: &CapabilitySnapshot) -> String {
        let direct = snapshot
            .tool_registry()
            .definition_refs()
            .map(|tool| &tool.id)
            .collect();
        let tools = snapshot
            .script_registrations()
            .filter_map(Tool::prepared)
            .collect::<Vec<_>>();
        let pending = pending_grants(snapshot).map(|(id, ..)| source_namespace(&id));
        guidance(&tools, pending, &direct)
    }

    #[cfg(test)]
    pub(super) fn guidance(&self, direct: &BTreeSet<&ToolId>) -> String {
        guidance(
            &self.prepared,
            self.sources.iter().map(|source| source.namespace.clone()),
            direct,
        )
    }
}

fn guidance(
    prepared: &[Tool],
    pending: impl Iterator<Item = String>,
    direct: &BTreeSet<&ToolId>,
) -> String {
    let mut groups = BTreeMap::new();
    let mut outputs = BTreeMap::new();
    for tool in prepared {
        let definition = &tool.registration().definition;
        let visible = direct.contains(&definition.id);
        if !tool.namespace.is_empty() {
            let group = identifier(&tool.namespace);
            let description =
                names::group_description(&tool.namespace).unwrap_or("Resolved namespace.");
            groups.insert(
                group.clone(),
                format!("{description} Inspect this group in codemode with api('{group}')."),
            );
        } else if !visible {
            groups.insert(tool.id.clone(), format!("Script tool: {}", tool.id));
        }
        if visible {
            outputs.insert(&tool.id, definition.output_schema.as_deref());
        }
    }
    for namespace in pending {
        let name = identifier(&namespace);
        groups.insert(
            name.clone(),
            format!("Pending namespace: {name}. Use api('{name}') to connect."),
        );
    }
    let mut result = INTRO.to_owned();
    let mut omitted = false;
    let mut append = |line: &str| {
        if result.len() + line.len() + 1 + MORE.len() <= LIMIT {
            result.push('\n');
            result.push_str(line);
        } else {
            omitted = true;
        }
    };
    for group in groups.values() {
        append(group);
    }
    for (name, schema) in outputs {
        let hint = signatures::output_hint(schema);
        let hint = if hint.len() > 512 {
            "… (use api for details)"
        } else {
            &hint
        };
        append(&format!("tools.{name} → {hint}"));
    }
    if omitted {
        result.push_str(MORE);
    }
    result
}

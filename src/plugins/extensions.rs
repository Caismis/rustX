//! Opt-in rustX files. Only canonical names cross the package reader boundary.
use super::{
    PluginBoundary, PluginDiagnostic, PluginDiagnosticCode, PluginManifest, loader::PluginReader,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};
use {
    crate::runtime::hooks::HookFileDocument, rustx_events::runtime::subagent::SubagentName,
    rustx_transcript::runtime::workflow::WorkflowId,
};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Declarations {
    pub(crate) category: Option<String>,
    pub(crate) icon: Option<String>,
    pub(super) python: BTreeSet<String>,
    agents: BTreeSet<String>,
    workflows: BTreeSet<String>,
    hooks: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginResourceKind {
    Agent,
    Workflow,
    Hook,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginResource {
    pub kind: PluginResourceKind,
    pub name: String,
    pub(crate) disabled_by_package: bool,
    pub description: String,
    pub(crate) identity: String,
    pub(crate) relative: String,
    pub(crate) contents: String,
}

pub(super) fn read(
    reader: &impl PluginReader,
    manifest: &PluginManifest,
    diagnostics: &mut Vec<PluginDiagnostic>,
) -> Vec<PluginResource> {
    use PluginResourceKind::{Agent, Hook, Workflow};
    let mut result = Vec::new();
    let declarations = &manifest.rustx;
    for (kind, dir, suffix, names) in [
        (Agent, "agents", "md", &declarations.agents),
        (Workflow, "workflows", "yaml", &declarations.workflows),
        (Hook, "hooks", "toml", &declarations.hooks),
    ] {
        for name in names {
            if kind == Agent && SubagentName::parse(name).is_ok_and(|id| id.is_builtin()) {
                diagnostics.push(
                    PluginDiagnostic::new(
                        PluginBoundary::Manifest,
                        PluginDiagnosticCode::Invalid,
                        "plugin.json",
                        "Rename the plugin role. Its name is reserved by a built-in role.",
                    )
                    .at_field("extensions.rustx.agents"),
                );
                continue;
            }
            let identity = format!("plugin_{}__{name}", manifest.name.replace('.', "_"));
            if SubagentName::parse(name).is_err() || SubagentName::parse(&identity).is_err() {
                diagnostics.push(
                    PluginDiagnostic::new(
                        PluginBoundary::Manifest,
                        PluginDiagnosticCode::Invalid,
                        "plugin.json",
                        "Invalid or too long rustX component name",
                    )
                    .at_field(&format!("extensions.rustx.{dir}")),
                );
                continue;
            }
            let relative = format!("{dir}/{name}.{suffix}");
            let path = Path::new(&relative);
            let bytes = match reader.file(path) {
                Ok(Some(bytes)) => bytes,
                other => {
                    let code = match other {
                        Err(e) => super::loader::io_code(&e),
                        _ => PluginDiagnosticCode::Invalid,
                    };
                    diagnostics.push(PluginDiagnostic::new(
                        PluginBoundary::PackagePath,
                        code,
                        relative,
                        "Cannot read declared plugin resource",
                    ));
                    continue;
                }
            };
            let Ok(contents) = String::from_utf8(bytes) else {
                diagnostics.push(PluginDiagnostic::new(
                    PluginBoundary::PackagePath,
                    PluginDiagnosticCode::Invalid,
                    relative,
                    "Expected UTF-8",
                ));
                continue;
            };
            let mut disabled_by_package = false;
            let description = match kind {
                Agent => agent_description(&identity, path, &contents),
                Workflow => workflow_description(&identity, path, &contents),
                Hook => crate::toml_authoring::parse::<HookFileDocument>(contents.as_bytes())
                    .ok()
                    .and_then(|doc| doc.into_rule(identity.clone()).ok())
                    .map(|rule| {
                        disabled_by_package = !rule.enabled;
                        String::new()
                    }),
            };
            if let Some(description) = description {
                result.push(PluginResource {
                    kind,
                    name: name.clone(),
                    identity,
                    disabled_by_package,
                    description,
                    relative,
                    contents,
                });
            } else {
                diagnostics.push(PluginDiagnostic::new(
                    PluginBoundary::PackagePath,
                    PluginDiagnosticCode::Invalid,
                    relative,
                    "Invalid plugin resource definition",
                ));
            }
        }
    }
    result
}

fn workflow_description(identity: &str, path: &Path, contents: &str) -> Option<String> {
    let id = WorkflowId::parse(identity).ok()?;
    let doc =
        crate::local_runtime::workflow_resources::parse_source(&id, path, contents.as_bytes())
            .ok()?;
    let description = doc.definition.description.clone();
    // Validate the graph before admitting it alongside unrelated resources.
    crate::runtime::workflow::WorkflowProgram::compile_document(id, "validation", doc).ok()?;
    Some(description)
}

fn agent_description(identity: &str, path: &Path, contents: &str) -> Option<String> {
    let doc = crate::local_runtime::agent_resources::parse(contents).ok()?;
    let name = SubagentName::parse(identity).ok()?;
    crate::runtime::subagent::NamedAgentDefinition::new(name, doc.lower().ok()?, path.to_owned())
        .ok()?;
    Some(doc.description)
}

impl PluginResource {
    pub(crate) fn hook_preview(&self) -> Option<Box<crate::runtime::hooks::HookRule>> {
        if self.kind != PluginResourceKind::Hook {
            return None;
        }
        let doc =
            crate::toml_authoring::parse::<HookFileDocument>(self.contents.as_bytes()).ok()?;
        doc.into_rule(self.identity.clone()).ok().map(Box::new)
    }
}

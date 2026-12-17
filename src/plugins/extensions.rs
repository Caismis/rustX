//! Opt-in rustX files. Only canonical names cross the package reader boundary.
use super::{
    PluginBoundary, PluginDiagnostic, PluginDiagnosticCode, PluginManifest, loader::PluginReader,
};
use crate::runtime::{hooks::HookFileDocument, subagent::SubagentName, workflow::WorkflowId};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Declarations {
    pub(crate) category: Option<String>,
    pub(crate) icon: Option<String>,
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
    pub(crate) hook_phase: Option<rustx_types::hooks::HookPhase>,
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
        (Agent, "agents", "toml", &declarations.agents),
        (Workflow, "workflows", "yaml", &declarations.workflows),
        (Hook, "hooks", "toml", &declarations.hooks),
    ] {
        for name in names {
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
            let mut hook_phase = None;
            let mut disabled_by_package = false;
            let description = match kind {
                Agent => crate::local_runtime::agent_resources::parse(&contents)
                    .ok()
                    .map(|doc| doc.description),
                Workflow => workflow_description(&identity, path, &contents),
                Hook => crate::toml_authoring::parse::<HookFileDocument>(contents.as_bytes())
                    .ok()
                    .and_then(|doc| doc.into_rule(identity.clone()).ok())
                    .map(|rule| {
                        hook_phase = Some(rule.phase);
                        disabled_by_package = !rule.enabled;
                        String::new()
                    }),
            };
            if let Some(description) = description {
                result.push(PluginResource {
                    kind,
                    name: name.clone(),
                    identity,
                    hook_phase,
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

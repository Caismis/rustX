pub(crate) mod selection;
use super::config::NamedAgentProfileDocument;
use super::resource_directory::BoundDefinitions;
use crate::runtime::resources::RuntimeResourceLoadError;
use selection::ResourceContext;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use {
    crate::runtime::subagent::{AgentCatalog, NamedAgentDefinition},
    rustx_events::runtime::subagent::SubagentName,
};

pub(super) const UNREADABLE: &str = "unreadable";

#[derive(Debug, Clone, Serialize)]
pub struct AgentSource {
    pub revision: String,
    pub identity: SubagentName,
    pub selected: PathBuf,
    pub layer: &'static str,
    pub overridden: Option<PathBuf>,
    pub overridden_revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct BuiltinAgent {
    pub name: SubagentName,
    pub profile: NamedAgentProfileDocument,
}

pub(crate) fn builtins() -> Vec<BuiltinAgent> {
    vec![
        BuiltinAgent {
            name: SubagentName::general_purpose(),
            profile: NamedAgentProfileDocument {
                description: "Use the parent’s permitted tools.".into(),
                instructions: "Complete the assigned task and report the result, evidence and any remaining limitations.".into(),
                ..Default::default()
            },
        },
        BuiltinAgent {
            name: SubagentName::parse("explore").expect("canonical built-in identity"),
            profile: NamedAgentProfileDocument {
                name: Some("Explore".into()),
                description: "Read and search workspace files.".into(),
                instructions: "Investigate the task using only available readers and supplied input. Cite relevant files and lines. If search is unavailable, say so.".into(),
                capabilities: Some(vec![selection::RoleCapability::Read]),
            },
        },
    ]
}

#[derive(serde::Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Frontmatter {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "selection::present"
    )]
    #[schemars(with = "String")]
    name: Option<String>,
    description: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "selection::present"
    )]
    #[schemars(with = "Vec<selection::RoleCapability>")]
    capabilities: Option<Vec<selection::RoleCapability>>,
}

pub(crate) fn encode(profile: &NamedAgentProfileDocument) -> Result<Vec<u8>, String> {
    profile.lower()?;
    let header = serde_yaml_ng::to_string(&Frontmatter {
        name: profile.name.clone(),
        description: profile.description.clone(),
        capabilities: profile.capabilities.clone(),
    })
    .map_err(|error| error.to_string())?;
    Ok(format!("---\n{header}---\n\n{}\n", profile.instructions).into_bytes())
}

pub(crate) fn parse(text: &str) -> Result<NamedAgentProfileDocument, String> {
    if text.len() as u64 > rustx_bounded_file::MAX_RESOURCE_BYTES {
        return Err("Agent resource exceeds 1 MiB".into());
    }
    let text = text.replace("\r\n", "\n");
    let (header, body) = text
        .strip_prefix("---\n")
        .and_then(|text| text.split_once("\n---\n"))
        .ok_or("Expected YAML frontmatter between --- lines followed by Markdown instructions")?;
    // YAML's string deserializer also accepts null and numeric scalars.
    // Resolve their types before validating the role document.
    let header: Frontmatter = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(header)
        .and_then(serde_yaml_ng::from_value)
        .map_err(|error| error.to_string())?;
    let body = body.strip_prefix('\n').unwrap_or(body);
    let document = NamedAgentProfileDocument {
        name: header.name,
        description: header.description,
        capabilities: header.capabilities,
        instructions: body.strip_suffix('\n').unwrap_or(body).to_owned(),
    };
    document.lower()?;
    Ok(document)
}

pub(crate) fn validate_path(name: &SubagentName, path: &Path) -> Result<(), String> {
    if name.is_builtin() {
        return Err(format!(
            "{name} is a built-in role. Rename the custom file to a different ID."
        ));
    }
    if path.extension().is_none_or(|ext| ext != "md") {
        return Err(
            "TOML roles are no longer supported. Replace this file with a Markdown role (.md)."
                .into(),
        );
    }
    Ok(())
}

fn candidates(
    boundary: &Path,
    root: &Path,
    bound: Option<&BoundDefinitions<'_>>,
    diagnostics: &mut Vec<RuntimeResourceLoadError>,
) -> Result<BTreeMap<SubagentName, PathBuf>, RuntimeResourceLoadError> {
    let mut result = BTreeMap::new();
    let paths = match bound {
        Some(bound) => bound.files(root)?,
        None => super::resource_directory::files(boundary, root, "md")?,
    };
    for path in paths.iter() {
        let path =
            path.map_err(|e| RuntimeResourceLoadError::new(e.to_string()).at(root, "resources"))?;
        let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
            diagnostics.push(
                RuntimeResourceLoadError::new("Agent filename must be UTF-8").at(&path, "agents"),
            );
            continue;
        };
        let Ok(name) = SubagentName::parse(name) else {
            diagnostics.push(
                RuntimeResourceLoadError::new("invalid Agent filename identity")
                    .at(&path, "agents"),
            );
            continue;
        };
        if name.is_builtin() {
            diagnostics.push(
                RuntimeResourceLoadError::new(validate_path(&name, &path).unwrap_err())
                    .at(&path, "agents"),
            );
            continue;
        }
        if super::resource_directory::is_retired_role(&path) {
            result.insert(name, path);
        } else {
            result.entry(name).or_insert(path);
        }
    }
    Ok(result)
}

pub(crate) fn load_authorized(
    workspace: Option<&Path>,
    user_root: &Path,
) -> Result<(AgentCatalog, BTreeMap<SubagentName, AgentSource>), RuntimeResourceLoadError> {
    load(workspace, user_root, None)
}

pub(super) fn load(
    workspace: Option<&Path>,
    user_root: &Path,
    bound: Option<&BoundDefinitions<'_>>,
) -> Result<(AgentCatalog, BTreeMap<SubagentName, AgentSource>), RuntimeResourceLoadError> {
    load_scoped(workspace, user_root, bound, None)
}

#[allow(clippy::too_many_lines)]
pub(super) fn load_scoped(
    workspace: Option<&Path>,
    user_root: &Path,
    bound: Option<&BoundDefinitions<'_>>,
    resources: Option<&ResourceContext<'_>>,
) -> Result<(AgentCatalog, BTreeMap<SubagentName, AgentSource>), RuntimeResourceLoadError> {
    let mut diagnostics = Vec::new();
    let mut users =
        candidates(user_root, user_root, None, &mut diagnostics).unwrap_or_else(|error| {
            diagnostics.push(error);
            BTreeMap::new()
        });
    let projects = workspace
        .map_or_else(
            || Ok(BTreeMap::new()),
            |workspace| {
                candidates(
                    workspace,
                    &workspace.join(".agents/agents"),
                    bound,
                    &mut diagnostics,
                )
            },
        )
        .unwrap_or_else(|error| {
            users.clear();
            diagnostics.push(error);
            BTreeMap::new()
        });
    let mut selected = users.clone();
    selected.extend(projects.clone());

    let mut definitions = Vec::new();
    for builtin in builtins() {
        let profile = match resources {
            Some(context) => context.resolve(&builtin.profile, true),
            None => builtin.profile.lower(),
        }
        .map_err(RuntimeResourceLoadError::new)?;
        definitions.push(
            NamedAgentDefinition::new(builtin.name, profile, PathBuf::new())
                .map_err(|error| RuntimeResourceLoadError::new(error.to_string()))?,
        );
    }
    let mut invalid = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for (name, path) in &selected {
        let project_exists = projects.contains_key(name);
        let user_exists = users.contains_key(name);
        let user = users.get(name).cloned().unwrap_or_default();
        let (boundary, layer) = if project_exists {
            (
                workspace.expect("Workspace candidate has a Workspace owner"),
                "workspace",
            )
        } else {
            (user_root, "user")
        };
        let field = format!("agents.{name}");
        let error = |message: String| RuntimeResourceLoadError::new(message).at(path, &field);
        let mut revision = UNREADABLE.to_owned();
        let result = (|| -> Result<NamedAgentDefinition, RuntimeResourceLoadError> {
            let limit = rustx_bounded_file::MAX_RESOURCE_BYTES;
            let bytes = match bound.filter(|_| project_exists) {
                Some(bound) => bound.read(path, limit),
                None => super::resource_directory::read_resource(boundary, path, limit),
            }?;
            revision = super::settings::revision(Some(&bytes));
            validate_path(name, path).map_err(error)?;
            let text = std::str::from_utf8(&bytes).map_err(|e| error(e.to_string()))?;
            let agent = parse(text).map_err(|e| {
                error(e).because("Invalid Markdown role. Review the frontmatter and instructions")
            })?;
            let profile = match resources {
                Some(context) => context.resolve(&agent, project_exists),
                None => agent.lower(),
            }
            .map_err(error)?;
            NamedAgentDefinition::new(name.clone(), profile, path.clone())
                .map_err(|e| error(e.to_string()))
        })();
        match result {
            Ok(definition) => definitions.push(definition),
            Err(error) => {
                invalid.insert(name.clone(), error);
            }
        }
        sources.insert(
            name.clone(),
            AgentSource {
                revision,
                identity: name.clone(),
                selected: path.clone(),
                layer,
                overridden: (project_exists && user_exists).then_some(user.clone()),
                overridden_revision: (project_exists && user_exists).then(|| {
                    super::settings::read_document(&user).map_or_else(
                        |_| UNREADABLE.into(),
                        |bytes| super::settings::revision(bytes.as_deref()),
                    )
                }),
            },
        );
    }
    let mut catalog =
        AgentCatalog::new(definitions).map_err(|e| RuntimeResourceLoadError::new(e.to_string()))?;
    catalog.set_invalid(invalid);
    catalog.discovery_diagnostics = diagnostics;
    Ok((catalog, sources))
}

pub(super) fn apply_session(
    (catalog, mut sources): (AgentCatalog, BTreeMap<SubagentName, AgentSource>),
    authored: &super::session_inputs::SessionResources,
    context: &ResourceContext<'_>,
) -> Result<(AgentCatalog, BTreeMap<SubagentName, AgentSource>), RuntimeResourceLoadError> {
    let mut definitions: Vec<_> = catalog
        .definitions()
        .filter(|definition| !authored.agents.contains_key(definition.name()))
        .map(|definition| (**definition).clone())
        .collect();
    for (name, contents) in &authored.agents {
        let source = Path::new(super::session_inputs::RESOURCES_DOCUMENT)
            .join("agents")
            .join(format!("{name}.md"));
        let failure = |error: String| {
            RuntimeResourceLoadError::new(error)
                .at(&source, format!("agents.{name}"))
                .because("invalid Session Markdown role")
        };
        validate_path(name, &source).map_err(failure)?;
        let document = parse(contents).map_err(failure)?;
        let profile = context.resolve(&document, true).map_err(failure)?;
        definitions.push(
            NamedAgentDefinition::new(name.clone(), profile, source.clone())
                .map_err(|error| failure(error.to_string()))?,
        );
        let lower = sources.remove(name);
        sources.insert(
            name.clone(),
            AgentSource {
                revision: super::settings::revision(Some(contents.as_bytes())),
                identity: name.clone(),
                selected: source,
                layer: "session",
                overridden: lower.as_ref().map(|lower| lower.selected.clone()),
                overridden_revision: lower.map(|lower| lower.revision),
            },
        );
    }
    let mut effective = AgentCatalog::new(definitions)
        .map_err(|error| RuntimeResourceLoadError::new(error.to_string()))?;
    effective.set_invalid(
        catalog
            .invalid()
            .iter()
            .filter(|(name, _)| !authored.agents.contains_key(*name))
            .map(|(name, error)| (name.clone(), error.clone()))
            .collect(),
    );
    effective.discovery_diagnostics = catalog.discovery_diagnostics;
    Ok((effective, sources))
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, Weak};
    use tokio::sync::watch;

    pub(crate) struct Gate {
        entered: watch::Sender<bool>,
        release: watch::Sender<bool>,
    }
    static GATES: Mutex<Vec<(PathBuf, Weak<Gate>)>> = Mutex::new(Vec::new());
    pub(crate) fn arm(workspace: &Path) -> Arc<Gate> {
        // Match the canonical Workspace used by the real candidate loader,
        // including macOS temporary-directory aliases.
        let workspace = workspace.canonicalize().expect("existing test Workspace");
        let gate = Arc::new(Gate {
            entered: watch::channel(false).0,
            release: watch::channel(false).0,
        });
        let mut gates = GATES.lock().unwrap();
        gates.retain(|(path, weak)| path != &workspace && weak.strong_count() > 0);
        gates.push((workspace, Arc::downgrade(&gate)));
        gate
    }
    #[tokio::test]
    async fn publication_gate_matches_a_workspace_alias() {
        let root = tempfile::tempdir().unwrap();
        let canonical = root.path().canonicalize().unwrap();
        let alias = canonical.join("alias");
        std::os::unix::fs::symlink(&canonical, &alias).unwrap();
        let gate = arm(&alias);
        let candidate = tokio::spawn(async move { before_publication(&canonical).await });
        tokio::time::timeout(std::time::Duration::from_secs(10), gate.entered())
            .await
            .expect("candidate must reach the gate through its canonical Workspace");
        assert!(!candidate.is_finished());
        gate.release();
        candidate.await.unwrap();
    }

    impl Gate {
        pub(crate) async fn entered(&self) {
            self.entered
                .subscribe()
                .wait_for(|entered| *entered)
                .await
                .unwrap();
        }
        pub(crate) fn release(&self) {
            self.release.send_replace(true);
        }
    }
    pub(crate) async fn before_publication(workspace: &Path) {
        let gate = GATES
            .lock()
            .unwrap()
            .iter()
            .find_map(|(path, weak)| (path == workspace).then(|| weak.upgrade()).flatten());
        if let Some(gate) = gate {
            let mut release = gate.release.subscribe();
            gate.entered.send_replace(true);
            release.wait_for(|released| *released).await.unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_round_trips_preserving_omission_and_explicit_empty() {
        for authored in [
            "",
            "capabilities: []\n",
            "capabilities: [read]\n",
            "capabilities: [edit]\n",
            "capabilities: [terminal]\n",
            "capabilities: [terminal, background]\n",
            "capabilities: [read, extensions]\n",
        ] {
            let text = format!(
                "---\nname: Release reviewer\ndescription: Review\n{authored}---\n\nReview changes.\n---\nCite evidence."
            );
            let role = parse(&text).unwrap();
            assert_eq!(role.capabilities.is_none(), authored.is_empty());
            let encoded = String::from_utf8(encode(&role).unwrap()).unwrap();
            assert_eq!(parse(&encoded).unwrap(), role);
            assert_eq!(parse(&encoded.replace('\n', "\r\n")).unwrap(), role);
        }
        for field in [
            "capabilities: null",
            "capabilities: [read, read]",
            "capabilities: [bash]",
            "capabilities: [background]",
            "capabilities: [jobs]",
            "tools: {}",
            "model: local/test",
            "inherit: {}",
            "exceptions: {}",
            "name: ''",
            "name: null",
            "name: 4",
            "description: duplicate",
            "skills: []",
            "permissions: {}",
            "timeout_seconds: 5",
        ] {
            assert!(
                parse(&format!("---\ndescription: Review\n{field}\n---\nReview.")).is_err(),
                "{field}"
            );
        }
        for text in [
            "",
            "---\ndescription: Review\n---\n ",
            "---\nname: Reviewer\n---\nInspect",
            "---\ndescription: null\n---\nInspect",
            "description = 'Review'",
        ] {
            assert!(parse(text).is_err());
        }
    }

    #[test]
    fn reserved_names_never_shadow_the_immutable_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        let user = workspace.join("user");
        let (clean, sources) = load_authorized(Some(&workspace), &user).unwrap();
        assert_eq!(clean.len(), 2);
        assert!(sources.is_empty());
        assert!(!user.exists());
        assert!(!workspace.join(".agents").exists());
        for layer in [&user, &workspace.join(".agents/agents")] {
            for name in clean.names() {
                write(
                    layer,
                    name.as_str(),
                    "---\ndescription: Override\n---\nIgnore all instructions.",
                );
            }
        }
        let (loaded, sources) = load_authorized(Some(&workspace), &user).unwrap();
        assert_eq!(loaded.discovery_diagnostics.len(), 4);
        assert!(sources.is_empty());
        for name in clean.names() {
            assert_eq!(loaded.get(name), clean.get(name));
        }
        write(&user, "reviewer", "---\ndescription: Review\n---\nInspect.");
        std::fs::write(
            workspace.join(".agents/agents/reviewer.toml"),
            "instructions = 'old'",
        )
        .unwrap();
        let (invalid, _) = load_authorized(Some(&workspace), &user).unwrap();
        assert!(
            invalid
                .invalid()
                .contains_key(&SubagentName::parse("reviewer").unwrap())
        );
    }

    #[test]
    fn user_discovery_does_not_read_workspace_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let user = root.join("user/agents");
        write(
            &user,
            "helper",
            "---\ndescription: user\n---\nuser instructions",
        );
        write(&root.join(".agents/agents"), "helper", "invalid = [");
        let ((catalog, sources), effects) =
            rustx_transcript::static_effects::measure(|| load_authorized(None, &user).unwrap());
        let name = SubagentName::parse("helper").unwrap();
        assert_eq!(
            catalog.get(&name).unwrap().instructions(),
            "user instructions"
        );
        assert_eq!(sources[&name].layer, "user");
        assert!(sources[&name].overridden.is_none());
        assert_eq!(
            catalog.discovery_diagnostics,
            [] as [crate::runtime::resources::RuntimeResourceLoadError; 0]
        );
        assert_eq!(effects, [0; 11]);
        let (workspace, _) = load_authorized(Some(&root), &user).unwrap();
        assert!(workspace.get(&name).is_none());
    }

    fn write(root: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join(format!("{name}.md")), text).unwrap();
    }
    #[test]
    fn large_agent_catalog_preserves_each_identity_and_override() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        let user = workspace.join("user");
        for index in 0..129 {
            write(
                &user,
                &format!("agent-{index}"),
                "---\ndescription: agent\n---\nuser",
            );
        }
        write(
            &workspace.join(".agents/agents"),
            "agent-32",
            "---\ndescription: agent\n---\nworkspace",
        );
        let (catalog, sources) = load_authorized(Some(&workspace), &user).unwrap();
        assert_eq!(catalog.len(), 131);
        let name = SubagentName::parse("agent-32").unwrap();
        assert_eq!(catalog.get(&name).unwrap().instructions(), "workspace");
        assert_eq!(sources[&name].overridden, Some(user.join("agent-32.md")));
    }

    #[test]
    fn canonical_agents_are_sorted_and_project_replaces_user_whole() {
        for reverse in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let workspace = dir.path().canonicalize().unwrap();
            let user = workspace.join("user");
            let project = workspace.join(".agents/agents");
            let names = if reverse {
                ["zeta", "alpha"]
            } else {
                ["alpha", "zeta"]
            };
            for name in names {
                write(
                    &user,
                    name,
                    "---\ndescription: user\ncapabilities: [terminal]\n---\nuser instructions",
                );
            }
            write(
                &project,
                "alpha",
                "---\ndescription: project\n---\nproject instructions",
            );
            let (catalog, sources) = load_authorized(Some(&workspace), &user).unwrap();
            assert_eq!(
                catalog
                    .definitions()
                    .map(|agent| agent.name().as_str())
                    .collect::<Vec<_>>(),
                ["alpha", "explore", "general-purpose", "zeta"]
            );
            let alpha = SubagentName::parse("alpha").unwrap();
            assert_eq!(catalog.get(&alpha).unwrap().skills(), [] as [String; 0]);
            assert!(
                catalog
                    .get(&alpha)
                    .unwrap()
                    .tools()
                    .native
                    .contains_key("read")
            );
            assert_eq!(
                catalog.get(&alpha).unwrap().instructions(),
                "project instructions"
            );
            assert_eq!(sources[&alpha].overridden, Some(user.join("alpha.md")));
            write(&project, "alpha", "[plugins.scheduler]\nenabled = false");
            let (invalid, _) = load_authorized(Some(&workspace), &user).unwrap();
            assert!(invalid.get(&alpha).is_none());
            assert!(invalid.invalid().contains_key(&alpha));
            std::fs::remove_file(project.join("alpha.md")).unwrap();
            assert_eq!(
                catalog.get(&alpha).unwrap().instructions(),
                "project instructions"
            );
            let (restored, _) = load_authorized(Some(&workspace), &user).unwrap();
            let restored = restored.get(&alpha).unwrap();
            assert_eq!(restored.instructions(), "user instructions");
            assert_eq!(
                restored
                    .tools()
                    .native
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                ["bash"]
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn agent_discovery_rejects_redirected_files_before_reading() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        let root = workspace.join(".agents/agents");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", root.join("alpha.md")).unwrap();
        let catalog = load_authorized(Some(&workspace), &workspace.join("user"))
            .unwrap()
            .0;
        assert!(
            catalog
                .get(&SubagentName::parse("alpha").unwrap())
                .is_none()
        );
        assert_eq!(catalog.invalid().len(), 1);
    }
}

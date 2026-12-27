pub(crate) mod selection;
use super::config::NamedAgentProfileDocument;
use super::resource_directory::BoundDefinitions;
use crate::runtime::resources::RuntimeResourceLoadError;
use crate::runtime::subagent::{AgentCatalog, NamedAgentDefinition, SubagentName};
use selection::ResourceContext;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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

pub(crate) fn parse(text: &str) -> Result<NamedAgentProfileDocument, String> {
    if text.len() > 1024 * 1024 {
        return Err("Agent resource exceeds 1 MiB".into());
    }
    let document: NamedAgentProfileDocument = crate::toml_authoring::parse(text.as_bytes())?;
    document.validate_presentation()?;
    document.lower()?;
    Ok(document)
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
        None => super::resource_directory::files(boundary, root, "toml")?,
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
        result.insert(name, path);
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
    let mut invalid = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for (name, path) in &selected {
        let project_exists = projects.contains_key(name);
        let user_exists = users.contains_key(name);
        let user = user_root.join(format!("{name}.toml"));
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
            let text = std::str::from_utf8(&bytes).map_err(|e| error(e.to_string()))?;
            let agent = parse(text).map_err(|e| {
                error(e)
                    .because("canonical Agent TOML violates its strict typed authoring contract")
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
            .join(format!("{name}.toml"));
        let failure = |error: String| {
            RuntimeResourceLoadError::new(error)
                .at(&source, format!("agents.{name}"))
                .because("invalid Session Agent TOML")
        };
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
    fn named_agent_icon_round_trips_without_changing_runtime_profile() {
        let document =
            parse("icon = 'lucide:shield-check'\ndescription = 'Review changes'").unwrap();
        assert_eq!(document.icon.as_deref(), Some("lucide:shield-check"));
        let encoded = crate::toml_authoring::write(&document).unwrap();
        assert_eq!(parse(&encoded).unwrap(), document);
        let default = parse("description = 'Review changes'").unwrap();
        assert_eq!(default.lower().unwrap(), document.lower().unwrap());
        assert!(
            !crate::toml_authoring::write(&default)
                .unwrap()
                .contains("icon")
        );
        for icon in [
            "https://example.com/icon.svg",
            "lucide:-shield",
            "lucide:",
            "lucide:shield--check",
        ] {
            assert!(parse(&format!("icon = '{icon}'")).is_err());
        }
    }

    #[test]
    fn user_discovery_does_not_read_workspace_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let user = root.join("user/agents");
        write(
            &user,
            "helper",
            "description = 'user'\ninstructions = 'user instructions'",
        );
        write(&root.join(".agents/agents"), "helper", "invalid = [");
        let ((catalog, sources), effects) =
            super::super::static_effects::measure(|| load_authorized(None, &user).unwrap());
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
        std::fs::write(root.join(format!("{name}.toml")), text).unwrap();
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
                "description = 'agent'\ninstructions = 'user'",
            );
        }
        write(
            &workspace.join(".agents/agents"),
            "agent-32",
            "description = 'agent'\ninstructions = 'workspace'",
        );
        let (catalog, sources) = load_authorized(Some(&workspace), &user).unwrap();
        assert_eq!(catalog.len(), 129);
        let name = SubagentName::parse("agent-32").unwrap();
        assert_eq!(catalog.get(&name).unwrap().instructions(), "workspace");
        assert_eq!(sources[&name].overridden, Some(user.join("agent-32.toml")));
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
                    "description = 'user'\ninstructions = 'user instructions'\nskills = ['user-only']\n[tools.sources.docs]\nexposure = 'code_mode'\nselection = ['fetch']",
                );
            }
            write(
                &project,
                "alpha",
                "description = 'project'\ninstructions = 'project instructions'",
            );
            let (catalog, sources) = load_authorized(Some(&workspace), &user).unwrap();
            assert_eq!(
                catalog
                    .definitions()
                    .map(|agent| agent.name().as_str())
                    .collect::<Vec<_>>(),
                ["alpha", "zeta"]
            );
            let alpha = SubagentName::parse("alpha").unwrap();
            assert_eq!(catalog.get(&alpha).unwrap().skills(), [] as [String; 0]);
            assert!(catalog.get(&alpha).unwrap().profile().tools.is_empty());
            assert_eq!(
                catalog.get(&alpha).unwrap().instructions(),
                "project instructions"
            );
            assert_eq!(sources[&alpha].overridden, Some(user.join("alpha.toml")));
            write(&project, "alpha", "[plugins.scheduler]\nenabled = false");
            let (invalid, _) = load_authorized(Some(&workspace), &user).unwrap();
            assert!(invalid.get(&alpha).is_none());
            assert!(invalid.invalid().contains_key(&alpha));
            std::fs::remove_file(project.join("alpha.toml")).unwrap();
            assert_eq!(
                catalog.get(&alpha).unwrap().instructions(),
                "project instructions"
            );
            let (restored, _) = load_authorized(Some(&workspace), &user).unwrap();
            let restored = restored.get(&alpha).unwrap();
            assert_eq!(restored.instructions(), "user instructions");
            let (id, policy) = restored.profile().tools.sources.first_key_value().unwrap();
            assert_eq!(id.to_string(), "docs");
            assert_eq!(
                policy.exposure,
                crate::capabilities::selection::SourceExposure::CodeMode
            );
            assert_eq!(
                policy.selection,
                crate::capabilities::selection::SourceToolSelection::exact(vec!["fetch".into()])
                    .unwrap()
            );
        }
    }
    #[test]
    fn strict_toml_and_filename_identity_are_the_only_agent_reader() {
        for text in [
            "---\ndescription: old\n---\nbody",
            "[plugins.goal]\nenabled = false",
            "[plugins.scheduler]\nexposure = 'direct'",
            "[tools.derived]\nagents = 'direct'",
            "workflows = ['forbidden']",
            "[tools.native]\nsubagent = 'disabled'",
            "description = 'x'\ninstructions = 'x'\nname = 'other'",
            "description = 'x'\ninstructions = 'x'\nunknown = true",
        ] {
            assert!(parse(text).is_err());
        }
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        let root = workspace.join(".agents/agents");
        write(&root, "zeta", "broken");
        write(&root, "alpha", "broken");
        let first = load_authorized(Some(&workspace), &workspace.join("user"))
            .unwrap()
            .0
            .invalid()
            .clone();
        assert_eq!(
            first.keys().map(SubagentName::as_str).collect::<Vec<_>>(),
            ["alpha", "zeta"]
        );
        assert_eq!(
            first.values().next().unwrap().source_file,
            Some(root.join("alpha.toml"))
        );
        assert_eq!(
            first,
            *load_authorized(Some(&workspace), &workspace.join("user"))
                .unwrap()
                .0
                .invalid()
        );
    }
    #[test]
    fn named_profile_rejects_root_only_delegation_and_supplemental_files() {
        for (text, field) in [
            ("agents = ['reviewer']", "agents"),
            ("[agents_md]\nfiles = ['notes.md']", "files"),
        ] {
            let error = parse(text).unwrap_err();
            assert!(error.contains(field), "{error}");
        }
        assert!(
            !parse("[agents_md]\ninherit = false")
                .unwrap()
                .agents_md
                .inherit
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_discovery_rejects_redirected_files_before_reading() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        let root = workspace.join(".agents/agents");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", root.join("alpha.toml")).unwrap();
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

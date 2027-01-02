//! Inert MCP definitions. Identity shadowing precedes per-definition validation.
use super::authoring::McpAuthoring;
use super::configuration::Origin;
use crate::runtime::identity::McpServerId;
use crate::runtime::resources::RuntimeResourceLoadError;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub(crate) const WORKSPACE_DOCUMENT: &str = ".agents/mcp.toml";

#[derive(Debug, Clone, Default)]
pub(crate) struct McpCatalog {
    pub locations: BTreeMap<McpServerId, crate::runtime::resources::ResourceLocation>,
    pub invalid_scopes: Vec<RuntimeResourceLoadError>,
    pub revisions: BTreeMap<PathBuf, String>,
    pub definitions: BTreeMap<McpServerId, Result<McpAuthoring, RuntimeResourceLoadError>>,
    pub origins: BTreeMap<McpServerId, Origin>,
}

/// The strict editor schema; discovery validates each named unit independently.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpDocument {
    #[serde(default)]
    pub mcp_servers: BTreeMap<McpServerId, McpAuthoring>,
}

pub(crate) fn root_sources(
    servers: &crate::tools::mcp::McpServerBindings,
) -> BTreeMap<
    rustx_declarations::capabilities::source::ToolSourceId,
    rustx_declarations::capabilities::selection::SourcePolicyDocument,
> {
    use {
        rustx_declarations::capabilities::selection::{SourcePolicyDocument, SourceToolSelection},
        rustx_declarations::capabilities::source::ToolSourceId,
    };
    servers
        .iter()
        .filter_map(|(id, binding)| {
            if binding.paused {
                return None;
            }
            let selection = match &binding.selection {
                Some(names) => SourceToolSelection::exact(names.iter().cloned().collect()).ok()?,
                None => SourceToolSelection::All,
            };
            let mut policy = SourcePolicyDocument::direct(selection);
            policy.resources = Some(binding.resources);
            policy.restrict_to_code();
            Some((ToolSourceId::Mcp(id.clone()), policy))
        })
        .collect()
}

impl McpAuthoring {
    fn restrict(&mut self, restriction: &Self) {
        self.paused |= restriction.paused;
        self.resources &= restriction.resources;
        if let Some(names) = &restriction.selection {
            self.selection = Some(match &self.selection {
                Some(current) => current.intersection(names).cloned().collect(),
                None => names.clone(),
            });
        }
    }

    pub(super) fn validate(&self, id: &McpServerId) -> Result<(), String> {
        if self
            .selection
            .as_ref()
            .is_some_and(|names| names.iter().any(|name| name.trim().is_empty()))
        {
            return Err("MCP selection requires nonblank raw names".into());
        }
        if self.inherit {
            let restriction = Self {
                inherit: true,
                paused: self.paused,
                selection: self.selection.clone(),
                resources: self.resources,
                ..Default::default()
            };
            if *self != restriction || id.as_str().is_empty() {
                return Err("inherited MCP definitions may only restrict access".into());
            }
        } else {
            super::config::resolve_mcp_entry(id, &self.clone().resolve())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn parse_entries(
    path: &Path,
    bytes: &[u8],
) -> Result<
    BTreeMap<McpServerId, Result<McpAuthoring, RuntimeResourceLoadError>>,
    RuntimeResourceLoadError,
> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Raw {
        #[serde(default)]
        mcp_servers: BTreeMap<McpServerId, toml::Value>,
    }
    let raw: Raw = crate::toml_authoring::parse(bytes)
        .map_err(|e| RuntimeResourceLoadError::new(e).at(path, "mcp_servers"))?;
    Ok(raw
        .mcp_servers
        .into_iter()
        .map(|(id, value)| {
            let parsed: Result<McpAuthoring, _> = value.try_into();
            let result = parsed
                .map_err(|_| {
                    RuntimeResourceLoadError::new("invalid MCP definition")
                        .at(path, format!("mcp_servers.{id}"))
                })
                .and_then(|definition| {
                    definition.validate(&id).map_err(|e| {
                        RuntimeResourceLoadError::new(e).at(path, format!("mcp_servers.{id}"))
                    })?;
                    Ok(definition)
                });
            (id, result)
        })
        .collect())
}

fn resolve_stdio_paths(
    definition: &mut McpAuthoring,
    base: &Path,
    workspace: Option<&Path>,
) -> Result<(), &'static str> {
    let resolve = |path: &Path| -> Result<PathBuf, &'static str> {
        if path
            .to_str()
            .is_some_and(rustx_execution_protocol::mcp::foreign_stdio_path)
        {
            return Err("stdio path is not a Client path");
        }
        if path.is_absolute() {
            if path
                .components()
                .any(|part| !matches!(part, Component::RootDir | Component::Normal(_)))
            {
                return Err("stdio path is not a normalized Client path");
            }
            return Ok(path.to_path_buf());
        }
        let Some(workspace) = workspace else {
            return Err("relative stdio path has no authorized Client Workspace");
        };
        let mut resolved = base
            .strip_prefix(workspace)
            .map_err(|_| "stdio document is outside the authorized Client Workspace")?
            .to_path_buf();
        for component in path.components() {
            match component {
                Component::CurDir => (),
                Component::Normal(name) => resolved.push(name),
                Component::ParentDir if resolved.pop() => (),
                _ => return Err("relative stdio path leaves the authorized Client Workspace"),
            }
        }
        Ok(workspace.join(resolved))
    };
    if let Some(cwd) = &mut definition.cwd {
        *cwd = resolve(cwd)?;
    }
    if let Some(command) = &mut definition.command {
        if rustx_execution_protocol::mcp::foreign_stdio_path(command) {
            return Err("stdio command is not a Client path");
        }
        if command.contains('/') {
            *command = resolve(Path::new(command))?
                .into_os_string()
                .into_string()
                .map_err(|_| "stdio command requires a UTF-8 Client path")?;
        }
    }
    let program = definition.command.as_deref().unwrap_or_default();
    let replacements =
        rustx_execution_protocol::mcp::stdio_argument_paths(Path::new(program), &definition.args)
            .map(|arg| {
                let arg = arg.map_err(|_| "stdio interpreter script requires an explicit path")?;
                let resolved = resolve(Path::new(arg.value))?
                    .into_os_string()
                    .into_string()
                    .map_err(|_| "stdio argument requires a UTF-8 Client path")?;
                let value = if arg.prefix.is_empty() {
                    resolved
                } else {
                    format!("{}{resolved}", arg.prefix)
                };
                Ok((arg.index, value))
            })
            .collect::<Result<Vec<_>, &'static str>>()?;
    for (index, value) in replacements {
        definition.args[index] = value;
    }
    Ok(())
}

pub(crate) fn load(user_root: &Path, workspace: Option<&Path>) -> McpCatalog {
    load_with_workspace(Some(user_root), workspace, super::settings::read_document)
}

pub(super) fn load_with_workspace(
    user_root: Option<&Path>,
    workspace: Option<&Path>,
    read_workspace: impl FnOnce(&Path) -> Result<Option<Vec<u8>>, crate::session_view::types::ViewError>,
) -> McpCatalog {
    let mut catalog = McpCatalog::default();
    let mut read_workspace = Some(read_workspace);
    for (path, user) in user_root
        .into_iter()
        .map(|root| (root.join("mcp.toml"), true))
        .chain(workspace.map(|workspace| (workspace.join(WORKSPACE_DOCUMENT), false)))
    {
        let captured = if user {
            super::settings::read_document(&path)
        } else {
            read_workspace.take().expect("one Workspace document")(&path)
        }
        .map_err(|_| {
            RuntimeResourceLoadError::new("cannot read MCP definitions").at(&path, "mcp_servers")
        });
        catalog.revisions.insert(
            path.clone(),
            captured.as_ref().map_or_else(
                |_| "unreadable".into(),
                |bytes| super::settings::revision(bytes.as_deref()),
            ),
        );
        let parsed = captured.and_then(|bytes| match bytes {
            Some(bytes) => parse_entries(&path, &bytes),
            None => Ok(BTreeMap::new()),
        });
        let entries = match parsed {
            Ok(entries) => entries,
            Err(error) => {
                if !user {
                    catalog.invalidate_workspace(&path, &error);
                }
                catalog.invalid_scopes.push(error);
                continue;
            }
        };
        for (id, definition) in entries {
            if let Ok(restriction) = &definition
                && restriction.inherit
                && !user
                && let Some(Ok(personal)) = catalog.definitions.get_mut(&id)
            {
                personal.restrict(restriction);
                continue;
            }
            let shadowed = catalog.locations.remove(&id).map(|lower| lower.path);
            if shadowed.is_some() && !user {
                tracing::warn!(server = %id, "Workspace MCP definition overrides User definition");
            }
            catalog.locations.insert(
                id.clone(),
                crate::runtime::resources::ResourceLocation {
                    scope: if user {
                        crate::runtime::resources::SourceScope::User
                    } else {
                        crate::runtime::resources::SourceScope::Workspace
                    },
                    path: path.clone(),
                    shadowed,
                },
            );
            let base = path.parent().expect("resource parent").to_path_buf();
            let origin = if user {
                Origin::User {
                    document: path.clone(),
                    base: base.clone(),
                }
            } else {
                Origin::Workspace {
                    document: path.clone(),
                    base: base.clone(),
                }
            };
            let definition = definition.and_then(|mut definition| {
                if definition.inherit {
                    return Err(RuntimeResourceLoadError::new(
                        "missing inherited personal MCP service",
                    )
                    .at(&path, format!("mcp_servers.{id}")));
                }
                let client_workspace = if user { None } else { workspace };
                resolve_stdio_paths(&mut definition, &base, client_workspace).map_err(
                    |detail| {
                        RuntimeResourceLoadError::new(detail).at(&path, format!("mcp_servers.{id}"))
                    },
                )?;
                Ok(definition)
            });
            catalog.origins.insert(id.clone(), origin);
            catalog.definitions.insert(id, definition);
        }
    }
    catalog
}

impl McpCatalog {
    fn invalidate_workspace(&mut self, path: &Path, error: &RuntimeResourceLoadError) {
        for entry in self.definitions.values_mut() {
            *entry = Err(error.clone());
        }
        for origin in self.origins.values_mut() {
            *origin = Origin::Workspace {
                document: path.to_path_buf(),
                base: path.parent().unwrap().to_path_buf(),
            };
        }
        for location in self.locations.values_mut() {
            location.shadowed = Some(location.path.clone());
            location.path = path.to_path_buf();
            location.scope = crate::runtime::resources::SourceScope::Workspace;
        }
    }

    pub(super) fn apply_session(
        &mut self,
        authored: &super::session_inputs::SessionResources,
        workspace: &Path,
    ) -> Result<(), RuntimeResourceLoadError> {
        use crate::runtime::resources::{ResourceLocation, SourceScope};
        let document = PathBuf::from(super::session_inputs::RESOURCES_DOCUMENT);
        for (id, contents) in &authored.mcp {
            let field = format!("mcp_servers.{id}");
            let fail = |detail: String| {
                RuntimeResourceLoadError::new(detail)
                    .at(&document, &field)
                    .because("invalid Session MCP definition")
            };
            let mut definition: McpAuthoring =
                crate::toml_authoring::parse(contents.as_bytes()).map_err(fail)?;
            super::config::resolve_mcp_entry(id, &definition.clone().resolve())
                .map_err(|error| fail(error.to_string()))?;
            resolve_stdio_paths(&mut definition, workspace, Some(workspace))
                .map_err(|detail| fail(detail.to_owned()))?;
            let shadowed = self.locations.remove(id).map(|lower| lower.path);
            self.locations.insert(
                id.clone(),
                ResourceLocation {
                    scope: SourceScope::Session,
                    path: document.clone(),
                    shadowed,
                },
            );
            self.origins.insert(
                id.clone(),
                Origin::Session {
                    document: document.clone(),
                    base: workspace.to_path_buf(),
                },
            );
            self.definitions.insert(id.clone(), Ok(definition));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn test_catalog(count: usize) -> String {
    use std::fmt::Write as _;
    let mut source = String::new();
    for i in 0..count {
        writeln!(
            source,
            "[mcp_servers.s{i}]\nurl = 'https://example.invalid/{i}'"
        )
        .unwrap();
    }
    source
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inert_mcp_definitions_resolve_across_former_catalog_boundaries() {
        let source = test_catalog(257);
        let entries = parse_entries(Path::new("mcp.toml"), source.as_bytes()).unwrap();
        let documents = entries
            .into_iter()
            .map(|(id, entry)| (id, entry.unwrap().resolve()))
            .collect();
        let bindings = crate::local_runtime::config::resolve_mcp_bindings(&documents).unwrap();
        assert_eq!(bindings.len(), 257);
        assert!(bindings.contains_key(&McpServerId::new("s256")));
    }

    #[test]
    fn shell_options_and_url_inputs_keep_their_argument_roles() {
        let workspace = Path::new("/work/project");
        let catalog = load_with_workspace(None, Some(workspace), |_| {
            Ok(Some(
                br#"
[mcp_servers.shell]
command = "bash"
args = ["-O", "extglob", "./server.sh"]
[mcp_servers.python]
command = "python3"
args = ["--check-hash-based-pycs", "always", "./server.py"]
[mcp_servers.feed]
command = "feed"
args = ["--config=production", "--input", "production", "--input", "./data.json", "--input=https://example.test/two"]
"#
                .to_vec(),
            ))
        });
        let args = |name| {
            &catalog.definitions[&McpServerId::new(name)]
                .as_ref()
                .unwrap()
                .args
        };
        assert_eq!(
            args("shell"),
            &["-O", "extglob", "/work/project/.agents/server.sh"]
        );
        assert_eq!(
            args("python"),
            &[
                "--check-hash-based-pycs",
                "always",
                "/work/project/.agents/server.py"
            ]
        );
        assert_eq!(
            args("feed"),
            &[
                "--config=production",
                "--input",
                "production",
                "--input",
                "/work/project/.agents/data.json",
                "--input=https://example.test/two"
            ]
        );
    }

    #[test]
    fn node_optional_env_paths_resolve_with_the_required_script() {
        let workspace = Path::new("/work/project");
        for (args, expected) in [
            (
                vec![
                    "--env-file",
                    "./base.env",
                    "--env-file-if-exists=./missing/file",
                    "./server.js",
                ],
                vec![
                    "--env-file",
                    "/work/project/base.env",
                    "--env-file-if-exists=/work/project/missing/file",
                    "/work/project/server.js",
                ],
            ),
            (
                vec!["--env-file-if-exists", "./missing/file", "./server.js"],
                vec![
                    "--env-file-if-exists",
                    "/work/project/missing/file",
                    "/work/project/server.js",
                ],
            ),
            (
                vec!["--env-file-if-exists=./missing/file", "./server.js"],
                vec![
                    "--env-file-if-exists=/work/project/missing/file",
                    "/work/project/server.js",
                ],
            ),
        ] {
            let mut definition: McpAuthoring = toml::from_str("command = 'node'").unwrap();
            definition.args = args.into_iter().map(str::to_owned).collect();
            resolve_stdio_paths(&mut definition, workspace, Some(workspace)).unwrap();
            assert_eq!(definition.args, expected);
        }
    }

    #[test]
    fn unqualified_interpreter_scripts_are_refused_before_resolution() {
        let workspace = Path::new("/work/project");
        for args in [
            vec!["server.py"],
            vec!["--", "server.py"],
            vec!["-W", "ignore", "server.py"],
        ] {
            let mut definition: McpAuthoring = toml::from_str("command = 'python3'").unwrap();
            definition.args = args.into_iter().map(str::to_owned).collect();
            assert_eq!(
                resolve_stdio_paths(&mut definition, workspace, Some(workspace)),
                Err("stdio interpreter script requires an explicit path")
            );
        }
        let mut ambiguous: McpAuthoring = toml::from_str("command = 'python3'").unwrap();
        ambiguous.args = vec!["--unknown".into(), "opaque".into(), "server.py".into()];
        let original = ambiguous.args.clone();
        resolve_stdio_paths(&mut ambiguous, workspace, Some(workspace)).unwrap();
        assert_eq!(ambiguous.args, original);
    }

    #[test]
    fn relative_stdio_paths_stay_with_their_client_workspace() {
        let workspace = Path::new("/logical/client");
        let user = Path::new("/unrelated/user");
        let catalog = load_with_workspace(None, Some(workspace), |document| {
            assert_eq!(document, workspace.join(".agents/mcp.toml"));
            Ok(Some(
                br#"
[mcp_servers.allowed]
command = "../fixture-server"
cwd = ".."
args = ["../fixture.py", "server.py", "./dir/my tool.py", "--config=../settings.toml", "--flag", "https://example.com/a"]
[mcp_servers.unavailable]
command = "../../unexpected-server"
[mcp_servers.system]
command = "/bin/sh"
[mcp_servers.from_path]
command = "fixture-server"
"#
                .to_vec(),
            ))
        });
        let definition = |id: &str| catalog.definitions.get(&McpServerId::new(id)).unwrap();
        let allowed = definition("allowed").as_ref().unwrap();
        assert_eq!(
            allowed.command.as_deref(),
            Some("/logical/client/fixture-server")
        );
        assert_eq!(allowed.cwd.as_deref(), Some(workspace));
        assert_eq!(
            allowed.args,
            [
                "/logical/client/fixture.py",
                "server.py",
                "/logical/client/.agents/dir/my tool.py",
                "--config=/logical/client/settings.toml",
                "--flag",
                "https://example.com/a"
            ]
        );
        assert!(definition("unavailable").is_err());
        assert_eq!(
            definition("system").as_ref().unwrap().command.as_deref(),
            Some("/bin/sh")
        );
        assert_eq!(
            definition("from_path").as_ref().unwrap().command.as_deref(),
            Some("fixture-server")
        );
        let mut local = allowed.clone();
        local.command = Some("./tool".into());
        assert!(resolve_stdio_paths(&mut local, user, Some(workspace)).is_err());
        assert!(resolve_stdio_paths(&mut local, user, None).is_err());

        let mut script = allowed.clone();
        script.command = Some("/bin/sh".into());
        script.args = vec!["-c".into(), "printf 'x/y'".into()];
        resolve_stdio_paths(&mut script, user, None).unwrap();
        assert_eq!(script.args, ["-c", "printf 'x/y'"]);
        for command in ["/bin/sh", "/usr/bin/env"] {
            for flag in ["-lc", "-ic"] {
                let mut script = allowed.clone();
                script.command = Some(command.into());
                script.cwd = None;
                script.args = if command.ends_with("env") {
                    vec!["bash".into(), flag.into(), "exec /some/server.py".into()]
                } else {
                    vec![flag.into(), "exec /some/server.py".into()]
                };
                let expected = script.args.clone();
                resolve_stdio_paths(&mut script, user, None).unwrap();
                assert_eq!(script.args, expected);
            }
        }
        let mut escaped = allowed.clone();
        escaped.args = vec!["--config=../../outside.toml".into()];
        assert!(
            resolve_stdio_paths(
                &mut escaped,
                workspace.join(".agents").as_path(),
                Some(workspace)
            )
            .is_err()
        );
        let mut host_relative = allowed.clone();
        host_relative.command = Some("python3".into());
        host_relative.cwd = None;
        host_relative.args = vec!["./server.py".into()];
        assert!(resolve_stdio_paths(&mut host_relative, user, None).is_err());
        host_relative.command = Some(r"C:\host\server.exe".into());
        host_relative.args.clear();
        assert!(resolve_stdio_paths(&mut host_relative, user, Some(workspace)).is_err());
    }

    #[test]
    fn user_stdio_preserves_node_specifiers_and_dotted_options_without_workspace() {
        let mut node: McpAuthoring = toml::from_str(
            r#"
command = "node"
args = ["--require", "dotenv/config", "/bin/server.js", "--model=gpt-4.1-mini", "--config=production", "--input", "production"]
"#,
        )
        .unwrap();
        let expected = node.args.clone();
        resolve_stdio_paths(&mut node, Path::new("/unrelated/user"), None).unwrap();
        assert_eq!(node.args, expected);
    }

    #[test]
    fn workspace_can_restrict_pause_and_restore_an_inherited_service() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user");
        let root = dir.path().join("workspace");
        let path = root.join(WORKSPACE_DOCUMENT);
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            user.join("mcp.toml"),
            "[mcp_servers.docs]\nurl='https://user.example/mcp'\nselection=['read','write']\nresources=true",
        ).unwrap();
        let id = McpServerId::new("docs");
        let source = rustx_declarations::capabilities::source::ToolSourceId::Mcp(id.clone());
        let capture = || {
            let catalog = load(&user, Some(&root));
            assert!(matches!(catalog.origins[&id], Origin::User { .. }));
            let docs = [(
                id.clone(),
                catalog.definitions[&id].clone().unwrap().resolve(),
            )]
            .into();
            let bindings = super::super::config::resolve_mcp_bindings(&docs).unwrap();
            root_sources(&bindings).remove(&source)
        };
        let overlay = |settings: &str| {
            std::fs::write(
                &path,
                format!("[mcp_servers.docs]\ninherit=true\n{settings}"),
            )
            .unwrap();
        };
        let original = capture().unwrap();
        assert!(original.allows_resources());
        overlay("selection=['read','extra']");
        let limited = capture().unwrap();
        assert!(limited.selection.contains("read"));
        assert!(!limited.selection.contains("write"));
        assert!(!limited.selection.contains("extra"));
        assert!(!limited.allows_resources());
        overlay("selection=[]\nresources=true");
        let resources = capture().unwrap();
        assert!(!resources.selection.contains("read"));
        assert!(resources.allows_resources());
        overlay("paused=true");
        assert!(capture().is_none());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(capture().unwrap(), original);
        overlay("url='https://other.example/mcp'");
        assert!(load(&user, Some(&root)).definitions[&id].is_err());
    }

    #[test]
    fn user_discovery_does_not_read_workspace_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let user = root.join("user");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(root.join(".agents")).unwrap();
        std::fs::write(
            user.join("mcp.toml"),
            "[mcp_servers.docs]\nurl = 'https://user.example/mcp'",
        )
        .unwrap();
        std::fs::write(root.join(".agents/mcp.toml"), "invalid = [").unwrap();
        let (catalog, effects) = rustx_transcript::static_effects::measure(|| load(&user, None));
        let id = McpServerId::new("docs");
        assert!(catalog.definitions[&id].is_ok());
        assert_eq!(
            catalog.invalid_scopes,
            [] as [crate::runtime::resources::RuntimeResourceLoadError; 0]
        );
        assert_eq!(catalog.revisions.len(), 1);
        assert!(matches!(catalog.origins[&id], Origin::User { .. }));
        assert_eq!(effects, [0; 11]);
        assert!(load(&user, Some(&root)).definitions[&id].is_err());
    }
}

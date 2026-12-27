use super::resource_directory::BoundDefinitions;
use crate::runtime::resources::RuntimeResourceLoadError;
use crate::runtime::resources::SourceScope;
use crate::runtime::workflow::{
    WorkflowCatalog, WorkflowCompileError, WorkflowDefinition, WorkflowId, WorkflowPolicy,
    WorkflowProgram,
};
use crate::workflow_file::{MAX_WORKFLOW_FILE_BYTES, WorkflowFileDocument};
use std::path::Path;

pub(crate) fn load(
    workspace: Option<&Path>,
    user_root: &Path,
) -> Result<WorkflowCatalog, RuntimeResourceLoadError> {
    load_sources(workspace, user_root, None)
}

pub(super) fn load_sources(
    workspace: Option<&Path>,
    user_root: &Path,
    bound: Option<&BoundDefinitions<'_>>,
) -> Result<WorkflowCatalog, RuntimeResourceLoadError> {
    WorkflowCache::default().load(workspace, user_root, bound)
}

// Keep only the last discovery, before session overlays, plugins or admission.
// Each read still enumerates and hashes the current authorized files.
#[derive(Clone, Debug, Default)]
pub(super) struct WorkflowCache(std::sync::Arc<std::sync::Mutex<Option<WorkflowCatalog>>>);

impl WorkflowCache {
    pub(super) fn load(
        &self,
        workspace: Option<&Path>,
        user_root: &Path,
        bound: Option<&BoundDefinitions<'_>>,
    ) -> Result<WorkflowCatalog, RuntimeResourceLoadError> {
        load_sources_with_policy(workspace, user_root, bound, WorkflowPolicy::default(), self)
    }
}

#[allow(clippy::too_many_lines)]
fn load_sources_with_policy(
    workspace: Option<&Path>,
    user_root: &Path,
    bound: Option<&BoundDefinitions<'_>>,
    policy: WorkflowPolicy,
    cache: &WorkflowCache,
) -> Result<WorkflowCatalog, RuntimeResourceLoadError> {
    let previous = cache.0.lock().expect("workflow cache").clone();
    let mut programs = Vec::new();
    let mut diagnostics = Vec::new();
    let mut candidates = std::collections::BTreeMap::new();
    let mut locations = std::collections::BTreeMap::new();
    for (boundary, root, scope) in
        std::iter::once((user_root, user_root.join("workflows"), SourceScope::User)).chain(
            workspace.map(|workspace| {
                (
                    workspace,
                    workspace.join(".agents/workflows"),
                    SourceScope::Workspace,
                )
            }),
        )
    {
        let bound = bound.filter(|_| scope == SourceScope::Workspace);
        let paths = match bound.map_or_else(
            || super::resource_directory::files(boundary, &root, "yaml"),
            |bound| bound.files(&root),
        ) {
            Ok(paths) => paths,
            Err(error) => {
                candidates.clear();
                locations.clear();
                diagnostics.push(error);
                continue;
            }
        };
        for path in paths.iter() {
            let path = match path {
                Ok(path) => path,
                Err(e) => {
                    locations.clear();
                    diagnostics
                        .push(RuntimeResourceLoadError::new(e.to_string()).at(&root, "resources"));
                    break;
                }
            };
            let id = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| crate::runtime::workflow::WorkflowId::parse(name).ok());
            let Some(id) = id else {
                diagnostics.push(
                    RuntimeResourceLoadError::new("invalid Workflow filename identity")
                        .at(&path, "workflows"),
                );
                continue;
            };
            let shadowed = locations
                .remove(&id)
                .map(|lower: crate::runtime::resources::ResourceLocation| lower.path);
            locations.insert(
                id.clone(),
                crate::runtime::resources::ResourceLocation {
                    scope,
                    path: path.clone(),
                    shadowed,
                },
            );
            candidates.insert(id, (path, boundary.to_path_buf(), bound));
        }
    }
    let mut invalid_revisions = std::collections::BTreeMap::new();
    let mut invalid = std::collections::BTreeMap::new();
    let mut presentation = std::collections::BTreeMap::new();

    for (id, (path, boundary, bound)) in candidates {
        let limit = MAX_WORKFLOW_FILE_BYTES as u64;
        let mut revision = None;
        let result = match bound {
            Some(bound) => bound.read(&path, limit),
            None => super::resource_directory::read_resource(&boundary, &path, limit),
        }
        .and_then(|bytes| {
            let source_revision = super::settings::revision(Some(&bytes));
            revision = Some(source_revision.clone());
            if let Some(catalog) = &previous
                && let Some(program) = catalog.get(&id)
                && program.policy() == policy
                && program.run_snapshot().source_revision == source_revision
                && !catalog.presentation_diagnostics.contains_key(&id)
            {
                return Ok(program.as_ref().clone());
            }
            let document = parse_source(&id, &path, &bytes)?;
            let warnings: Vec<_> = document
                .presentation_diagnostics(&crate::runtime::workflow::authoring::declared_output)
                .into_iter()
                .map(|diagnostic| {
                    let mut error = RuntimeResourceLoadError::new(diagnostic.reason)
                        .at(&path, diagnostic.path)
                        .because(
                            "presentation target no longer exists; authored content is retained",
                        );
                    error.inspection.category = Some("workflow_presentation");
                    error
                })
                .collect();
            if !warnings.is_empty() {
                presentation.insert(id.clone(), warnings);
            }
            compile_document(&id, &path, source_revision, document, policy)
        });
        match result {
            Ok(program) => programs.push(program),
            Err(error) => {
                if let Some(revision) = revision {
                    invalid_revisions.insert(id.clone(), revision);
                }
                invalid.insert(id, error);
            }
        }
    }
    let mut catalog = WorkflowCatalog::with_policy(programs, policy).map_err(|error| {
        RuntimeResourceLoadError::new(format!("cannot admit Workflow catalog: {error}"))
    })?;
    catalog.set_invalid(invalid);
    catalog.invalid_revisions = invalid_revisions;
    catalog.locations = locations;
    catalog.discovery_diagnostics = diagnostics;
    catalog.presentation_diagnostics = presentation;
    *cache.0.lock().expect("workflow cache") = Some(catalog.clone());
    Ok(catalog)
}

pub(super) fn selection_unchanged(
    catalog: &WorkflowCatalog,
    selected: &[WorkflowId],
    endpoint: &super::session_runtime_manager::LocalExecutionEndpoint,
    user_root: &Path,
) -> bool {
    selection_matches(catalog, selected, user_root, |relative| {
        endpoint
            .workspace_document_with_limit(relative, MAX_WORKFLOW_FILE_BYTES as u64)
            .map(|snapshot| snapshot.document.map(|(bytes, _)| bytes))
    })
}

fn selection_matches(
    catalog: &WorkflowCatalog,
    selected: &[WorkflowId],
    user_root: &Path,
    mut workspace: impl FnMut(&Path) -> std::io::Result<Option<Vec<u8>>>,
) -> bool {
    selected.iter().all(|id| {
        let relative = format!(".agents/workflows/{id}.yaml");
        let Some(location) = catalog.locations.get(id) else {
            let path = user_root.join("workflows").join(format!("{id}.yaml"));
            return matches!(workspace(Path::new(&relative)), Ok(None))
                && crate::runtime::resources::validate_project_resource_path(user_root, &path)
                    .is_ok()
                && std::fs::symlink_metadata(path)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        };
        if location.scope == SourceScope::Session {
            return true;
        }
        let expected = catalog
            .get(id)
            .map(|program| program.run_snapshot().source_revision.clone())
            .or_else(|| catalog.invalid_revisions.get(id).cloned());
        let bytes = match (location.scope, workspace(Path::new(&relative))) {
            (SourceScope::Workspace, Ok(Some(bytes))) => bytes,
            (SourceScope::User, Ok(None)) => {
                let Ok(bytes) = super::resource_directory::read_resource(
                    user_root,
                    &location.path,
                    MAX_WORKFLOW_FILE_BYTES as u64,
                ) else {
                    return false;
                };
                bytes
            }
            _ => return false,
        };
        expected.is_some_and(|revision| super::settings::revision(Some(&bytes)) == revision)
    })
}

pub(super) fn apply_session(
    catalog: WorkflowCatalog,
    authored: &super::session_inputs::SessionResources,
) -> Result<WorkflowCatalog, RuntimeResourceLoadError> {
    use crate::runtime::resources::ResourceLocation;
    let mut programs = catalog
        .entries()
        .iter()
        .filter(|(id, _)| !authored.workflows.contains_key(*id))
        .map(|(_, entry)| (*entry.source).clone())
        .collect::<Vec<_>>();
    let mut locations = catalog.locations.clone();
    for (id, contents) in &authored.workflows {
        let path = Path::new(super::session_inputs::RESOURCES_DOCUMENT)
            .join("workflows")
            .join(format!("{id}.yaml"));
        let revision = super::settings::revision(Some(contents.as_bytes()));
        let parsed = parse_source(id, &path, contents.as_bytes())?;
        programs.push(compile_document(
            id,
            &path,
            revision,
            parsed,
            catalog.deployment_policy(),
        )?);
        let shadowed = locations.remove(id).map(|lower| lower.path);
        locations.insert(
            id.clone(),
            ResourceLocation {
                scope: SourceScope::Session,
                path,
                shadowed,
            },
        );
    }
    let mut effective = WorkflowCatalog::with_policy(programs, catalog.deployment_policy())
        .map_err(|error| RuntimeResourceLoadError::new(error.to_string()))?;
    effective.set_invalid(
        catalog
            .invalid()
            .iter()
            .filter(|(id, _)| !authored.workflows.contains_key(*id))
            .map(|(id, error)| (id.clone(), error.clone()))
            .collect(),
    );
    effective.invalid_revisions = catalog.invalid_revisions;
    effective.locations = locations;
    effective.discovery_diagnostics = catalog.discovery_diagnostics;
    effective.presentation_diagnostics = catalog
        .presentation_diagnostics
        .into_iter()
        .filter(|(id, _)| !authored.workflows.contains_key(id))
        .collect();
    Ok(effective)
}

pub(crate) fn parse_source(
    id: &WorkflowId,
    path: &Path,
    bytes: &[u8],
) -> Result<WorkflowFileDocument, RuntimeResourceLoadError> {
    if bytes.len() > MAX_WORKFLOW_FILE_BYTES {
        return Err(RuntimeResourceLoadError::new(format!(
            "workflow {id} at {} exceeds the {MAX_WORKFLOW_FILE_BYTES}-byte bound",
            path.display()
        ))
        .at(path, format!("workflows.{id}")));
    }
    let yaml_error = |error: serde_path_to_error::Error<serde_yaml_ng::Error>| {
        let mut failure = RuntimeResourceLoadError::new(format!(
            "cannot deserialize discovered workflow {id} at {}: {error}",
            path.display()
        ))
        .at(path, safe_parser_path(error.path()))
        .because("invalid Workflow YAML syntax, shape, duplicate key, or unknown field");
        if let Some(location) = error.inner().location() {
            failure.inspection.line = Some(location.line());
            failure.inspection.column = Some(location.column());
        }
        failure.inspection.category = Some(if error.path().to_string().starts_with("editor") {
            "workflow_presentation"
        } else {
            "workflow_language"
        });
        failure.inspection.correction = Some(
            "correct this YAML using schemas/workflow.schema.json; fields and mapping keys must be unique",
        );
        failure
    };
    let decode = || serde_yaml_ng::Deserializer::from_slice(bytes);
    let _: rustx_workflow::workflow_file::YamlExpansion =
        serde_path_to_error::deserialize(decode()).map_err(yaml_error)?;
    let document: WorkflowFileDocument =
        serde_path_to_error::deserialize(decode()).map_err(yaml_error)?;
    let mut track = serde_path_to_error::Track::new();
    document
        .check_seconds(serde_path_to_error::Deserializer::new(decode(), &mut track))
        .map_err(|error| {
            yaml_error(serde_path_to_error::Error::new(track.path(), error))
                .because("duration must be exactly representable with millisecond precision")
        })?;
    document.validate().map_err(|error| {
        let mut failure = RuntimeResourceLoadError::new(error.reason.clone())
            .at(path, error.path)
            .because("invalid Workflow file or presentation metadata");
        failure.inspection.category = Some(if error.category == "file_size" {
            "workflow_file"
        } else {
            "workflow_presentation"
        });
        failure
    })?;
    Ok(document)
}

pub(super) fn compile_definition(
    id: &WorkflowId,
    path: &Path,
    definition: WorkflowDefinition,
) -> Result<WorkflowProgram, RuntimeResourceLoadError> {
    map_compile_error(id, path, WorkflowProgram::compile(id.clone(), definition))
}

pub(super) fn compile_document(
    id: &WorkflowId,
    path: &Path,
    source_revision: String,
    document: WorkflowFileDocument,
    policy: WorkflowPolicy,
) -> Result<WorkflowProgram, RuntimeResourceLoadError> {
    map_compile_error(
        id,
        path,
        WorkflowProgram::compile_document_with_policy(
            id.clone(),
            source_revision,
            document,
            policy,
        ),
    )
}

fn map_compile_error(
    id: &WorkflowId,
    path: &Path,
    result: Result<WorkflowProgram, WorkflowCompileError>,
) -> Result<WorkflowProgram, RuntimeResourceLoadError> {
    result.map_err(|error| {
        let mut failure = RuntimeResourceLoadError::new(format!(
            "cannot compile discovered workflow {id} at {}: {error}",
            path.display()
        ))
        .at(path, error.path())
        .because(match error.cause() {
            WorkflowCompileError::Capacity(_) => "Workflow exceeds this deployment's compiler capacity",
            WorkflowCompileError::InvalidReference(_) => {
                "binding cannot resolve in this lexical scope on every incoming control path"
            }
            WorkflowCompileError::IncompatibleReference(_) => {
                "binding type does not satisfy the declared destination schema"
            }
            WorkflowCompileError::InvalidSchema(_) => {
                "schema violates the closed Workflow schema contract"
            }
            _ => "Workflow graph, control structure, or configured bound is invalid",
        });
        failure.inspection.category = Some(if matches!(error.cause(), WorkflowCompileError::Capacity(_)) { "workflow_capacity" } else { "workflow_language" });
        failure.inspection.correction = Some(match error.cause() {
            WorkflowCompileError::Capacity(_) => "reduce graph or proof complexity, or ask the deployment owner to review compiler capacity",
            WorkflowCompileError::InvalidReference(_) => {
                "bind args or earlier values guaranteed on every incoming path; nested blocks only see their explicitly projected input"
            }
            WorkflowCompileError::IncompatibleReference(_) => {
                "make the binding type, required fields and finite values satisfy the destination schema"
            }
            WorkflowCompileError::InvalidSchema(_) => {
                "use only the closed Workflow schema vocabulary: type, properties, required, additionalProperties, items, const, enum, string maxLength, and bounded description and default annotations"
            }
            _ => {
                "use existing node ids and deterministic control ports; end every path with Return and respect the reported configured/native bound"
            }
        });
        if !matches!(error.cause(), WorkflowCompileError::InvalidSchema(_)) {
            failure.inspection.detail = Some(format!(
                "{}: {}",
                failure.diagnostic_reason.unwrap_or("invalid Workflow"),
                error.cause()
            ));
        }
        failure
    })
}

fn safe_parser_path(path: &serde_path_to_error::Path) -> String {
    fn fields(schema: &serde_json::Value, names: &mut std::collections::BTreeSet<String>) {
        match schema {
            serde_json::Value::Object(object) => {
                if let Some(properties) = object
                    .get("properties")
                    .and_then(serde_json::Value::as_object)
                {
                    names.extend(properties.keys().cloned());
                }
                for value in object.values() {
                    fields(value, names);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    fields(value, names);
                }
            }
            _ => {}
        }
    }
    let schema = serde_json::to_value(schemars::schema_for!(WorkflowFileDocument))
        .expect("native schema serializes");
    let mut names = std::collections::BTreeSet::new();
    fields(&schema, &mut names);
    let segments: Vec<_> = path.iter().collect();
    let mut output = String::new();
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 && !matches!(segment, serde_path_to_error::Segment::Seq { .. }) {
            output.push('.');
        }
        if index + 1 == segments.len()
            && matches!(segment, serde_path_to_error::Segment::Map { key } if !names.contains(key))
        {
            output.push_str("<redacted_field>");
        } else {
            output.push_str(&segment.to_string());
        }
    }
    if output.is_empty() {
        "$".into()
    } else {
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PROGRAM: &str = "description: Return a literal\nblock:\n  input: {type: object, properties: {}, additionalProperties: false}\n  edges:\n  - from: workflow_start\n    to: done\n  nodes:\n    workflow_start:\n      type: start\n    done:\n      type: return\n      outputs: []\n";
    #[test]
    fn fixed_bash_lossy_yaml_reports_the_timeout_path() {
        let yaml = b"description: test
block:
  nodes:
    shell:
      type: tool
      arguments: {type: literal, value: {command: echo, timeout_seconds: 0.00099999999999999999}}
      selector: {origin: builtin, name: bash}
      result: {type: text}
  edges: []
";
        let error = parse_source(
            &WorkflowId::parse("probe").unwrap(),
            Path::new("probe.yaml"),
            yaml,
        )
        .unwrap_err();
        assert_eq!(
            error.field_path.as_deref(),
            Some("block.nodes.shell.arguments.value.timeout_seconds")
        );
    }

    #[test]
    fn membership_checks_only_selected_sources_and_rejects_changed_winners() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let user = root.join("user");
        let workflows = user.join("workflows");
        std::fs::create_dir_all(&workflows).unwrap();
        for index in 0..100 {
            std::fs::write(workflows.join(format!("task{index}.yaml")), PROGRAM).unwrap();
        }
        let selected = [WorkflowId::parse("task7").unwrap()];
        let path = workflows.join("task7.yaml");
        let catalog = load(None, &user).unwrap();
        assert_eq!(catalog.entries().len(), 100);
        let (unchanged, reads) = rustx_bounded_file::recording_reads(|| {
            selection_matches(&catalog, &selected, &user, |relative| {
                assert_eq!(relative, Path::new(".agents/workflows/task7.yaml"));
                Ok(None)
            })
        });
        assert!(unchanged);
        assert_eq!(reads, [path.clone()].into());
        assert!(selection_matches(&catalog, &[], &user, |_| panic!(
            "disabled"
        )));
        assert!(!selection_matches(&catalog, &selected, &user, |_| Ok(
            Some(PROGRAM.as_bytes().to_vec())
        )));
        std::fs::write(&path, format!("{PROGRAM}# edited\n")).unwrap();
        assert!(!selection_matches(&catalog, &selected, &user, |_| Ok(None)));

        let workspace = root.join(".agents/workflows");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("task7.yaml"), PROGRAM).unwrap();
        let shadow = load(Some(&root), &user).unwrap();
        assert!(selection_matches(&shadow, &selected, &user, |_| Ok(Some(
            PROGRAM.as_bytes().to_vec()
        ))));
        assert!(!selection_matches(&shadow, &selected, &user, |_| Ok(None)));
        assert!(!selection_matches(&shadow, &selected, &user, |_| Ok(Some(
            vec![]
        ))));
        assert!(!selection_matches(&shadow, &selected, &user, |_| Err(
            std::io::ErrorKind::NotConnected.into()
        )));
    }

    #[test]
    fn unchanged_missing_and_invalid_selections_do_not_invalidate_the_catalog() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workflows = root.join("workflows");
        std::fs::create_dir(&workflows).unwrap();
        let invalid = workflows.join("broken.yaml");
        std::fs::write(&invalid, "not a workflow").unwrap();
        let catalog = load(None, &root).unwrap();
        let selected = ["missing", "broken"].map(|name| WorkflowId::parse(name).unwrap());
        let unchanged = || selection_matches(&catalog, &selected, &root, |_| Ok(None));
        assert!(unchanged());
        std::fs::write(&invalid, PROGRAM).unwrap();
        assert!(!unchanged());
        std::fs::write(&invalid, "not a workflow").unwrap();
        std::fs::write(workflows.join("missing.yaml"), PROGRAM).unwrap();
        assert!(!unchanged());
    }

    #[test]
    fn reloading_workflows_observes_edits_errors_and_removal() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let cache = WorkflowCache::default();
        let load = || cache.load(None, root, None).unwrap();
        let id = WorkflowId::parse("literal").unwrap();
        let path = root.join("workflows/literal.yaml");
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::write(&path, PROGRAM).unwrap();
        assert_eq!(load().get(&id).unwrap().description(), "Return a literal");
        assert_eq!(load().get(&id).unwrap().description(), "Return a literal");
        std::fs::write(&path, PROGRAM.replace("literal", "changed")).unwrap();
        assert_eq!(load().get(&id).unwrap().description(), "Return a changed");
        std::fs::write(&path, "invalid").unwrap();
        assert!(load().invalid().contains_key(&id));
        std::fs::remove_file(path).unwrap();
        assert!(!load().invalid().contains_key(&id));
        assert!(load().get(&id).is_none());
    }

    #[test]
    fn compiler_capacity_and_run_policy_follow_discovery_and_session_overlays() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut policy = WorkflowPolicy::default();
        policy.run.agent_runs = 500;
        policy.run.parallel = 12;
        let id = WorkflowId::parse("literal").unwrap();
        let cache = WorkflowCache::default();
        let empty = load_sources_with_policy(None, root, None, policy, &cache).unwrap();
        let mut session = crate::local_runtime::session_inputs::SessionResources::default();
        session.workflows.insert(id.clone(), PROGRAM.to_owned());
        let overlay = apply_session(empty, &session).unwrap();
        assert_eq!(overlay.get(&id).unwrap().policy(), policy);
        std::fs::create_dir_all(root.join("workflows")).unwrap();
        std::fs::write(root.join("workflows/literal.yaml"), PROGRAM).unwrap();
        let loaded = load_sources_with_policy(None, root, None, policy, &cache).unwrap();
        assert_eq!(loaded.get(&id).unwrap().policy(), policy);
        policy.compile.nodes = 1;
        let rejected = load_sources_with_policy(None, root, None, policy, &cache).unwrap();
        assert_eq!(
            rejected.invalid()[&id].inspection.category,
            Some("workflow_capacity")
        );
        assert!(apply_session(rejected, &session).is_err());
    }

    #[test]
    fn user_discovery_does_not_read_workspace_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let user = root.join("user");
        std::fs::create_dir_all(user.join("workflows")).unwrap();
        std::fs::create_dir_all(root.join(".agents/workflows")).unwrap();
        std::fs::write(user.join("workflows/literal.yaml"), PROGRAM).unwrap();
        std::fs::write(root.join(".agents/workflows/literal.yaml"), "invalid: [").unwrap();
        let (catalog, effects) =
            super::super::static_effects::measure(|| load(None, &user).unwrap());
        let id = crate::runtime::workflow::WorkflowId::parse("literal").unwrap();
        assert!(catalog.entries().contains_key(&id));
        assert!(catalog.invalid().is_empty());
        assert_eq!(effects, [0; 11]);
        assert!(
            load(Some(&root), &user)
                .unwrap()
                .invalid()
                .contains_key(&id)
        );
    }

    #[test]
    fn workflow_discovery_and_errors_are_independent_of_creation_order() {
        for names in [["zeta", "alpha"], ["alpha", "zeta"]] {
            let dir = tempfile::tempdir().unwrap();
            let workspace = dir.path().canonicalize().unwrap();
            let root = workspace.join(".agents/workflows");
            std::fs::create_dir_all(&root).unwrap();
            for name in names {
                std::fs::write(root.join(format!("{name}.yaml")), PROGRAM).unwrap();
            }
            std::fs::write(root.join("incidental.txt"), "invalid YAML: [").unwrap();
            let catalog = load(Some(&workspace), &workspace.join("user/.agents")).unwrap();
            assert_eq!(
                catalog
                    .entries()
                    .keys()
                    .map(crate::runtime::workflow::WorkflowId::as_str)
                    .collect::<Vec<_>>(),
                ["alpha", "zeta"]
            );
            assert!(catalog.enabled_exposures().is_empty());
            for name in names {
                std::fs::write(root.join(format!("{name}.yaml")), "invalid: [").unwrap();
            }
            let invalid = load(Some(&workspace), &workspace.join("user/.agents")).unwrap();
            let error = invalid.invalid().values().next().unwrap();
            assert_eq!(error.source_file, Some(root.join("alpha.yaml")));
            assert_eq!(
                invalid.invalid(),
                load(Some(&workspace), &workspace.join("user/.agents"))
                    .unwrap()
                    .invalid()
            );
            assert_eq!(catalog.entries().len(), 2);
        }
    }
}

#[cfg(test)]
mod large_source_tests {
    use super::*;
    use std::fmt::Write as _;
    const MINIMAL: &str = "description: Large source\nblock:\n  input: {type: object, properties: {}, additionalProperties: false}\n  nodes: {start: {type: start}, done: {type: return, outputs: []}}\n  edges: [{from: start, to: done}]\n";

    #[test]
    fn issue527_source_exact_bound_is_inclusive_and_discovery_has_no_hidden_shared_reader_cap() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("workflows")).unwrap();
        let path = root.join("workflows/large.yaml");
        let id = WorkflowId::parse("large").unwrap();
        let mut source = MINIMAL.as_bytes().to_vec();
        source.extend_from_slice("# 中文 🦀 ".as_bytes());
        source.resize(MAX_WORKFLOW_FILE_BYTES, b'x');
        assert_eq!(source.len(), 16_777_216);
        let document = parse_source(&id, &path, &source).unwrap();
        compile_definition(&id, &path, document.definition.clone()).unwrap();
        std::fs::write(&path, &source).unwrap();
        assert!(load(None, &root).unwrap().entries().contains_key(&id));
        source.push(b'x');
        assert!(
            parse_source(&id, &path, &source)
                .unwrap_err()
                .to_string()
                .contains("16777216-byte bound")
        );
    }

    #[test]
    fn issue527_yaml_expansion_is_independent_of_source_bytes_and_preflights_dangerous_aliases() {
        for count in [34, 70] {
            let mut source = String::from(
                "description: Alias expansion\nblock:\n  input: {type: object, properties: {}, additionalProperties: false}\n  nodes:\n    start: {type: start}\n",
            );
            for index in 0..count {
                let code = if index == 0 {
                    format!("&body '{}'", "x".repeat(512 * 1024))
                } else {
                    "*body".into()
                };
                writeln!(source, "    code{index}: {{type: code, code_language: python3, variables: {{}}, outputs: {{result: number}}, code: {code}}}").unwrap();
            }
            source.push_str(
                "    done: {type: return, outputs: []}\n  edges: [{from: start, to: done}]\n",
            );
            assert!(source.len() < 1024 * 1024);
            let error = parse_source(
                &WorkflowId::parse("large").unwrap(),
                Path::new("large.yaml"),
                source.as_bytes(),
            )
            .unwrap_err();
            assert!(
                error.to_string().contains(if count == 34 {
                    "expanded Workflow document exceeds 16 MiB"
                } else {
                    "32 MiB decoder bound"
                }),
                "{error}"
            );
        }
    }

    #[test]
    fn issue527_yaml_numeric_and_collection_aliases_are_bounded_before_typed_allocation() {
        for value in ["0", "[]"] {
            let array = format!("[{}{}]", format!("{value},").repeat(200_000), value);
            let source = format!(
                "description: Numeric aliases\nblock:\n  input:\n    original: &values {array}\n    copies: [{}*values]\n  nodes: {{start: {{type: start}}, done: {{type: return, outputs: []}}}}\n  edges: [{{from: start, to: done}}]\n",
                "*values,".repeat(100)
            );
            assert!(source.len() < 1024 * 1024);
            let error = parse_source(
                &WorkflowId::parse("large").unwrap(),
                Path::new("large.yaml"),
                source.as_bytes(),
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("32 MiB decoder bound"),
                "{error}"
            );
        }
    }

    #[test]
    fn issue552_load_captures_exact_source_revision_and_presentation_distinct_from_program_digest()
    {
        let dir = tempfile::TempDir::new().unwrap();
        // The workspace argument is canonical authority; model the production
        // binding point instead of passing an aliased temporary root (e.g. /var -> /private/var on macOS).
        let root = dir.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let user_root = root.join("user");
        let wf_dir = workspace.join(".agents/workflows");
        std::fs::create_dir_all(&wf_dir).unwrap();
        std::fs::create_dir_all(&user_root).unwrap();

        let wf_path = wf_dir.join("sample.yaml");
        let rev1_yaml = r"description: Layout test
block:
  input:
    type: object
    properties: {}
    additionalProperties: false
  nodes:
    start:
      type: start
    done:
      type: return
      outputs: []
  edges:
    - from: start
      to: done
editor:
  nodes:
    - address: { block: [], node: start }
      position: { x: 10.0, y: 20.0 }
      title: Rev 1 Start
";
        std::fs::write(&wf_path, rev1_yaml).unwrap();
        let cat1 = load(Some(&workspace), &user_root).unwrap();
        let wf_id = WorkflowId::parse("sample").unwrap();
        assert!(
            cat1.discovery_diagnostics.is_empty() && cat1.invalid().is_empty(),
            "diagnostics={:?} invalid={:?}",
            cat1.discovery_diagnostics,
            cat1.invalid()
        );
        let prog1 = cat1.get(&wf_id).expect("sample workflow admitted");
        let snap1 = prog1.run_snapshot();
        assert_eq!(
            snap1.source_revision,
            crate::local_runtime::settings::revision(Some(rev1_yaml.as_bytes()))
        );
        assert!(snap1.has_source_presentation);

        let rev2_yaml = r"description: Layout test
block:
  input:
    type: object
    properties: {}
    additionalProperties: false
  nodes:
    start:
      type: start
    done:
      type: return
      outputs: []
  edges:
    - from: start
      to: done
editor:
  nodes:
    - address: { block: [], node: start }
      position: { x: 420.0, y: 180.0 }
      title: Rev 2 Moved
";
        std::fs::write(&wf_path, rev2_yaml).unwrap();
        let cat2 = load(Some(&workspace), &user_root).unwrap();
        assert!(
            cat2.discovery_diagnostics.is_empty() && cat2.invalid().is_empty(),
            "diagnostics={:?} invalid={:?}",
            cat2.discovery_diagnostics,
            cat2.invalid()
        );
        let prog2 = cat2.get(&wf_id).expect("sample workflow reloaded");
        let snap2 = prog2.run_snapshot();

        assert_eq!(snap1.program_digest, snap2.program_digest);
        assert_eq!(prog1.tool_identity(), prog2.tool_identity());
        assert_ne!(snap1.source_revision, snap2.source_revision);
        assert_ne!(snap1.document, snap2.document);
        assert_eq!(
            snap1
                .document
                .editor
                .as_ref()
                .and_then(|e| e.nodes.first())
                .and_then(|n| n.title.as_deref()),
            Some("Rev 1 Start")
        );
        assert_eq!(
            snap2
                .document
                .editor
                .as_ref()
                .and_then(|e| e.nodes.first())
                .and_then(|n| n.title.as_deref()),
            Some("Rev 2 Moved")
        );
    }

    #[cfg(unix)]
    #[test]
    fn issue552_uncanonicalized_alias_boundary_produces_outside_workspace_diagnostic() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let user_root = root.join("user");
        std::fs::create_dir_all(workspace.join(".agents/workflows")).unwrap();
        std::fs::create_dir_all(&user_root).unwrap();
        std::fs::write(workspace.join(".agents/workflows/sample.yaml"), MINIMAL).unwrap();
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&workspace, &alias).unwrap();

        let rejected = load(Some(&alias), &user_root).unwrap();
        let wf_id = WorkflowId::parse("sample").unwrap();
        assert!(rejected.get(&wf_id).is_none());
        assert!(
            rejected
                .discovery_diagnostics
                .iter()
                .any(|diag| diag.to_string().contains("outside workspace boundary")),
            "{:?}",
            rejected.discovery_diagnostics
        );
    }
}

//! Hook declarations share one bounded parser and discovery fence across CFG3 and hooks/list.
use super::{AdmittedSource, BTreeMap, LaunchFailure, Origin, Path, PathBuf, RuntimeLayer};
use crate::local_runtime::resource_directory::{self, BoundDefinitions};
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use crate::runtime::hooks::{HookFileDocument, HookRule};

struct Scope {
    boundary: PathBuf,
    root: PathBuf,
    files: crate::catalog_index::PathIndex,
    rules: Vec<HookRule>,
    admitted: Vec<AdmittedSource>,
    blocked: Option<String>,
    revisions: BTreeMap<PathBuf, String>,
}

pub(super) struct HookSources<'a> {
    scopes: Vec<Scope>,
    bound: Option<BoundDefinitions<'a>>,
    user_root: PathBuf,
}

fn failure(path: &Path, reason: impl Into<String>) -> LaunchFailure {
    let reason = reason.into();
    LaunchFailure::at(
        Some(path.into()),
        "hooks",
        &reason,
        "correct the hook source and rescan",
        reason.clone(),
    )
}

// Observe an inert Workspace resource parent without traversing it. Other
// resource families expose its existing diagnostics; hooks authorize nothing.
fn blocked_workspace_root(path: &Path) -> Result<Option<String>, LaunchFailure> {
    use std::os::unix::fs::MetadataExt;
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => return Ok(None),
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failure(path, error.to_string())),
    };
    let target = metadata
        .file_type()
        .is_symlink()
        .then(|| {
            std::fs::read_link(path).map(|target| target.as_os_str().as_encoded_bytes().to_vec())
        })
        .transpose()
        .map_err(|error| failure(path, error.to_string()))?;
    Ok(Some(crate::runtime::hooks::lifecycle::fingerprint(&(
        metadata.dev(),
        metadata.ino(),
        metadata.mode(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        target,
    ))))
}

impl<'a> HookSources<'a> {
    #[allow(clippy::too_many_lines)] // One bounded two-scope source admission and byte capture.
    pub(super) fn capture(
        user: &Path,
        workspace: Option<&Path>,
        endpoint: Option<&'a LocalExecutionEndpoint>,
    ) -> Result<Self, LaunchFailure> {
        let bound = endpoint
            .map(BoundDefinitions::capture_hooks)
            .transpose()
            .map_err(LaunchFailure::resource)?;
        let mut this = Self {
            scopes: Vec::new(),
            bound,
            user_root: user.to_path_buf(),
        };
        // User resources follow the product root's existing physical-path
        // policy; only Workspace authority remains lexically bound.
        let user = super::capture::normalize_missing(user)?;
        for (boundary, is_workspace) in
            std::iter::once((user, false)).chain(workspace.map(|path| (path.join(".agents"), true)))
        {
            let root = boundary.join("hooks");
            let bound = this.bound.as_ref().filter(|_| is_workspace);
            let blocked = if is_workspace && bound.is_none() {
                blocked_workspace_root(&boundary)?
            } else {
                None
            };
            let files = if blocked.is_some() {
                crate::catalog_index::PathIndex::default()
            } else {
                match bound {
                    Some(bound) => bound.files(&root),
                    None => resource_directory::files(&boundary, &root, "toml"),
                }
                .map_err(LaunchFailure::resource)?
            };
            let mut scope = Scope {
                boundary,
                root: root.clone(),
                files: files.clone(),
                rules: Vec::new(),
                admitted: Vec::new(),
                blocked,
                revisions: BTreeMap::new(),
            };
            for path in files.iter() {
                let path = path.map_err(|e| failure(&root, e.to_string()))?;
                let bytes = match bound {
                    Some(bound) => bound.read(&path, rustx_bounded_file::MAX_RESOURCE_BYTES),
                    None => resource_directory::read_resource(
                        &scope.boundary,
                        &path,
                        rustx_bounded_file::MAX_RESOURCE_BYTES,
                    ),
                }
                .map_err(LaunchFailure::resource)?;
                if bound.is_none() {
                    let source =
                        AdmittedSource::admit(&path).map_err(|e| failure(&path, e.to_string()))?;
                    let admitted = source
                        .reread()
                        .map_err(|e| failure(&path, format!("{e:?}")))?;
                    if admitted.as_deref() != Some(bytes.as_slice()) {
                        return Err(failure(
                            &path,
                            "hook changed during capture. Rescan to retry.",
                        ));
                    }
                    scope.admitted.push(source);
                }
                let id = path
                    .file_stem()
                    .and_then(|id| id.to_str())
                    .ok_or_else(|| failure(&path, "hook file stem must be a valid hook id"))?;
                let document: HookFileDocument = crate::toml_authoring::parse_detailed(&bytes)
                    .map_err(|error| LaunchFailure::parse(&path, error))?;
                let mut rule = document
                    .into_rule(id.into())
                    .map_err(|e| failure(&path, e))?;
                rule.workspace = is_workspace;
                rule.document = Some(path.clone());
                let revision = crate::local_runtime::settings::revision(Some(&bytes));
                rule.document_revision = Some(revision.clone());
                scope.revisions.insert(path, revision);
                scope.rules.push(rule);
            }
            // The finite discovery inventory is a native CFG3 input as well as
            // the complete source bytes. Additions and deletions change it.
            // Stems are validated UTF-8 identities; the parent OS path need
            // not be UTF-8 and is already the manifest key.
            let names: Vec<_> = scope.rules.iter().map(|rule| &rule.id).collect();
            let bytes = serde_json::to_vec(&names).expect("hook identities serialize");
            scope.revisions.insert(
                root,
                scope
                    .blocked
                    .clone()
                    .unwrap_or_else(|| crate::local_runtime::settings::revision(Some(&bytes))),
            );
            this.scopes.push(scope);
        }
        if let Some(bound) = &this.bound {
            this.scopes[1].revisions.extend(bound.revisions());
        }
        Ok(this)
    }

    pub(super) fn ensure_available(&self) -> Result<(), LaunchFailure> {
        if let Some(scope) = self.scopes.iter().find(|scope| scope.blocked.is_some()) {
            return Err(failure(
                &scope.root,
                "Workspace hook collection is unavailable because .agents is not a regular directory",
            ));
        }
        Ok(())
    }

    pub(super) fn rules(
        &self,
        inline: Option<&[HookRule]>,
        path: &Path,
        workspace: bool,
    ) -> Result<Vec<HookRule>, LaunchFailure> {
        let mut rules = inline.unwrap_or_default().to_vec();
        for rule in &mut rules {
            rule.workspace = workspace;
            rule.document = Some(path.into());
        }
        if let Some(scope) = self.scopes.get(usize::from(workspace)) {
            rules.extend(scope.rules.iter().cloned());
        }
        let mut ids = std::collections::BTreeSet::new();
        for rule in &rules {
            let source = rule.document.as_deref().expect("admitted source");
            rule.validate().map_err(|e| failure(source, e))?;
            if !ids.insert(&rule.id) {
                return Err(failure(
                    source,
                    format!("duplicate hook id '{}' in the same scope", rule.id),
                ));
            }
        }
        Ok(rules)
    }

    pub(super) fn overlay_scope(
        &self,
        mut layer: RuntimeLayer,
        origin: &Origin,
        merged: &mut RuntimeLayer,
        provenance: &mut BTreeMap<String, Origin>,
    ) -> Result<(), LaunchFailure> {
        let (path, workspace) = match origin {
            Origin::User { document, .. } => (document, false),
            Origin::Workspace { document, .. } => (document, true),
            _ => unreachable!("authored hook scopes"),
        };
        let rules = self.rules(layer.hooks.take().as_deref(), path, workspace)?;
        merged.overlay(layer, origin, provenance);
        // Each hook is overlaid with its own declaring document so normal
        // CFG3 provenance and normalized metadata retain the real source.
        for rule in rules {
            let document = rule.document.clone().expect("admitted hook source");
            let base = document.parent().expect("source parent").into();
            let origin = if workspace {
                Origin::Workspace { document, base }
            } else {
                Origin::User { document, base }
            };
            merged.overlay(
                RuntimeLayer {
                    hooks: Some(vec![rule]),
                    ..RuntimeLayer::default()
                },
                &origin,
                provenance,
            );
        }
        Ok(())
    }

    pub(super) fn revisions(&self) -> BTreeMap<PathBuf, String> {
        // Preserve both observations when the Client and Server use the same
        // path spelling. Rereads and rule provenance use their own scope.
        let mut result: BTreeMap<PathBuf, String> = BTreeMap::new();
        for scope in &self.scopes {
            for (path, revision) in &scope.revisions {
                result
                    .entry(path.clone())
                    .and_modify(|user| {
                        *user = crate::runtime::hooks::lifecycle::fingerprint(&(&*user, revision));
                    })
                    .or_insert_with(|| revision.clone());
            }
        }
        result
    }

    pub(super) fn verify(&self) -> Result<(), LaunchFailure> {
        if super::capture::normalize_missing(&self.user_root)? != self.scopes[0].boundary {
            return Err(failure(
                &self.user_root,
                "User hook resource root changed during capture. Rescan to retry.",
            ));
        }
        if let Some(bound) = &self.bound {
            bound.verify().map_err(LaunchFailure::resource)?;
        }
        for (index, scope) in self.scopes.iter().enumerate() {
            if index == 1 && self.bound.is_some() {
                continue;
            }
            if index == 1 {
                let blocked = blocked_workspace_root(&scope.boundary)?;
                if blocked != scope.blocked {
                    return Err(failure(
                        &scope.root,
                        "Workspace resource parent changed during hook capture. Rescan to retry.",
                    ));
                }
                if blocked.is_some() {
                    continue;
                }
            }
            let files = resource_directory::files(&scope.boundary, &scope.root, "toml")
                .map_err(LaunchFailure::resource)?;
            if !files
                .same_paths(&scope.files)
                .map_err(|error| failure(&scope.root, error.to_string()))?
            {
                return Err(failure(
                    &scope.root,
                    "hook discovery changed during capture. Rescan to retry.",
                ));
            }
            for source in &scope.admitted {
                let bytes = source
                    .reread()
                    .map_err(|e| failure(source.path(), format!("{e:?}")))?;
                if scope.revisions.get(source.path())
                    != Some(&crate::local_runtime::settings::revision(bytes.as_deref()))
                {
                    return Err(failure(
                        source.path(),
                        "hook changed during capture. Rescan to retry.",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook() -> &'static str {
        "phase = 'pre_tool_use'\ndeadline_seconds = 1\n[handler]\ntype = 'command'\nargv = ['true']\n"
    }

    fn inline(id: &str) -> HookRule {
        toml::from_str(&format!("id = '{id}'\n{}", hook())).unwrap()
    }

    fn write(root: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(root.join("hooks")).unwrap();
        let path = root.join("hooks").join(name);
        std::fs::write(&path, hook()).unwrap();
        path
    }

    #[test]
    fn standalone_hooks_blocked_workspace_parent_is_inert_and_fenced() {
        for symlink in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let user = temp.path().join("user/.agents");
            let workspace = temp.path().join("workspace");
            std::fs::create_dir_all(&workspace).unwrap();
            let parent = workspace.join(".agents");
            if symlink {
                let external = temp.path().join("external");
                let external_hook = write(&external, "gate.toml");
                std::fs::write(external_hook, "malformed untrusted hook bytes").unwrap();
                std::os::unix::fs::symlink(external, &parent).unwrap();
            } else {
                std::fs::write(&parent, "not a resource directory").unwrap();
            }
            let capture = HookSources::capture(&user, Some(&workspace), None).unwrap();
            assert_eq!(
                capture
                    .rules(None, &workspace.join("rustx.toml"), true)
                    .unwrap(),
                [] as [HookRule; 0],
            );
            assert!(capture.ensure_available().is_err());
            capture.verify().unwrap();
            std::fs::remove_file(&parent).unwrap();
            std::fs::create_dir_all(&parent).unwrap();
            assert!(capture.verify().is_err());
        }
    }

    #[test]
    fn standalone_hooks_user_alias_retarget_discards_the_capture() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        std::fs::create_dir_all(&home).unwrap();
        write(&first.join(".agents"), "gate.toml");
        write(&second.join(".agents"), "gate.toml");
        let alias = home.join("rustx");
        std::os::unix::fs::symlink(&first, &alias).unwrap();
        let capture = HookSources::capture(&alias.join(".agents"), None, None).unwrap();
        std::fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&second, &alias).unwrap();
        assert!(capture.verify().is_err());
    }

    #[test]
    fn standalone_hooks_user_product_alias_uses_physical_resource_path() {
        let temp = tempfile::tempdir().unwrap();
        let physical = temp.path().join("physical-product");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let source = write(&physical.join(".agents"), "gate.toml");
        std::os::unix::fs::symlink(&physical, home.join("rustx")).unwrap();
        let capture = HookSources::capture(&home.join("rustx/.agents"), None, None).unwrap();
        let rules = capture
            .rules(None, &physical.join("rustx.toml"), false)
            .unwrap();
        assert_eq!(rules[0].document.as_ref(), Some(&source));
        assert!(
            capture
                .revisions()
                .contains_key(&physical.join(".agents/hooks"))
        );
        assert!(capture.revisions().contains_key(&source));
        capture.verify().unwrap();
    }

    #[test]
    fn standalone_hooks_discovery_accepts_non_utf8_parent_paths() {
        use std::os::unix::ffi::OsStringExt;
        let temp = tempfile::tempdir().unwrap();
        let user = temp
            .path()
            .join(std::ffi::OsString::from_vec(b"user-\xff".to_vec()))
            .join(".agents");
        write(&user, "gate.toml");
        let capture = HookSources::capture(&user, None, None).unwrap();
        let rules = capture
            .rules(None, &user.join("rustx.toml"), false)
            .unwrap();
        let row = rules[0].catalog(&super::super::settings::SourceTarget::User, &[]);
        assert_eq!(row.id, "gate");
        assert!(
            serde_json::to_string(&row)
                .unwrap()
                .contains("user-\u{fffd}/.agents/hooks/gate.toml")
        );
        capture.verify().unwrap();
    }

    #[test]
    fn standalone_hidden_hook_edits_change_the_resource_revision() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".agents");
        std::fs::create_dir_all(root.join("hooks")).unwrap();
        let revision = || resource_directory::revision(&root);
        let empty = revision();
        let file = write(&root, ".tmp-check.toml");
        let added = revision();
        let capture = HookSources::capture(&root, None, None).unwrap();
        assert_eq!(
            capture
                .rules(None, &root.join("rustx.toml"), false)
                .unwrap()[0]
                .id,
            ".tmp-check"
        );
        std::fs::write(
            &file,
            hook().replace("deadline_seconds = 1", "deadline_seconds = 2"),
        )
        .unwrap();
        let edited = revision();
        std::fs::remove_file(file).unwrap();
        let removed = revision();
        assert_ne!(empty, added);
        assert_ne!(added, edited);
        assert_ne!(edited, removed);
    }

    #[test]
    fn standalone_hooks_order_scopes_and_real_source_documents() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user/.agents");
        let workspace = temp.path().join("workspace");
        let workspace_root = workspace.join(".agents");
        write(&user, "z.toml");
        let user_a = write(&user, "a.toml");
        let workspace_a = write(&workspace_root, "a.toml");
        write(&workspace_root, "ignored.TOML");
        let capture = HookSources::capture(&user, Some(&workspace), None).unwrap();
        let user_rules = capture
            .rules(
                Some(&[inline("first")]),
                &temp.path().join("user.toml"),
                false,
            )
            .unwrap();
        let workspace_rules = capture
            .rules(
                Some(&[inline("second")]),
                &workspace.join("rustx.toml"),
                true,
            )
            .unwrap();
        let rules: Vec<_> = user_rules.into_iter().chain(workspace_rules).collect();
        assert_eq!(
            rules
                .iter()
                .map(|rule| rule.id.as_str())
                .collect::<Vec<_>>(),
            ["first", "a", "z", "second", "a"]
        );
        assert_eq!(rules[1].document.as_ref(), Some(&user_a));
        assert_eq!(rules[4].document.as_ref(), Some(&workspace_a));
        assert!(!rules[1].workspace);
        assert!(rules[4].workspace);
        capture.verify().unwrap();
    }

    #[test]
    fn standalone_hooks_reject_duplicates_invalid_stems_and_embedded_identity() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join(".agents");
        let path = write(&user, "same.toml");
        let capture = HookSources::capture(&user, None, None).unwrap();
        let error = capture
            .rules(
                Some(&[inline("same")]),
                &temp.path().join("rustx.toml"),
                false,
            )
            .unwrap_err();
        assert!(error.diagnostic.reason.contains("duplicate hook id 'same'"));
        assert_eq!(error.diagnostic.file, Some(path.clone()));
        std::fs::write(&path, format!("id = 'other'\n{}", hook())).unwrap();
        assert!(HookSources::capture(&user, None, None).is_err());
        std::fs::remove_file(path).unwrap();
        write(&user, "invalid name.toml");
        assert!(HookSources::capture(&user, None, None).is_err());
    }

    #[test]
    fn standalone_hooks_capture_fences_add_edit_delete_and_revisions() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join(".agents");
        let empty = HookSources::capture(&user, None, None).unwrap();
        let path = write(&user, "gate.toml");
        assert!(empty.verify().is_err());
        let before = HookSources::capture(&user, None, None).unwrap();
        assert_ne!(empty.revisions(), before.revisions());
        std::fs::write(
            &path,
            hook().replace("deadline_seconds = 1", "deadline_seconds = 1.001"),
        )
        .unwrap();
        assert!(before.verify().is_err());
        let edited = HookSources::capture(&user, None, None).unwrap();
        assert_ne!(before.revisions(), edited.revisions());
        std::fs::remove_file(&path).unwrap();
        assert!(edited.verify().is_err());
        let deleted = HookSources::capture(&user, None, None).unwrap();
        assert_eq!(empty.revisions(), deleted.revisions());
    }

    #[test]
    fn standalone_hooks_normalized_identity_is_independent_of_source_location() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join(".agents");
        write(&user, "gate.toml");
        let capture = HookSources::capture(&user, None, None).unwrap();
        let file = capture
            .rules(None, &temp.path().join("rustx.toml"), false)
            .unwrap()
            .remove(0);
        std::fs::remove_file(file.document.as_ref().unwrap()).unwrap();
        let capture = HookSources::capture(&user, None, None).unwrap();
        let inline = capture
            .rules(
                Some(&[inline("gate")]),
                &temp.path().join("rustx.toml"),
                false,
            )
            .unwrap()
            .remove(0);
        assert_eq!(
            crate::runtime::hooks::lifecycle::fingerprint(&file),
            crate::runtime::hooks::lifecycle::fingerprint(&inline)
        );
    }
}
